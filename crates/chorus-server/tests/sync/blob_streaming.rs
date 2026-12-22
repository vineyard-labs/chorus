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

/// The writer is not held while an upload's bytes are written, synced or hashed: with one async
/// worker and an in-memory database (whose reads take the writer), a read that answers while a big
/// upload is still being hashed proves it — before, that read waited for the whole upload, which on
/// a 100 MB file is seconds.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_read_answers_while_a_large_upload_is_being_hashed() {
    let s = Server::new().await;
    let client = reqwest::Client::new();
    // big enough that hashing it in a test build takes long enough to notice
    let bytes = content(80 * 1024 * 1024);
    let digest = hash(&bytes);
    let url = format!("{}/{digest}", s.base);
    // every chunk but the last: the last one completes the file and hashes all of it
    let chunks: Vec<(usize, usize)> = {
        let mut v = Vec::new();
        let mut offset = 0;
        while offset < bytes.len() {
            let end = (offset + 4 * 1024 * 1024).min(bytes.len());
            v.push((offset, end));
            offset = end;
        }
        v
    };
    for (offset, end) in &chunks[..chunks.len() - 1] {
        let response = client
            .put(&url)
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", format!("bytes {offset}-{}/{}", end - 1, bytes.len()))
            .header("content-type", MIME)
            .body(bytes[*offset..*end].to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 202, "chunk {offset}");
    }
    let (last_offset, last_end) = chunks[chunks.len() - 1];
    let finishing = {
        let client = client.clone();
        let url = url.clone();
        let body = bytes[last_offset..last_end].to_vec();
        let total = bytes.len();
        tokio::spawn(async move {
            client
                .put(&url)
                .bearer_auth(ALICE_TOKEN)
                .header("content-range", format!("bytes {last_offset}-{}/{total}", last_end - 1))
                .header("content-type", MIME)
                .body(body)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        })
    };
    // the bytes are on disk (so the upload is now hashing them), and a read still answers
    let part = s.data.join("blobs").join(&digest[..2]).join(&digest[2..4]).join(format!("{digest}.alice.part"));
    let started = std::time::Instant::now();
    while part.metadata().map(|m| m.len()).unwrap_or(0) < bytes.len() as u64 {
        assert!(started.elapsed() < std::time::Duration::from_secs(60), "the bytes never reached the disk");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(!finishing.is_finished(), "the finishing chunk should still be hashing");
    let t = std::time::Instant::now();
    // a Read-lane handler, which on an in-memory database takes the writer for its query
    let members = s.base.trim_end_matches("/blobs").to_string() + "/members";
    let read = client.get(members).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(read.status(), 200, "{}", read.text().await.unwrap());
    assert!(
        t.elapsed() < std::time::Duration::from_secs(2),
        "a read waited {:?} for an upload that holds no writer",
        t.elapsed()
    );
    assert_eq!(finishing.await.unwrap(), 201);
    s.state.shutdown();
}

