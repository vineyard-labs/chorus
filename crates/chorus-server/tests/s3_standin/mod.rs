//! An in-process S3 stand-in for the offsite tests (D-165): enough of the API the client uses, and
//! a signature check written **separately** from `src/offsite/sigv4.rs` (its own encoder,
//! canonicaliser and HMAC chain) so a bug in the signer cannot hide behind the same code in the
//! verifier.
//!
//! It keeps objects and multipart parts in a temporary directory under the test target dir, and
//! removes it when the stand-in is dropped, pass or fail. It holds at most one request body in
//! memory; `GET` reads the whole object (the tests that read back are small), so it is not a
//! benchmark harness.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;

pub const ACCESS_KEY: &str = "AKIDOFFSITETEST";
pub const SECRET: &str = "offsite/test/secret+key/EXAMPLE";

type Hook = Box<dyn FnOnce() + Send>;

#[derive(Clone)]
struct ObjectMeta {
    file: PathBuf,
    size: u64,
    last_modified: String,
}

struct Upload {
    key: String,
    parts: BTreeMap<u32, PathBuf>,
}

/// How a list answer ends, for the pagination tests (S3's own answers are `Normal`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listing {
    Normal,
    /// `IsTruncated` with no `NextContinuationToken` at all: a page that claims more without a way
    /// to ask for it.
    TruncatedWithoutToken,
    /// `IsTruncated` with the same token on every page: following it never makes progress.
    RepeatedToken,
    /// `IsTruncated` with a fresh token on every page: following it never reaches the end.
    EndlessTokens,
    /// A 200 whose body is this error (S3 does this for some failures).
    ErrorBody(&'static str),
    /// A 200 whose body is this, whatever it is (a broken proxy, a truncated page).
    RawBody(&'static str),
}

struct Inner {
    root: PathBuf,
    /// `host:port` this server answers on (the path-style Host header).
    host: String,
    /// When set, requests are virtual-host style for this bucket: no bucket in the path.
    virtual_bucket: Mutex<Option<String>>,
    access_key: String,
    secret: String,
    region: String,
    objects: Mutex<BTreeMap<String, ObjectMeta>>,
    uploads: Mutex<BTreeMap<String, Upload>>,
    fail_part_once: Mutex<Option<u32>>,
    fail_complete_once: Mutex<Option<(String, String, u32)>>,
    /// Run once when the next part arrives, before it is stored (a purge between parts).
    on_part: Mutex<Option<Hook>>,
    /// Run once when the next completion arrives, before it is answered (a purge while the object
    /// is being published).
    on_complete: Mutex<Option<Hook>>,
    page_size: AtomicUsize,
    /// Escape keys and tokens in listing XML, as a standards-compliant provider does.
    escape_listing: AtomicBool,
    listing: Mutex<Listing>,
    /// For the D-459 tests: report every listed key under this prefix at this size (a provider that
    /// stored the object short), or hide it from the listing entirely (`None`).
    listed_size: Mutex<Option<(String, Option<u64>)>>,
    /// Count list-type=2 requests, and fail every one after the first `n` with a 503 (the probe's
    /// transient-error test).
    list_requests: AtomicUsize,
    fail_list_after: Mutex<Option<usize>>,
    /// Answer every list request after the first `n` with this 200 body (a malformed listing).
    raw_list_after: Mutex<Option<(usize, String)>>,
    echo_next_error: Mutex<Option<String>>,
    requests: AtomicUsize,
    refused: AtomicUsize,
    next_id: AtomicUsize,
}

pub struct StandIn {
    pub base: String,
    pub root: PathBuf,
    inner: Arc<Inner>,
    server: Option<tokio::task::JoinHandle<()>>,
}

impl StandIn {
    /// Start on a random loopback port. The caller must keep the value alive for the test.
    pub async fn start() -> StandIn {
        StandIn::with_credentials(ACCESS_KEY, SECRET, "us-east-1").await
    }

    pub async fn with_credentials(access_key: &str, secret: &str, region: &str) -> StandIn {
        let root = chorus_server::offsite::Tree(test_dir());
        let dir = root.0.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let base = format!("http://{host}");
        let inner = Arc::new(Inner {
            root: dir.clone(),
            access_key: access_key.into(),
            secret: secret.into(),
            region: region.into(),
            objects: Mutex::new(BTreeMap::new()),
            uploads: Mutex::new(BTreeMap::new()),
            host,
            virtual_bucket: Mutex::new(None),
            fail_part_once: Mutex::new(None),
            fail_complete_once: Mutex::new(None),
            on_part: Mutex::new(None),
            on_complete: Mutex::new(None),
            page_size: AtomicUsize::new(usize::MAX),
            escape_listing: AtomicBool::new(false),
            listing: Mutex::new(Listing::Normal),
            listed_size: Mutex::new(None),
            list_requests: AtomicUsize::new(0),
            fail_list_after: Mutex::new(None),
            raw_list_after: Mutex::new(None),
            echo_next_error: Mutex::new(None),
            requests: AtomicUsize::new(0),
            refused: AtomicUsize::new(0),
            next_id: AtomicUsize::new(1),
        });
        let app = Router::new()
            .fallback(any(handle))
            // the client uploads 8 MiB parts by default; axum's limit is 2 MB unless raised
            .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024))
            .with_state(inner.clone());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        // the tree guard would delete the dir while the server still writes: keep it until drop
        std::mem::forget(root);
        StandIn { base, root: dir, inner, server: Some(server) }
    }

    /// Serve virtual-host style for `bucket` (no bucket in the path; the Host names it). A test
    /// still connects through `route_via`, since no DNS name points at the stand-in.
    pub fn virtual_host(&self, bucket: &str) {
        *self.inner.virtual_bucket.lock().unwrap() = Some(bucket.to_string());
    }

    /// The Host a virtual-host style client must send.
    pub fn virtual_authority(&self, bucket: &str) -> String {
        format!("{bucket}.{}", self.inner.host)
    }

    pub fn requests(&self) -> usize {
        self.inner.requests.load(Ordering::Relaxed)
    }

    /// D-459: make the listing report every key under `prefix` at `size` (a provider that stored the
    /// object short), or hide it from the listing when `None` - although the object is there to GET.
    pub fn misreport_listed_size(&self, prefix: &str, size: Option<u64>) {
        *self.inner.listed_size.lock().unwrap() = Some((prefix.to_string(), size));
    }

    /// Let the first `successful` list-type=2 requests be answered normally, then answer every one
    /// with a 503 (a transient storage error during the nightly old-copy probe).
    pub fn fail_list_after(&self, successful: usize) {
        *self.inner.fail_list_after.lock().unwrap() = Some(successful);
    }

    /// Let the first `successful` list requests be answered normally, then answer every one with a
    /// 200 carrying `body` (a listing that looks like one but is malformed).
    pub fn raw_list_after(&self, successful: usize, body: &str) {
        *self.inner.raw_list_after.lock().unwrap() = Some((successful, body.to_string()));
    }

    pub fn refused(&self) -> usize {
        self.inner.refused.load(Ordering::Relaxed)
    }

    /// Make the next refused request answer 403 with `text` in its message (a service echoing what
    /// it was sent, for the secret tests).
    pub fn echo_next_error(&self, text: &str) {
        *self.inner.echo_next_error.lock().unwrap() = Some(text.to_string());
    }

    /// Run `hook` once, when the next part arrives and before it is stored.
    pub fn on_part(&self, hook: impl FnOnce() + Send + 'static) {
        *self.inner.on_part.lock().unwrap() = Some(Box::new(hook));
    }

    /// Run `hook` once, when the next completion arrives and before it is answered.
    pub fn on_complete(&self, hook: impl FnOnce() + Send + 'static) {
        *self.inner.on_complete.lock().unwrap() = Some(Box::new(hook));
    }

    /// Fail the next upload of this part number once, with a 500 (the retry test).
    pub fn fail_part_once(&self, number: u32) {
        *self.inner.fail_part_once.lock().unwrap() = Some(number);
    }

    /// Return list answers in pages of this many keys (the default is everything).
    pub fn page_size(&self, size: usize) {
        self.inner.page_size.store(size, Ordering::Relaxed);
    }

    /// Answer listings in a way the pagination guards must refuse (see [`Listing`]).
    pub fn listing(&self, mode: Listing) {
        *self.inner.listing.lock().unwrap() = mode;
    }

    /// XML-escape keys and continuation tokens in list answers, as a standards-compliant provider
    /// does (`&` becomes `&amp;` and so on).
    pub fn xml_escape_listing(&self) {
        self.inner.escape_listing.store(true, Ordering::Relaxed);
    }

    /// Answer the next completion with HTTP 200 and an `<Error>` body carrying `code` (as S3 does
    /// while assembling the object), leaving the upload in place so a retry can complete it. An
    /// empty code answers a 200 with no result at all.
    pub fn fail_complete_once(&self, code: &str) {
        self.fail_complete_times(1, code);
    }

    /// Answer the next `times` completions that way (a retry consumes one each).
    pub fn fail_complete_times(&self, times: u32, code: &str) {
        *self.inner.fail_complete_once.lock().unwrap() =
            Some((code.to_string(), "completion failed while assembling".into(), times));
    }

    /// Answer the next completion with a 200 and an `<Error>` whose message is `message` (a service
    /// echoing what it was sent).
    pub fn fail_complete_message_once(&self, code: &str, message: &str) {
        *self.inner.fail_complete_once.lock().unwrap() = Some((code.to_string(), message.to_string(), 1));
    }

    pub fn empty_complete_once(&self) {
        self.fail_complete_once("");
    }

    pub fn object(&self, key: &str) -> Option<Vec<u8>> {
        let meta = self.inner.objects.lock().unwrap().get(key).cloned()?;
        std::fs::read(meta.file).ok()
    }

    /// The object as a file, for a test that streams a large one instead of loading it whole.
    pub fn object_file(&self, key: &str) -> Option<std::fs::File> {
        let meta = self.inner.objects.lock().unwrap().get(key).cloned()?;
        std::fs::File::open(meta.file).ok()
    }

    pub fn has_object(&self, key: &str) -> bool {
        self.inner.objects.lock().unwrap().contains_key(key)
    }

    pub fn object_size(&self, key: &str) -> Option<u64> {
        self.inner.objects.lock().unwrap().get(key).map(|m| m.size)
    }

    pub fn keys(&self) -> Vec<String> {
        self.inner.objects.lock().unwrap().keys().cloned().collect()
    }

    /// Unfinished multipart uploads still held (the abort test asserts zero).
    pub fn open_uploads(&self) -> usize {
        self.inner.uploads.lock().unwrap().len()
    }

    /// Remove an object, as a lifecycle rule or another client would (the removed-object test).
    pub fn remove(&self, key: &str) -> bool {
        let meta = self.inner.objects.lock().unwrap().remove(key);
        match meta {
            Some(meta) => {
                let _ = std::fs::remove_file(meta.file);
                true
            }
            None => false,
        }
    }

    /// Put an object behind the client's back (the tampered-object test).
    pub fn put_raw(&self, key: &str, bytes: &[u8]) {
        let file = self.inner.object_path(key);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, bytes).unwrap();
        self.inner.objects.lock().unwrap().insert(
            key.to_string(),
            ObjectMeta { file, size: bytes.len() as u64, last_modified: "2026-11-17T00:00:00Z".into() },
        );
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            server.abort();
        }
        if self.root.is_dir() {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

fn test_dir() -> PathBuf {
    let root = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("CARGO_TARGET_TMPDIR").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir);
    root.join(format!("offsite-standin-{:016x}", rand::random::<u64>()))
}