/// D-167 finding 2: the Write lane is not held across the file write, fsync and hash either. Pushes,
/// sends, switches and sign-ins take that one permit, so a write handler must answer while a large
/// upload is being hashed; the read test above could not see it, because reads use another lane.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_answers_while_a_large_upload_is_being_hashed() {
    let s = Server::new().await;
    let client = reqwest::Client::new();
    let bytes = content(80 * 1024 * 1024);
    let digest = hash(&bytes);
    let url = format!("{}/{digest}", s.base);
    let chunks: Vec<(usize, usize)> = {
        let mut v = Vec::new();
        let mut offset = 0;
        while offset < bytes.len() {
            let end = (offset + 4 * 1024 * 1024).min(bytes.len());
            v.push((offset, end));
            offset = end;
        }
        v
    };
    for (offset, end) in &chunks[..chunks.len() - 1] {
        let response = client
            .put(&url)
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", format!("bytes {offset}-{}/{}", end - 1, bytes.len()))
            .header("content-type", MIME)
            .body(bytes[*offset..*end].to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 202, "chunk {offset}");
    }
    let (last_offset, last_end) = chunks[chunks.len() - 1];
    let finishing = {
        let client = client.clone();
        let url = url.clone();
        let body = bytes[last_offset..last_end].to_vec();
        let total = bytes.len();
        tokio::spawn(async move {
            client
                .put(&url)
                .bearer_auth(ALICE_TOKEN)
                .header("content-range", format!("bytes {last_offset}-{}/{total}", last_end - 1))
                .header("content-type", MIME)
                .body(body)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        })
    };
    // the bytes are on disk, so the upload is hashing them - and a write still answers
    let part = s.data.join("blobs").join(&digest[..2]).join(&digest[2..4]).join(format!("{digest}.alice.part"));
    let started = std::time::Instant::now();
    while part.metadata().map(|m| m.len()).unwrap_or(0) < bytes.len() as u64 {
        assert!(started.elapsed() < std::time::Duration::from_secs(60), "the bytes never reached the disk");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let full_at = std::time::Instant::now();
    assert!(!finishing.is_finished(), "the finishing chunk should still be hashing");
    let api = s.base.trim_end_matches("/blobs").to_string();
    let t = std::time::Instant::now();
    // a Write-lane handler: an API token is a write, and every write waits for that one permit
    let write = client
        .post(format!("{api}/tokens"))
        .bearer_auth(ALICE_TOKEN)
        .json(&serde_json::json!({"name": "during", "scopes": ["read:front"]}))
        .send()
        .await
        .unwrap();
    assert!(write.status().is_success(), "{}", write.status());
    let took = t.elapsed();
    assert!(took < std::time::Duration::from_secs(5), "a write waited {took:?} for an upload that holds no lane");
    assert_eq!(finishing.await.unwrap(), 201);
    let upload_done = std::time::Instant::now();
    // The discriminator: with the lane held across the file work, this write could not start until
    // the upload ended, so it would have taken about the rest of the hash. It took a fraction.
    let remaining = upload_done - full_at;
    assert!(
        took < remaining / 2 + std::time::Duration::from_millis(50),
        "a write took {took:?} of the upload's remaining {remaining:?}: the write lane was held"
    );
    s.state.shutdown();
}

/// D-167 finding 3: at most one request per blob hash is between its first writer phase and its
/// last. While one request holds the completed part and is hashing it, another request for the same
/// hash - the same range, or a restart from zero - is refused with the existing retryable conflict
/// instead of writing into the file the first is about to rename, and the stored bytes are the ones
/// the hash names.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_requests_for_one_upload_do_not_interleave() {
    let s = Server::new().await;
    let client = reqwest::Client::new();
    let bytes = content(80 * 1024 * 1024);
    let digest = hash(&bytes);
    let url = format!("{}/{digest}", s.base);
    let chunks: Vec<(usize, usize)> = {
        let mut v = Vec::new();
        let mut offset = 0;
        while offset < bytes.len() {
            let end = (offset + 4 * 1024 * 1024).min(bytes.len());
            v.push((offset, end));
            offset = end;
        }
        v
    };
    for (offset, end) in &chunks[..chunks.len() - 1] {
        let response = client
            .put(&url)
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", format!("bytes {offset}-{}/{}", end - 1, bytes.len()))
            .header("content-type", MIME)
            .body(bytes[*offset..*end].to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 202, "chunk {offset}");
    }
    let (last_offset, last_end) = chunks[chunks.len() - 1];
    let finishing = {
        let client = client.clone();
        let url = url.clone();
        let body = bytes[last_offset..last_end].to_vec();
        let total = bytes.len();
        tokio::spawn(async move {
            client
                .put(&url)
                .bearer_auth(ALICE_TOKEN)
                .header("content-range", format!("bytes {last_offset}-{}/{total}", last_end - 1))
                .header("content-type", MIME)
                .body(body)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        })
    };
    let part = s.data.join("blobs").join(&digest[..2]).join(&digest[2..4]).join(format!("{digest}.alice.part"));
    let started = std::time::Instant::now();
    while part.metadata().map(|m| m.len()).unwrap_or(0) < bytes.len() as u64 {
        assert!(started.elapsed() < std::time::Duration::from_secs(60), "the bytes never reached the disk");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(!finishing.is_finished(), "the finishing chunk should still be hashing");

    let mut garbage = bytes[last_offset..last_end].to_vec();
    for b in garbage.iter_mut() {
        *b ^= 0xff;
    }
    let total = bytes.len();
    for (label, start, end, body) in
        [("same range", last_offset, last_end, garbage.clone()), ("from zero", 0, 4 * 1024 * 1024, garbage.clone())]
    {
        let second = client
            .put(&url)
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", format!("bytes {start}-{}/{total}", end - 1))
            .header("content-type", MIME)
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(second.status(), 409, "{label}: one request per hash at a time");
        assert_eq!(
            second.json::<serde_json::Value>().await.unwrap()["error"]["code"],
            "upload_offset_conflict",
            "{label}: the existing retryable conflict"
        );
    }
    assert_eq!(finishing.await.unwrap(), 201, "the real request still finished");
    let got = client.get(&url).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(got.status(), 200);
    assert_eq!(got.bytes().await.unwrap().as_ref(), bytes.as_slice(), "never mismatched bytes under this hash");
    s.state.shutdown();
}

/// D-167 finding 3: a crash can leave the `.part` holding every byte with the row still incomplete.
/// A client that begins again from zero must be able to finish it; before, every chunk met
/// `upload_offset_conflict` until the upload expired a week later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upload_whose_part_is_already_full_can_start_again() {
    let s = Server::new().await;
    let client = reqwest::Client::new();
    let bytes = content(9 * 1024 * 1024 + 7);
    let digest = hash(&bytes);
    // what a crash between the last write and the rename leaves: every byte on disk, no completion
    let part = s.data.join("blobs").join(&digest[..2]).join(&digest[2..4]).join(format!("{digest}.alice.part"));
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &bytes).unwrap();
    s.state
        .db
        .write(chorus_server::metrics::Class::Notifier)
        .execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'alice',?2,?3,?2,0)",
            rusqlite::params![digest, bytes.len() as i64, MIME],
        )
        .unwrap();
    // the client begins again from the start, as it does after a crash
    upload(&client, &format!("{}/{digest}", s.base), &bytes).await;
    let complete: i64 = s
        .state
        .db
        .write(chorus_server::metrics::Class::Notifier)
        .query_row("SELECT is_complete FROM blob WHERE hash = ?1", [&digest], |r| r.get(0))
        .unwrap();
    assert_eq!(complete, 1, "it finished");
    let got = client.get(format!("{}/{digest}", s.base)).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(got.status(), 200);
    assert_eq!(got.bytes().await.unwrap().as_ref(), bytes.as_slice());
    s.state.shutdown();
}