impl Inner {
    fn object_path(&self, key: &str) -> PathBuf {
        self.root.join("objects").join(hex(key.as_bytes()))
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// One request, as the verifier sees it.
struct Seen<'a> {
    method: &'a str,
    /// The raw request path (already percent-encoded by the client).
    path: &'a str,
    query: &'a str,
    headers: &'a HeaderMap,
    body: &'a [u8],
}

async fn handle(
    State(inner): State<Arc<Inner>>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    inner.requests.fetch_add(1, Ordering::Relaxed);
    let seen = Seen {
        method: method.as_str(),
        path: uri.path(),
        query: uri.query().unwrap_or_default(),
        headers: &headers,
        body: &body,
    };
    if let Err(why) = verify(&seen, &inner) {
        inner.refused.fetch_add(1, Ordering::Relaxed);
        let echo = inner.echo_next_error.lock().unwrap().take();
        let why = match echo {
            Some(text) => format!("{why}: {text}"),
            None => why,
        };
        return (StatusCode::FORBIDDEN, xml_error("SignatureDoesNotMatch", &why)).into_response();
    }
    let virtual_bucket = inner.virtual_bucket.lock().unwrap().clone();
    let (bucket, key) = match virtual_bucket {
        Some(bucket) => (bucket, uri.path().trim_start_matches('/').to_string()),
        None => match split_path(uri.path()) {
            Some(parts) => parts,
            None => return (StatusCode::BAD_REQUEST, xml_error("InvalidURI", "no bucket in the path")).into_response(),
        },
    };
    if bucket != "chorus-test" {
        return (StatusCode::NOT_FOUND, xml_error("NoSuchBucket", "no such bucket")).into_response();
    }
    let query: Vec<(String, String)> = parse_query(uri.query().unwrap_or_default());
    let param = |name: &str| query.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
    match method {
        Method::POST if param("uploads").is_some() => {
            let id = format!("upload-{}", inner.next_id.fetch_add(1, Ordering::Relaxed));
            inner.uploads.lock().unwrap().insert(id.clone(), Upload { key: key.clone(), parts: BTreeMap::new() });
            (
                StatusCode::OK,
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?><InitiateMultipartUploadResult>\
                     <Bucket>{bucket}</Bucket><Key>{key}</Key><UploadId>{id}</UploadId>\
                     </InitiateMultipartUploadResult>"
                ),
            )
                .into_response()
        }
        Method::PUT if param("partNumber").is_some() => {
            let number: u32 = match param("partNumber").and_then(|v| v.parse().ok()) {
                Some(n) => n,
                None => {
                    return (StatusCode::BAD_REQUEST, xml_error("InvalidArgument", "bad part number")).into_response();
                }
            };
            let upload_id = param("uploadId").unwrap_or_default();
            let hook = inner.on_part.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
            // A 500 for one part, once: the retry test. Read and clear the flag in one short lock.
            let fail_now = {
                let mut flag = inner.fail_part_once.lock().unwrap();
                if *flag == Some(number) {
                    *flag = None;
                    true
                } else {
                    false
                }
            };
            if fail_now {
                return (StatusCode::INTERNAL_SERVER_ERROR, xml_error("InternalError", "try again")).into_response();
            }
            let mut uploads = inner.uploads.lock().unwrap();
            let Some(upload) = uploads.get_mut(&upload_id) else {
                return (StatusCode::NOT_FOUND, xml_error("NoSuchUpload", "no such upload")).into_response();
            };
            if upload.key != key {
                return (StatusCode::BAD_REQUEST, xml_error("InvalidRequest", "wrong key")).into_response();
            }
            let part = inner.root.join("parts").join(format!("{upload_id}-{number}"));
            std::fs::create_dir_all(part.parent().unwrap()).unwrap();
            std::fs::write(&part, &body).unwrap();
            upload.parts.insert(number, part);
            let etag = format!("\"{}\"", hex(&sha256(&body)));
            (StatusCode::OK, [(axum::http::header::ETAG, etag)], Vec::<u8>::new()).into_response()
        }
        Method::POST if param("uploadId").is_some() => {
            let upload_id = param("uploadId").unwrap_or_default();
            let hook = inner.on_complete.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
            // A completion that answers 200 with an error body, or with no result: the upload stays
            // open so the client's retry (or abort) decides what happens next.
            let fail = {
                let mut slot = inner.fail_complete_once.lock().unwrap();
                let mut fail = None;
                let mut clear = false;
                if let Some((code, message, remaining)) = slot.as_mut() {
                    fail = Some((code.clone(), message.clone()));
                    *remaining -= 1;
                    clear = *remaining == 0;
                }
                if clear {
                    *slot = None;
                }
                fail
            };
            if let Some((code, message)) = fail {
                if code.is_empty() {
                    return (StatusCode::OK, String::new()).into_response();
                }
                return (StatusCode::OK, xml_error(&code, &message)).into_response();
            }
            let Some(upload) = inner.uploads.lock().unwrap().remove(&upload_id) else {
                return (StatusCode::NOT_FOUND, xml_error("NoSuchUpload", "no such upload")).into_response();
            };
            // The completion body names the parts and their order; S3 assembles them in that order.
            let requested = complete_parts(&String::from_utf8_lossy(&body));
            let order: Vec<u32> = if requested.is_empty() { upload.parts.keys().copied().collect() } else { requested };
            let file = inner.object_path(&key);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            {
                use std::io::Write;
                let mut out = std::fs::File::create(&file).unwrap();
                for number in &order {
                    let Some(part) = upload.parts.get(number) else {
                        return (StatusCode::BAD_REQUEST, xml_error("InvalidPart", "a part is missing"))
                            .into_response();
                    };
                    let bytes = std::fs::read(part).unwrap();
                    out.write_all(&bytes).unwrap();
                }
                out.sync_all().unwrap();
            }
            for part in upload.parts.values() {
                let _ = std::fs::remove_file(part);
            }
            let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
            inner
                .objects
                .lock()
                .unwrap()
                .insert(key.clone(), ObjectMeta { file, size, last_modified: "2026-11-17T00:00:00Z".into() });
            (StatusCode::OK, format!("<CompleteMultipartUploadResult><Key>{key}</Key></CompleteMultipartUploadResult>"))
                .into_response()
        }
        Method::DELETE if param("uploadId").is_some() => {
            let upload_id = param("uploadId").unwrap_or_default();
            let upload = inner.uploads.lock().unwrap().remove(&upload_id);
            if let Some(upload) = upload {
                for part in upload.parts.values() {
                    let _ = std::fs::remove_file(part);
                }
                StatusCode::NO_CONTENT.into_response()
            } else {
                (StatusCode::NOT_FOUND, xml_error("NoSuchUpload", "no such upload")).into_response()
            }
        }
        Method::PUT => {
            let file = inner.object_path(&key);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, &body).unwrap();
            inner.objects.lock().unwrap().insert(
                key.clone(),
                ObjectMeta { file, size: body.len() as u64, last_modified: "2026-11-17T00:00:00Z".into() },
            );
            StatusCode::OK.into_response()
        }
        Method::GET if key.is_empty() => {
            // A transient storage error during a listing (the old-copy probe's test): fail every
            // list request after the named number with a retryable 503.
            let list_number = inner.list_requests.fetch_add(1, Ordering::Relaxed) + 1;
            if inner.fail_list_after.lock().unwrap().is_some_and(|after| list_number > after) {
                return (StatusCode::SERVICE_UNAVAILABLE, xml_error("ServiceUnavailable", "try again")).into_response();
            }
            let raw = inner.raw_list_after.lock().unwrap().clone();
            if let Some((after, body)) = raw
                && list_number > after
            {
                return (StatusCode::OK, body).into_response();
            }
            // A 200 that is not a listing: an error body or arbitrary bytes (a broken proxy).
            match *inner.listing.lock().unwrap() {
                Listing::ErrorBody(body) => return (StatusCode::OK, body).into_response(),
                Listing::RawBody(body) => return (StatusCode::OK, body).into_response(),
                _ => {}
            }
            // list-type=2 under a prefix, in pages when a test asks for them
            let prefix = param("prefix").unwrap_or_default();
            let after = param("continuation-token").unwrap_or_default();
            let page = inner.page_size.load(Ordering::Relaxed).max(1);
            let escape_listing = inner.escape_listing.load(Ordering::Relaxed);
            let objects = inner.objects.lock().unwrap();
            let misreport = inner.listed_size.lock().unwrap().clone();
            let mut names: Vec<&String> = objects
                .keys()
                .filter(|name| {
                    name.starts_with(&prefix)
                        && (after.is_empty() || name.as_str() > after.as_str())
                        && !matches!(&misreport, Some((p, None)) if name.starts_with(p))
                })
                .collect();
            let more = names.len() > page;
            names.truncate(page);
            let next = names.last().map(|name| (*name).clone());
            let mut xml = String::from(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ListBucketResult><IsTruncated>false</IsTruncated>",
            );
            for name in &names {
                let meta = &objects[*name];
                let key = if escape_listing { xml_escape(name) } else { (*name).clone() };
                let size = match &misreport {
                    Some((p, Some(size))) if name.starts_with(p) => *size,
                    _ => meta.size,
                };
                xml.push_str(&format!(
                    "<Contents><Key>{key}</Key><LastModified>{}</LastModified><Size>{size}</Size></Contents>",
                    meta.last_modified
                ));
            }
            if more {
                xml = xml.replace("<IsTruncated>false</IsTruncated>", "<IsTruncated>true</IsTruncated>");
                let token = next.unwrap_or_default();
                let token = if escape_listing { xml_escape(&token) } else { token };
                xml.push_str(&format!("<NextContinuationToken>{token}</NextContinuationToken>"));
            }
            // The hostile-to-a-client answers the pagination tests need.
            match *inner.listing.lock().unwrap() {
                Listing::Normal => {}
                Listing::TruncatedWithoutToken => {
                    xml = xml.replace("<IsTruncated>false</IsTruncated>", "<IsTruncated>true</IsTruncated>");
                    if let Some(start) = xml.find("<NextContinuationToken>") {
                        let end = xml.find("</NextContinuationToken>").map(|e| e + "</NextContinuationToken>".len());
                        if let Some(end) = end {
                            xml.replace_range(start..end, "");
                        }
                    }
                }
                Listing::RepeatedToken => {
                    xml = xml.replace("<IsTruncated>false</IsTruncated>", "<IsTruncated>true</IsTruncated>");
                    if let Some(start) = xml.find("<NextContinuationToken>") {
                        let end = xml.find("</NextContinuationToken>").map(|e| e + "</NextContinuationToken>".len());
                        if let Some(end) = end {
                            xml.replace_range(start..end, "");
                        }
                    }
                    xml.push_str("<NextContinuationToken>stuck-token</NextContinuationToken>");
                }
                Listing::EndlessTokens => {
                    xml = xml.replace("<IsTruncated>false</IsTruncated>", "<IsTruncated>true</IsTruncated>");
                    if let Some(start) = xml.find("<NextContinuationToken>") {
                        let end = xml.find("</NextContinuationToken>").map(|e| e + "</NextContinuationToken>".len());
                        if let Some(end) = end {
                            xml.replace_range(start..end, "");
                        }
                    }
                    let fresh = inner.next_id.fetch_add(1, Ordering::Relaxed);
                    xml.push_str(&format!("<NextContinuationToken>page-{fresh}</NextContinuationToken>"));
                }
                Listing::ErrorBody(_) | Listing::RawBody(_) => {}
            }
            xml.push_str("</ListBucketResult>");
            (StatusCode::OK, xml).into_response()
        }
        Method::GET => {
            let meta = inner.objects.lock().unwrap().get(&key).cloned();
            match meta {
                Some(meta) => match std::fs::read(&meta.file) {
                    Ok(bytes) => (StatusCode::OK, bytes).into_response(),
                    Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, xml_error("InternalError", "gone")).into_response(),
                },
                None => (StatusCode::NOT_FOUND, xml_error("NoSuchKey", "no such key")).into_response(),
            }
        }
        _ => (StatusCode::METHOD_NOT_ALLOWED, xml_error("MethodNotAllowed", "not in the stand-in")).into_response(),
    }
}