/// A crash can leave the `.part` holding every byte, with the row's `received` already at the
/// size and no stored file (the rename or the settle never ran). A client asks HEAD first and
/// stops when the server says the offset is the end (`web/src/lib/sync/uploads.ts`): answering 206
/// with `upload-offset` = size told it the upload was done when the file was never promoted, and
/// the bytes were dropped at expiry. HEAD must finish that upload and answer 200.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_part_left_by_a_crash_is_finished_by_a_head() {
    let s = Server::new().await;
    let client = reqwest::Client::new();
    let bytes = content(1024 * 1024 + 11);
    let digest = hash(&bytes);
    let url = format!("{}/{digest}", s.base);
    let part = s.data.join("blobs").join(&digest[..2]).join(&digest[2..4]).join(format!("{digest}.alice.part"));
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &bytes).unwrap();
    s.state
        .db
        .write(chorus_server::metrics::Class::Notifier)
        .execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'alice',?2,?3,?2,0)",
            rusqlite::params![digest, bytes.len() as i64, MIME],
        )
        .unwrap();

    let head = client.head(&url).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(head.status(), 200, "every byte is there: the upload is finished, not resumable");
    assert_eq!(
        head.headers().get("content-length").and_then(|v| v.to_str().ok()),
        Some(bytes.len().to_string().as_str())
    );
    let complete: i64 = s
        .state
        .db
        .write(chorus_server::metrics::Class::Notifier)
        .query_row("SELECT is_complete FROM blob WHERE hash = ?1", [&digest], |r| r.get(0))
        .unwrap();
    assert_eq!(complete, 1, "the part became the stored file");
    assert!(!part.exists(), "the part was renamed, not left beside it");
    let got = client.get(&url).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(got.status(), 200);
    assert_eq!(got.bytes().await.unwrap().as_ref(), bytes.as_slice());
    s.state.shutdown();
}

/// The other half of that crash: the row's `received` reached the size before the bytes were all
/// written. HEAD answered the row's number, so the client resumed at the end and the missing tail
/// was never asked for. It must answer what is actually on disk, and the upload then completes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_head_after_a_lost_write_answers_what_is_on_disk() {
    let s = Server::new().await;
    let client = reqwest::Client::new();
    let bytes = content(2 * 1024 * 1024 + 3);
    let digest = hash(&bytes);
    let url = format!("{}/{digest}", s.base);
    let on_disk = 1024 * 1024;
    let part = s.data.join("blobs").join(&digest[..2]).join(&digest[2..4]).join(format!("{digest}.alice.part"));
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &bytes[..on_disk]).unwrap();
    s.state
        .db
        .write(chorus_server::metrics::Class::Notifier)
        .execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'alice',?2,?3,?2,0)",
            rusqlite::params![digest, bytes.len() as i64, MIME],
        )
        .unwrap();

    let head = client.head(&url).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(head.status(), 206);
    assert_eq!(
        head.headers().get("upload-offset").and_then(|v| v.to_str().ok()),
        Some(on_disk.to_string().as_str()),
        "the bytes on disk are the truth, not the row"
    );
    let rest = client
        .put(&url)
        .bearer_auth(ALICE_TOKEN)
        .header("content-range", format!("bytes {on_disk}-{}/{}", bytes.len() - 1, bytes.len()))
        .header("content-type", MIME)
        .body(bytes[on_disk..].to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(rest.status(), 201, "{}", rest.text().await.unwrap());
    let got = client.get(&url).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(got.bytes().await.unwrap().as_ref(), bytes.as_slice());
    s.state.shutdown();
}

/// The headers a whole-file read answered before G3b, in full: the type the uploader gave, the
/// exact length, a private year-long cache, no sniffing, no scripting, and ranges. A streamed
/// response keeps every one of them — including that it is still one Content-Length message, not
/// a chunked one — and adds no disposition.
/// The cache and security headers a ranged answer must keep, as the whole-file one does: a 206 is
/// served from the same handler and must never lose them (F5).
fn assert_range_headers(headers: &reqwest::header::HeaderMap) {
    let get = |name: &str| headers.get(name).map(|v| v.to_str().unwrap().to_string());
    assert_eq!(get("cache-control").as_deref(), Some("private, max-age=31536000, immutable"));
    assert_eq!(get("x-content-type-options").as_deref(), Some("nosniff"));
    assert_eq!(get("content-security-policy").as_deref(), Some("default-src 'none'; sandbox"));
}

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
    assert_range_headers(response.headers());
    let body = response.bytes().await.unwrap();
    assert_eq!(body.as_ref(), &bytes[start..=end]);

    // a suffix range reads the tail, as before
    let response = client.get(&url).bearer_auth(ALICE_TOKEN).header("range", "bytes=-64").send().await.unwrap();
    assert_eq!(response.status(), 206);
    assert_range_headers(response.headers());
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