/// `/{bucket}` or `/{bucket}/{key...}` → (bucket, key).
fn split_path(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix('/')?;
    match rest.split_once('/') {
        Some((bucket, key)) => Some((decode(bucket), key.split('/').map(decode).collect::<Vec<_>>().join("/"))),
        None => Some((decode(rest), String::new())),
    }
}

fn xml_error(code: &str, message: &str) -> String {
    format!("<Error><Code>{code}</Code><Message>{message}</Message></Error>")
}

/// XML-escape text the way a provider does inside listing XML.
fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

fn parse_query(raw: &str) -> Vec<(String, String)> {
    if raw.is_empty() {
        return Vec::new();
    }
    raw.split('&')
        .map(|pair| match pair.split_once('=') {
            Some((name, value)) => (decode(name), decode(value)),
            None => (decode(pair), String::new()),
        })
        .collect()
}

/// `<PartNumber>2</PartNumber>` values, in the order the body lists them.
fn complete_parts(xml: &str) -> Vec<u32> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<PartNumber>") {
        rest = &rest[start + "<PartNumber>".len()..];
        let Some(end) = rest.find("</PartNumber>") else { break };
        let value = &rest[..end];
        rest = &rest[end + "</PartNumber>".len()..];
        if let Ok(number) = value.trim().parse() {
            out.push(number);
        }
    }
    out
}

// ─── the independent verifier ────────────────────────────────────────────────

/// Everything about a request that SigV4 covers, checked against the header the client sent.
fn verify(seen: &Seen<'_>, inner: &Inner) -> Result<(), String> {
    let (access_key, secret, region) = (&inner.access_key, &inner.secret, &inner.region);
    // The Host must be the one the addressing style says, or a proxy could route it elsewhere.
    let expected_host = match inner.virtual_bucket.lock().unwrap().as_deref() {
        Some(bucket) => format!("{bucket}.{}", inner.host),
        None => inner.host.clone(),
    };
    let got_host = header_value(seen.headers, "host")?;
    if got_host != expected_host {
        return Err(format!("Host {got_host} is not {expected_host}"));
    }
    let header = seen.headers.get("authorization").and_then(|v| v.to_str().ok()).ok_or("no Authorization header")?;
    let rest = header.strip_prefix("AWS4-HMAC-SHA256 ").ok_or("not an AWS4-HMAC-SHA256 request")?;
    let field = |name: &str| -> Option<String> {
        rest.split(", ").find_map(|part| part.strip_prefix(name)?.strip_prefix('=').map(str::to_string))
    };
    let credential = field("Credential").ok_or("no Credential")?;
    let signed_headers = field("SignedHeaders").ok_or("no SignedHeaders")?;
    let signature = field("Signature").ok_or("no Signature")?;
    let parts: Vec<&str> = credential.split('/').collect();
    if parts.len() != 5 {
        return Err("a credential scope has five parts".into());
    }
    if parts[0] != access_key {
        return Err("unknown access key".into());
    }
    if parts[2] != region || parts[3] != "s3" || parts[4] != "aws4_request" {
        return Err(format!("unexpected scope {}", credential));
    }
    if parts[1].len() != 8 {
        return Err("a credential scope needs the date".into());
    }
    let amz_date = header_value(seen.headers, "x-amz-date")?;
    if !amz_date.starts_with(parts[1]) {
        return Err("the date and x-amz-date disagree".into());
    }
    let signed_at = amz_seconds(&amz_date).ok_or("x-amz-date is not YYYYMMDDTHHMMSSZ")?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    if (now - signed_at).unsigned_abs() > 15 * 60 {
        return Err("x-amz-date is more than 15 minutes from now".into());
    }
    let content_hash = header_value(seen.headers, "x-amz-content-sha256")?;
    if content_hash != "UNSIGNED-PAYLOAD" {
        let actual = hex(&sha256(seen.body));
        if actual != content_hash {
            return Err("x-amz-content-sha256 does not match the body".into());
        }
    }

    // Canonical request, from the request as received: its own encoder, its own sort.
    let decoded = seen.path.split('/').map(decode).collect::<Vec<_>>().join("/");
    let uri = encode_path(&decoded);
    let mut query: Vec<(String, String)> =
        parse_query(seen.query).into_iter().map(|(n, v)| (encode_query(&n), encode_query(&v))).collect();
    query.sort();
    let canonical_query = query.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("&");
    let mut canonical_headers = String::new();
    for name in signed_headers.split(';') {
        let value = header_value(seen.headers, name)?;
        canonical_headers.push_str(&format!("{name}:{}\n", collapse(&value)));
    }
    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        seen.method, uri, canonical_query, canonical_headers, signed_headers, content_hash
    );
    let scope = format!("{}/{region}/s3/aws4_request", parts[1]);
    let string_to_sign =
        format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", hex(&sha256(canonical_request.as_bytes())));
    let expected = hex(&hmac(&signing_key(secret, parts[1], region), string_to_sign.as_bytes()));
    if expected != signature {
        return Err("the signature does not match".into());
    }
    Ok(())
}

fn header_value(headers: &HeaderMap, name: &str) -> Result<String, String> {
    // Every value of a header the signature covers, so a duplicate cannot hide behind the first.
    let mut values = headers.get_all(name).iter();
    let first = values
        .next()
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| format!("the signed header {name} is missing"))?
        .to_string();
    if values.next().is_some() {
        return Err(format!("the signed header {name} is sent more than once"));
    }
    Ok(first)
}

/// `YYYYMMDDTHHMMSSZ` to seconds since the epoch, as its own implementation.
fn amz_seconds(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() != 16 || bytes[8] != b'T' || bytes[15] != b'Z' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let year = number(0..4)?;
    let month = number(4..6)?;
    let day = number(6..8)?;
    let hour = number(9..11)?;
    let minute = number(11..13)?;
    let second = number(13..15)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Its own RFC 3986 encoder, written separately from the signer's: a path segment keeps `/`
/// separators, a query name or value encodes them.
fn encode_path(text: &str) -> String {
    text.split('/').map(encode_query).collect::<Vec<_>>().join("/")
}

fn encode_query(text: &str) -> String {
    let mut out = String::new();
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(*byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn collapse(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    use hmac::{Hmac, Mac};
    let mut mac = <Hmac<sha2::Sha256> as Mac>::new_from_slice(key).unwrap();
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn signing_key(secret: &str, date: &str, region: &str) -> Vec<u8> {
    let k_date = hmac(format!("AWS4{secret}").as_bytes(), date.as_bytes());
    let k_region = hmac(&k_date, region.as_bytes());
    let k_service = hmac(&k_region, b"s3");
    hmac(&k_service, b"aws4_request")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_own_encoder_and_parser_round_trip() {
        assert_eq!(encode_path("a b/c"), "a%20b/c");
        assert_eq!(encode_query("a b/c"), "a%20b%2Fc");
        assert_eq!(decode("a%20b%2Fc"), "a b/c");
        assert_eq!(parse_query("a=1&b=x%20y"), vec![("a".into(), "1".into()), ("b".into(), "x y".into())]);
        assert_eq!(split_path("/chorus-test/a/b.age"), Some(("chorus-test".into(), "a/b.age".into())));
        assert_eq!(split_path("/chorus-test"), Some(("chorus-test".into(), String::new())));
    }
}
