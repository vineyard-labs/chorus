//! A small S3 client for offsite backups (D-165, D-425) over the server's existing HTTP client:
//! multipart upload (create, part, complete, abort), a streamed get and a prefix list.
//!
//! Two HTTP clients: control requests (everything but a download) are bounded at 120 s in total, so
//! a dead socket cannot hang the nightly job; a whole-object GET through [`S3::get`] has no total
//! limit, because a 200 MiB backup at 1 MiB/s would otherwise always fail, and every client has a
//! 60 s idle-read timeout, so a download that truly stalls still fails. The owner's check and restore
//! read through [`S3::get`] with a byte budget from the upload receipt and a progress policy
//! (`fetch::ProgressPolicy`), so neither an oversized body nor a peer that makes no progress can
//! hold them.
//!
//! A listing is followed page by page and never taken on trust: a truncated page without a usable
//! continuation token is an error, a token that repeats is refused, and a traversal is bounded, so
//! a broken service cannot silently hide objects or loop forever.
//!
//! Diagnostics use the HTTP status, recognized service codes, and fixed transport messages.
//! Signed routing details and credentials stay in the request.

use std::time::Duration;

use bytes::Bytes;
use reqwest::{Method, Url};
use sha2::{Digest, Sha256};

use crate::config::Offsite;
use crate::offsite::sigv4::{self, Credentials, Payload, SignInput, Signed};

/// One listed object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Object {
    pub key: String,
    pub size: u64,
    pub last_modified: String,
}

#[derive(Debug, thiserror::Error)]
pub enum S3Error {
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    Credentials(String),
    #[error(transparent)]
    Sign(#[from] sigv4::SigError),
    #[error("the request to storage failed: {0}")]
    Http(String),
    #[error("storage answered HTTP {status}{}", .detail.as_deref().map(|d| format!(": {d}")).unwrap_or_default())]
    Status { status: u16, detail: Option<String> },
    /// A 200 whose body is an error (S3 completes a multipart upload that way): not retryable.
    #[error("storage refused the request: {0}")]
    Refused(String),
    #[error("storage answered something that isn't the expected XML: {0}")]
    Xml(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// How long a control request may take in total: generous for an 8 MiB part on a slow link, short
/// enough that a stalled socket cannot hang the nightly job forever.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a read may go without data before the request fails (every client, downloads included).
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The most bytes a control response may carry (a listing page, a completion answer). A listing of
/// 100,000 keys is about 10.6 MB, so this bounds a misplaced object while leaving room.
const CONTROL_BODY_LIMIT: usize = 64 * 1024 * 1024;
/// Error bodies: only the service's message is wanted.
const ERROR_BODY_LIMIT: usize = 64 * 1024;
/// Multipart create/complete answers.
const XML_BODY_LIMIT: usize = 1024 * 1024;

/// The service a bucket lives on, and the credentials to reach it.
pub struct S3 {
    /// Control requests: list, create, part upload, complete, abort, put. Bounded in total.
    http: reqwest::Client,
    /// Whole-object reads: no total timeout (a large backup on a slow link must finish), but the
    /// same connection and idle-read timeouts as the control client.
    http_download: reqwest::Client,
    endpoint: Url,
    bucket: String,
    region: String,
    path_style: bool,
    credentials: Credentials,
    service: &'static str,
    /// Where requests connect, when a test's stand-in answers for the real host.
    route: Option<String>,
    /// The most bytes a control response may carry before the request fails (tests shrink it).
    control_limit: usize,
}

/// One HTTP client: a total request deadline (`None` for downloads) and an idle-read deadline.
/// Redirects are never followed: a signed request is for one origin, and reqwest's cross-origin
/// cleanup would not remove the `x-amz-security-token` header we sign and send.
fn build_client(request: Option<Duration>, read: Duration) -> Result<reqwest::Client, S3Error> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(read)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("Chorus/", env!("CARGO_PKG_VERSION")));
    if let Some(request) = request {
        builder = builder.timeout(request);
    }
    builder.build().map_err(|_| S3Error::Config("can't build the offsite HTTP client".into()))
}

impl S3 {
    pub fn new(offsite: &Offsite, credentials: Credentials) -> Result<S3, S3Error> {
        let endpoint =
            Url::parse(offsite.endpoint.trim()).map_err(|_| S3Error::Config("offsite.endpoint is not a URL".into()))?;
        if !matches!(endpoint.scheme(), "http" | "https") {
            return Err(S3Error::Config("offsite.endpoint must be http or https".into()));
        }
        // D-464: no signed request (and no session token) over plain HTTP to another machine.
        if !crate::config::endpoint_transport_ok(&endpoint) {
            return Err(S3Error::Config(crate::config::PLAIN_HTTP_REMOTE.into()));
        }
        if offsite.bucket.trim().is_empty() {
            return Err(S3Error::Config("offsite.bucket is empty".into()));
        }
        // Astra R2-4: every request, object key, receipt and listing goes through a client made
        // here, so a routing value carrying a private key or one of these credentials stops before
        // anything is signed, sent or recorded.
        if offsite.routing_carries_secret(&credentials.values()) {
            return Err(S3Error::Config(crate::config::ROUTING_SECRET.into()));
        }
        Ok(S3 {
            http: build_client(Some(CONTROL_TIMEOUT), READ_TIMEOUT)?,
            http_download: build_client(None, READ_TIMEOUT)?,
            endpoint,
            bucket: offsite.bucket.trim().to_string(),
            region: offsite.region.trim().to_string(),
            path_style: offsite.path_style,
            credentials,
            service: "s3",
            route: None,
            control_limit: CONTROL_BODY_LIMIT,
        })
    }

    /// Rebuild both HTTP clients with these timeouts; tests use short ones. `request` bounds the
    /// control requests in total; `read` is the idle-read timeout for both clients. The download
    /// client carries no total deadline of its own: a whole-object read is bounded by the caller's
    /// progress policy ([`S3::get`]), not by the client.
    pub fn set_timeouts(&mut self, request: Duration, read: Duration) {
        if let Ok(http) = build_client(Some(request), read) {
            self.http = http;
        }
        if let Ok(download) = build_client(None, read) {
            self.http_download = download;
        }
    }

    /// Shrink or raise the control-response byte limit; tests use a small one to pin the cut-off.
    pub fn set_control_limit(&mut self, limit: usize) {
        self.control_limit = limit;
    }

    /// Read a whole control response, refusing to buffer more than `limit` bytes: the limit counts
    /// bytes actually read, so a chunked reply with no Content-Length is bounded too, and the read
    /// stops as soon as the cap is crossed.
    async fn read_capped(&self, mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>, S3Error> {
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
            if body.len().saturating_add(chunk.len()) > limit {
                return Err(S3Error::Xml(format!("the response is larger than the {limit}-byte limit")));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    /// The credentials from the environment variables config names, else from the file it names.
    /// Neither the values nor their length appear in an error.
    pub fn credentials(offsite: &Offsite) -> Result<Credentials, S3Error> {
        let env = |name: &str| std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        if let (Some(access), Some(secret)) = (env(&offsite.access_key_env), env(&offsite.secret_key_env)) {
            return Ok(Credentials::new(access, secret, env(&offsite.session_token_env)));
        }
        let path = offsite.credentials_file.trim();
        if !path.is_empty() {
            // On Unix a credentials file readable by anyone else is refused by name and mode, never
            // by content; Windows has no mode bits (OPS says to restrict its ACL instead).
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(path)
                    .map_err(|e| S3Error::Credentials(format!("offsite.credentials_file can't be read: {e}")))?
                    .permissions()
                    .mode();
                if mode & 0o077 != 0 {
                    return Err(S3Error::Credentials(format!(
                        "offsite.credentials_file is readable by group or others (mode {:03o}); make it 0600",
                        mode & 0o777
                    )));
                }
            }
            let text = std::fs::read_to_string(path)
                .map_err(|e| S3Error::Credentials(format!("offsite.credentials_file can't be read: {e}")))?;
            let lines: Vec<&str> =
                text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')).collect();
            return match lines.as_slice() {
                [access, secret, token, ..] if !access.is_empty() && !secret.is_empty() => {
                    Ok(Credentials::new(*access, *secret, (!token.is_empty()).then(|| token.to_string())))
                }
                [access, secret] if !access.is_empty() && !secret.is_empty() => {
                    Ok(Credentials::new(*access, *secret, None))
                }
                _ => Err(S3Error::Credentials(
                    "offsite.credentials_file needs an access key id and a secret key, one per line".into(),
                )),
            };
        }
        Err(S3Error::Credentials("no S3 credentials in the configured environment or credentials file".into()))
    }

    /// `host[:port]`, the default port left out: the value of the `Host` header being signed.
    fn authority(&self) -> String {
        let host = self.endpoint.host_str().unwrap_or_default();
        match self.endpoint.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        }
    }

    /// The host that serves one object: the endpoint itself (path style) or the bucket in front
    /// of it (virtual-host style). Lowercased, because the Host header is case-insensitive and the
    /// signature covers the lowercased form: what is signed and what is sent must be one value.
    fn object_host(&self) -> String {
        let host = if self.path_style {
            self.authority()
        } else {
            let host = self.endpoint.host_str().unwrap_or_default();
            match self.endpoint.port() {
                Some(port) => format!("{}.{host}:{port}", self.bucket),
                None => format!("{}.{host}", self.bucket),
            }
        };
        host.to_ascii_lowercase()
    }

    /// The URL (scheme://host/path?query) for one object, and the path the signature covers.
    fn url_host(&self) -> String {
        self.object_host()
    }

    /// Send requests to `base` (`http://127.0.0.1:port`) instead of the object's host, while still
    /// signing and addressing the real one. For the in-process stand-in, whose address no DNS name
    /// points at; production never calls this.
    pub fn route_via(&mut self, base: &str) {
        self.route = Some(base.trim_end_matches('/').to_string());
    }

    /// Where a request connects: the object's own host, or the stand-in's address.
    fn connect_base(&self) -> String {
        match &self.route {
            Some(base) => base.clone(),
            None => format!("{}://{}", self.endpoint.scheme(), self.url_host()),
        }
    }

    /// The decoded path of one object, exactly as the signature covers it.
    pub fn object_path(&self, key: &str) -> String {
        let base = self.endpoint.path().trim_end_matches('/');
        let key = key.trim_start_matches('/');
        if self.path_style { format!("{base}/{}/{}", self.bucket, key) } else { format!("{base}/{key}") }
    }

    /// The decoded path of the bucket root, for a list.
    fn bucket_path(&self) -> String {
        let base = self.endpoint.path().trim_end_matches('/');
        if self.path_style {
            format!("{base}/{}", self.bucket)
        } else if base.is_empty() {
            "/".to_string()
        } else {
            format!("{base}/")
        }
    }

    /// Sign and send one request on the control client. See [`S3::send_on`].
    async fn send(
        &self,
        method: Method,
        path: String,
        query: Vec<(String, String)>,
        body: Bytes,
        content_type: Option<&str>,
        prehashed: Option<&str>,
    ) -> Result<reqwest::Response, S3Error> {
        let response = self.send_on(&self.http, method, path, query, body, content_type, prehashed).await?;
        self.expect_success(response).await
    }

    /// Sign and send one request. `path` is decoded (the signer encodes it, and the wire target is
    /// built from that encoding, never from a second one); `content_type` is signed and sent once.
    /// This returns the response after headers so the caller can bound the body it reads.
    #[allow(clippy::too_many_arguments)]
    async fn send_on(
        &self,
        http: &reqwest::Client,
        method: Method,
        path: String,
        query: Vec<(String, String)>,
        body: Bytes,
        content_type: Option<&str>,
        prehashed: Option<&str>,
    ) -> Result<reqwest::Response, S3Error> {
        let host = self.object_host();
        let mut headers: Vec<(String, String)> = Vec::new();
        if let Some(kind) = content_type {
            headers.push(("content-type".into(), kind.into()));
        }
        let now = crate::now_ms();
        let signed: Signed = sigv4::sign(
            &SignInput {
                method: method.as_str(),
                host: &host,
                path: &path,
                query: &query,
                headers: &headers,
                payload: match prehashed {
                    Some(hash) => Payload::Prehashed(hash),
                    None => Payload::Bytes(&body),
                },
                at_ms: now,
            },
            &self.credentials,
            &self.region,
            self.service,
        )?;
        // The wire target is the signed path, byte for byte; the Host header is the signed host.
        let mut target = format!("{}{}", self.connect_base(), signed.path);
        if !signed.query.is_empty() {
            target.push('?');
            target.push_str(&signed.query);
        }
        let mut request =
            http.request(method, target).header("authorization", &signed.authorization).header("host", &host);
        for (name, value) in &signed.headers {
            request = request.header(name, value);
        }
        request.body(body).send().await.map_err(transport_error)
    }

    async fn expect_success(&self, response: reqwest::Response) -> Result<reqwest::Response, S3Error> {
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status().as_u16();
        let body = self
            .read_capped(response, ERROR_BODY_LIMIT)
            .await
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default();
        let detail = service_detail(&body);
        Err(S3Error::Status { status, detail })
    }

    /// Run `attempt` up to three times on a transport error or a 5xx/429, as S3 clients do: a
    /// dropped connection mid-part is not a failed backup.
    async fn with_retry<T, F, Fut>(&self, mut attempt: F) -> Result<T, S3Error>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, S3Error>>,
    {
        let mut last = None;
        for round in 0..3u32 {
            if round > 0 {
                tokio::time::sleep(Duration::from_millis(50 * u64::from(round))).await;
            }
            match attempt().await {
                Ok(value) => return Ok(value),
                Err(error) => {
                    let retryable = match &error {
                        S3Error::Http(_) => true,
                        S3Error::Status { status, .. } => *status >= 500 || *status == 429,
                        _ => false,
                    };
                    last = Some(error);
                    if !retryable {
                        break;
                    }
                }
            }
        }
        Err(last.expect("a loop runs at least once"))
    }

    /// A plain put. Not used by the backup path (which uploads in parts); kept as the simplest
    /// signed request, which the client's tests drive.
    #[doc(hidden)]
    pub async fn put_object(&self, key: &str, body: impl Into<Bytes>, content_type: &str) -> Result<(), S3Error> {
        let body = body.into();
        let path = self.object_path(key);
        self.with_retry(|| async {
            self.send(Method::PUT, path.clone(), vec![], body.clone(), Some(content_type), None).await.map(|_| ())
        })
        .await
    }

    pub async fn create_multipart(&self, key: &str, content_type: &str) -> Result<String, S3Error> {
        let path = self.object_path(key);
        let query = vec![("uploads".to_string(), String::new())];
        let body = self
            .with_retry(|| async {
                let response = self
                    .send(Method::POST, path.clone(), query.clone(), Bytes::new(), Some(content_type), None)
                    .await?;
                // inside the retry: a connection dropped mid-answer is retried, not failed
                let body = self.read_capped(response, XML_BODY_LIMIT).await?;
                Ok(String::from_utf8_lossy(&body).into_owned())
            })
            .await?;
        tag_value(&body, "UploadId").ok_or_else(|| S3Error::Xml("no UploadId in the multipart response".into()))
    }

    /// Upload one part whose SHA-256 the caller already computed (off the async worker); S3 answers
    /// the part's `ETag`, which completing needs.
    pub async fn upload_part_hashed(
        &self,
        key: &str,
        upload: &str,
        number: u32,
        body: impl Into<Bytes>,
        hash: &str,
    ) -> Result<String, S3Error> {
        self.upload_part_body(key, upload, number, body.into(), Some(hash)).await
    }

    /// Upload one part, hashing it here for the signature.
    pub async fn upload_part(
        &self,
        key: &str,
        upload: &str,
        number: u32,
        body: impl Into<Bytes>,
    ) -> Result<String, S3Error> {
        self.upload_part_body(key, upload, number, body.into(), None).await
    }

    async fn upload_part_body(
        &self,
        key: &str,
        upload: &str,
        number: u32,
        body: Bytes,
        prehashed: Option<&str>,
    ) -> Result<String, S3Error> {
        let path = self.object_path(key);
        let query = vec![("partNumber".to_string(), number.to_string()), ("uploadId".to_string(), upload.to_string())];
        let response = self
            .with_retry(|| async {
                self.send(
                    Method::PUT,
                    path.clone(),
                    query.clone(),
                    body.clone(),
                    Some("application/octet-stream"),
                    prehashed,
                )
                .await
            })
            .await?;
        let etag = response
            .headers()
            .get("etag")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
            .ok_or_else(|| S3Error::Xml("no ETag on a part upload".into()))?;
        Ok(etag)
    }

    pub async fn complete_multipart(&self, key: &str, upload: &str, parts: &[(u32, String)]) -> Result<(), S3Error> {
        let mut xml = String::from("<CompleteMultipartUpload>");
        for (number, etag) in parts {
            xml.push_str(&format!("<Part><PartNumber>{number}</PartNumber><ETag>{etag}</ETag></Part>"));
        }
        xml.push_str("</CompleteMultipartUpload>");
        let path = self.object_path(key);
        let query = vec![("uploadId".to_string(), upload.to_string())];
        let result = self
            .with_retry(|| async {
                let response = self
                    .send(
                        Method::POST,
                        path.clone(),
                        query.clone(),
                        Bytes::from(xml.clone()),
                        Some("application/xml"),
                        None,
                    )
                    .await?;
                // S3 documents a 200 whose body is an error: the headers go out before the object
                // is assembled, so the answer is the body, not the status.
                let body = self.read_capped(response, XML_BODY_LIMIT).await?;
                completion_result(&String::from_utf8_lossy(&body))
            })
            .await;
        if let Err(error) = &result {
            // A completion that did not happen leaves parts behind; forget them. (If it did happen
            // and only the answer was lost, the abort is a no-op.)
            let _ = self.abort_multipart(key, upload).await;
            let _ = error;
        }
        result
    }

    /// Abort an unfinished upload; S3 forgets its parts (and stops billing for them).
    pub async fn abort_multipart(&self, key: &str, upload: &str) -> Result<(), S3Error> {
        let path = self.object_path(key);
        let query = vec![("uploadId".to_string(), upload.to_string())];
        self.with_retry(|| async {
            self.send(Method::DELETE, path.clone(), query.clone(), Bytes::new(), None, None).await.map(|_| ())
        })
        .await
    }

    /// Start a streamed get; the caller reads chunks (hashing, decrypting or writing them). This is
    /// a whole-object download, so it runs on the client with no total timeout (the idle-read
    /// timeout still applies): a large backup on a slow link must not be cut off, and the caller
    /// bounds progress while it reads.
    pub async fn get(&self, key: &str) -> Result<reqwest::Response, S3Error> {
        let path = self.object_path(key);
        self.with_retry(|| async {
            let response =
                self.send_on(&self.http_download, Method::GET, path.clone(), vec![], Bytes::new(), None, None).await?;
            if response.status().is_success() {
                return Ok(response);
            }
            // The download client has no total deadline. An error body must never bypass
            // the progress policy that applies to a successful object body.
            Err(S3Error::Status { status: response.status().as_u16(), detail: None })
        })
        .await
    }

    /// A small object in memory, as a control request: bounded in total like a list, with the body
    /// read inside the retry so a connection dropped mid-body is tried again. Not used by the
    /// backup path; kept for the client's tests.
    #[doc(hidden)]
    pub async fn get_bytes(&self, key: &str) -> Result<Vec<u8>, S3Error> {
        let path = self.object_path(key);
        self.with_retry(|| async {
            let response = self.send(Method::GET, path.clone(), vec![], Bytes::new(), None, None).await?;
            self.read_capped(response, self.control_limit).await
        })
        .await
    }

    /// The size storage reports for exactly `key`, from a listing, and `None` when no object has that
    /// key: D-459's proof that a completion was really stored, without a download or the owner's key.
    pub async fn listed_size(&self, key: &str) -> Result<Option<u64>, S3Error> {
        let mut token: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        let mut pages = 0usize;
        loop {
            pages += 1;
            let (objects, next) = self.list_page(key, token.as_deref()).await?;
            if let Some(object) = objects.iter().find(|object| object.key == key) {
                return Ok(Some(object.size));
            }
            match self.advance(next, &mut seen, pages)? {
                Some(next) => token = Some(next),
                None => return Ok(None),
            }
        }
    }

    /// One page of objects under `prefix`, and the token for the next page when there is one. A
    /// truncated page without a usable token is an error: treating it as the end silently loses
    /// objects (and a check or restore would then judge an incomplete listing).
    async fn list_page(&self, prefix: &str, token: Option<&str>) -> Result<(Vec<Object>, Option<String>), S3Error> {
        let path = self.bucket_path();
        let mut query = vec![("list-type".to_string(), "2".to_string())];
        if !prefix.is_empty() {
            query.push(("prefix".to_string(), prefix.to_string()));
        }
        if let Some(token) = token {
            check_token_limit(token)?;
            query.push(("continuation-token".to_string(), token.to_string()));
        }
        let body = self
            .with_retry(|| async {
                let response = self.send(Method::GET, path.clone(), query.clone(), Bytes::new(), None, None).await?;
                let body = self.read_capped(response, self.control_limit).await?;
                let text = String::from_utf8_lossy(&body).into_owned();
                // A 200 is not a listing: an `<Error>` body, HTML from a proxy, or a truncated page
                // would otherwise parse as "no objects" (M2), and a check or restore would judge an
                // incomplete listing.
                listing_result(&text)?;
                Ok(text)
            })
            .await?;
        let objects = parse_list(&body)?;
        let truncated = tag_value(&body, "IsTruncated").as_deref() == Some("true");
        let next = if truncated {
            let token = tag_value(&body, "NextContinuationToken").unwrap_or_default();
            if token.trim().is_empty() {
                return Err(S3Error::Xml(
                    "the listing is truncated but carries no NextContinuationToken, so the rest of it is not reachable"
                        .into(),
                ));
            }
            check_token_limit(&token)?;
            Some(token)
        } else {
            None
        };
        Ok((objects, next))
    }

    /// The token for the page after `pages`, refusing one this traversal already followed and
    /// bounding the number of pages at all: a broken service must fail the call, not loop forever
    /// (and grow the listing without bound).
    fn advance(
        &self,
        next: Option<String>,
        seen: &mut std::collections::HashSet<[u8; 32]>,
        pages: usize,
    ) -> Result<Option<String>, S3Error> {
        let Some(next) = next else {
            return Ok(None);
        };
        if pages >= MAX_PAGES {
            return Err(S3Error::Xml(format!(
                "the listing did not end after {MAX_PAGES} pages; refusing to follow it further"
            )));
        }
        check_token_limit(&next)?;
        if !seen.insert(Sha256::digest(next.as_bytes()).into()) {
            return Err(S3Error::Xml(format!(
                "the listing repeated a continuation token after {pages} pages; refusing to loop"
            )));
        }
        Ok(Some(next))
    }

    /// Objects whose key starts with `prefix`, sorted by key, every page of them.
    pub async fn list(&self, prefix: &str) -> Result<Vec<Object>, S3Error> {
        let mut objects = Vec::new();
        self.for_each_page(prefix, |page| {
            objects.extend_from_slice(page);
            Ok(())
        })
        .await?;
        objects.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(objects)
    }

    /// Walk every page under `prefix`, handing each page to `visit` as it arrives: the caller holds
    /// one page, never the whole listing. The missing/repeated/endless-token guards are the same as
    /// [`S3::list`]'s, because this is what `list` is built on.
    pub async fn for_each_page<F>(&self, prefix: &str, mut visit: F) -> Result<(), S3Error>
    where
        F: FnMut(&[Object]) -> Result<(), S3Error>,
    {
        let mut token: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        let mut pages = 0usize;
        loop {
            pages += 1;
            let (page, next) = self.list_page(prefix, token.as_deref()).await?;
            visit(&page)?;
            match self.advance(next, &mut seen, pages)? {
                Some(next) => token = Some(next),
                None => break,
            }
        }
        Ok(())
    }
}

/// The most pages one listing follows. S3 answers at most 1,000 keys a page, so this is over a
/// million keys: far beyond any bucket this client is pointed at, and low enough that a service
/// which never stops handing out tokens fails the call instead of running forever.
const MAX_PAGES: usize = 1024;
const MAX_CONTINUATION_TOKEN_BYTES: usize = 16 * 1024;

fn check_token_limit(token: &str) -> Result<(), S3Error> {
    if token.len() > MAX_CONTINUATION_TOKEN_BYTES {
        return Err(S3Error::Xml("the continuation token exceeds the byte limit".into()));
    }
    Ok(())
}

/// Judge a CompleteMultipartUpload answer: a `<Error>` (even under HTTP 200) is a failure; the codes
/// AWS documents as retryable become a 5xx so `with_retry` retries them; anything else is terminal.
fn completion_result(body: &str) -> Result<(), S3Error> {
    if let Some(code) = tag_value(body, "Code") {
        let detail = service_detail(body).unwrap_or_else(|| "multipart completion returned an error".into());
        let retryable = matches!(code.as_str(), "InternalError" | "SlowDown" | "ServiceUnavailable");
        return Err(if retryable {
            S3Error::Status { status: 503, detail: Some(detail) }
        } else {
            S3Error::Refused(detail)
        });
    }
    if !body.contains("<CompleteMultipartUploadResult") {
        return Err(S3Error::Xml("the completion answer has no CompleteMultipartUploadResult".into()));
    }
    Ok(())
}

/// Judge a ListObjectsV2 answer: a `<Error>` (even under HTTP 200) is a failure, and a body that is
/// not a complete `ListBucketResult` is one too - `parse_list` would otherwise read it as "no
/// objects" (M2), and an empty listing is a real answer for the old-copy probe.
fn listing_result(body: &str) -> Result<(), S3Error> {
    if let Some(code) = tag_value(body, "Code") {
        let detail = service_detail(body).unwrap_or_else(|| "the listing returned an error".into());
        let retryable = matches!(code.as_str(), "InternalError" | "SlowDown" | "ServiceUnavailable");
        return Err(if retryable {
            S3Error::Status { status: 503, detail: Some(detail) }
        } else {
            S3Error::Refused(detail)
        });
    }
    if !body.contains("<ListBucketResult") || !body.contains("</ListBucketResult>") {
        return Err(S3Error::Xml("the listing answer has no ListBucketResult".into()));
    }
    Ok(())
}

/// Known protocol codes can help an operator diagnose a failure. Everything else is remote text.
fn error_code(body: &str) -> Option<String> {
    let code = tag_value(body, "Code")?;
    matches!(
        code.as_str(),
        "AccessDenied"
            | "AuthorizationHeaderMalformed"
            | "EntityTooSmall"
            | "ExpiredToken"
            | "InternalError"
            | "InvalidAccessKeyId"
            | "InvalidArgument"
            | "InvalidBucketName"
            | "InvalidPart"
            | "InvalidPartOrder"
            | "InvalidRequest"
            | "InvalidToken"
            | "MalformedXML"
            | "NoSuchBucket"
            | "NoSuchKey"
            | "NoSuchUpload"
            | "NotImplemented"
            | "PreconditionFailed"
            | "RequestTimeTooSkewed"
            | "ServiceUnavailable"
            | "SignatureDoesNotMatch"
            | "SlowDown"
    )
    .then_some(code)
}

fn service_detail(body: &str) -> Option<String> {
    match error_code(body) {
        Some(code) if body.contains("<Message>") => Some(format!("{code}: <redacted>")),
        Some(code) => Some(code),
        None if !body.trim().is_empty() => Some("<redacted>".into()),
        None => None,
    }
}

pub(super) fn transport_error(error: reqwest::Error) -> S3Error {
    let cause = if error.is_timeout() {
        "the request timed out"
    } else if error.is_connect() {
        "the connection could not be established"
    } else if error.is_body() {
        "the response body could not be read"
    } else {
        "the HTTP exchange did not complete"
    };
    S3Error::Http(cause.into())
}

/// The text between the first `<tag>` and the next `</tag>`, XML-unescaped (a key or a continuation
/// token a provider escaped, e.g. `&amp;`, must come back as the bytes it names).
pub fn tag_value(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml_unescape(&xml[start..end]))
}

/// Decode the five XML entities and numeric character references (`&#38;`, `&#x26;`). Anything that
/// is not a complete, valid entity is kept literally. Bounded: a reference longer than 10 characters
/// is not one, so a hostile body cannot make this scan far ahead.
pub fn xml_unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            let limit = (i + 12).min(bytes.len());
            // The search window can end inside a UTF-8 code point. An ASCII delimiter
            // found inside it is always at a character boundary.
            if let Some(end) = bytes[i..limit].iter().position(|byte| *byte == b';').map(|offset| i + offset) {
                let entity = &text[i + 1..end];
                let decoded = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ => entity
                        .strip_prefix('#')
                        .and_then(|number| {
                            if let Some(hex) = number.strip_prefix('x') {
                                u32::from_str_radix(hex, 16).ok()
                            } else {
                                number.parse::<u32>().ok()
                            }
                        })
                        .and_then(char::from_u32),
                };
                if let Some(decoded) = decoded {
                    out.push(decoded);
                    i = end + 1;
                    continue;
                }
            }
        }
        // Copy one whole UTF-8 character.
        let ch = text[i..].chars().next().expect("a boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// `<Contents>` blocks of a ListObjectsV2 answer. Every record must be whole and carry a non-empty
/// key and a size that is a number: a listing that does not is a listing error, never an object of
/// size 0 or a record that silently disappears, so nothing is concluded about a copy from it (Astra
/// R2-15). The error names no remote text.
fn parse_list(xml: &str) -> Result<Vec<Object>, S3Error> {
    let malformed = || S3Error::Xml("a listing record has no valid key or size".into());
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<Contents>") {
        rest = &rest[start + "<Contents>".len()..];
        let end = rest.find("</Contents>").ok_or_else(malformed)?;
        let block = &rest[..end];
        rest = &rest[end + "</Contents>".len()..];
        let key = tag_value(block, "Key").filter(|key| !key.is_empty()).ok_or_else(malformed)?;
        let size = tag_value(block, "Size").and_then(|s| s.trim().parse().ok()).ok_or_else(malformed)?;
        out.push(Object { key, size, last_modified: tag_value(block, "LastModified").unwrap_or_default() });
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(out)
}

/// Lowercase hex of some bytes (a digest, an ETag).
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A lowercase hex SHA-256: `sha256_hex(b)` is hex(SHA-256(b)), never a hash of a hash.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_tags_and_lists_parse_without_an_xml_dependency() {
        assert_eq!(tag_value("<a><UploadId>u-1</UploadId></a>", "UploadId").as_deref(), Some("u-1"));
        assert_eq!(tag_value("<a></a>", "UploadId"), None);
        let xml = "<ListBucketResult><Contents><Key>chorus/a.age</Key><Size>12</Size>\
                   <LastModified>2026-11-17T00:00:00Z</LastModified></Contents>\
                   <Contents><Key>chorus/b.age</Key><Size>3</Size></Contents></ListBucketResult>";
        let objects = parse_list(xml).unwrap();
        assert_eq!(objects.len(), 2);
        assert_eq!(objects[1].key, "chorus/b.age");
        assert_eq!(objects[0].size, 12);
        assert_eq!(objects[1].last_modified, "");
    }

    #[test]
    fn listing_refuses_an_oversized_continuation_token() {
        let offsite =
            Offsite { endpoint: "http://127.0.0.1:1".into(), bucket: "test-bucket".into(), ..Offsite::default() };
        let client = S3::new(&offsite, Credentials::new("test", "test", None)).unwrap();
        let mut seen = Default::default();
        let result = client.advance(Some("a".repeat(32 * 1024)), &mut seen, 1);
        assert!(matches!(result, Err(S3Error::Xml(detail)) if detail.contains("continuation token")));
        assert!(seen.is_empty());
    }

    #[tokio::test]
    async fn a_failed_object_get_does_not_wait_for_its_body() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            while !request.ends_with(b"\r\n\r\n") {
                let read = stream.read(&mut chunk).await.unwrap();
                assert!(read > 0);
                request.extend_from_slice(&chunk[..read]);
            }
            stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 20\r\n\r\n").await.unwrap();
            // Keep the connection open with no body so it cannot be read before the control window.
            let _ = stream.read(&mut chunk).await;
        });
        let offsite = Offsite { endpoint, bucket: "test-bucket".into(), ..Offsite::default() };
        let mut client = S3::new(&offsite, Credentials::new("test", "test", None)).unwrap();
        client.set_timeouts(Duration::from_millis(300), Duration::from_secs(10));
        let result = tokio::time::timeout(Duration::from_secs(2), client.get("test.age")).await;
        server.abort();
        let error = result.expect("a failed object GET should return after the status line").unwrap_err();
        assert!(matches!(error, S3Error::Status { status: 403, .. }));
    }

    #[test]
    fn a_listing_answer_that_is_not_a_listbucketresult_is_refused() {
        // M2: `parse_list` turns anything with no `<Contents>` into "no objects". A 200 `<Error>`
        // (which S3 sends for some failures), HTML from a proxy and a truncated page must fail.
        let denied = listing_result("<Error><Code>AccessDenied</Code><Message>no</Message></Error>").unwrap_err();
        assert!(matches!(denied, S3Error::Refused(_)), "{denied:?}");
        assert!(denied.to_string().contains("AccessDenied"), "{denied}");
        let busy = listing_result("<Error><Code>SlowDown</Code></Error>").unwrap_err();
        assert!(matches!(busy, S3Error::Status { status: 503, .. }), "{busy:?}");
        for body in ["<html>not a listing</html>", "", "<ListBucketResult><Contents>"] {
            let error = listing_result(body).unwrap_err();
            assert!(matches!(error, S3Error::Xml(_)), "{body:?}: {error:?}");
        }
        assert!(listing_result("<?xml version=\"1.0\"?><ListBucketResult></ListBucketResult>").is_ok());
    }

    #[test]
    fn xml_entities_before_multibyte_text_are_safe_in_listing_keys() {
        let objects = parse_list("<Contents><Key>chorus/&amp;猫猫猫.age</Key><Size>1</Size></Contents>").unwrap();
        assert_eq!(objects[0].key, "chorus/&猫猫猫.age");
    }

    #[test]
    fn xml_entities_before_multibyte_text_are_safe_in_service_responses() {
        let upload = "<InitiateMultipartUploadResult><UploadId>&amp;猫猫猫</UploadId></InitiateMultipartUploadResult>";
        assert_eq!(tag_value(upload, "UploadId").as_deref(), Some("&猫猫猫"));
        let error = "<Error><Code>AccessDenied</Code><Message>&amp;猫猫猫</Message></Error>";
        assert_eq!(tag_value(error, "Message").as_deref(), Some("&猫猫猫"));
    }

    #[test]
    fn a_service_error_cannot_supply_diagnostic_text() {
        let marker = "synthetic-storage-diagnostic-marker";
        let unknown = format!("<Error><Code>{marker}</Code><Message>{marker}</Message></Error>");
        let known = format!("<Error><Code>AccessDenied</Code><Message>{marker}</Message></Error>");
        assert!(!completion_result(&unknown).unwrap_err().to_string().contains(marker));
        assert_eq!(error_code(&known).as_deref(), Some("AccessDenied"));
        assert_eq!(service_detail(&known).as_deref(), Some("AccessDenied: <redacted>"));
        assert_eq!(service_detail(&unknown).as_deref(), Some("<redacted>"));
    }

    #[tokio::test]
    async fn s3_config_and_transport_errors_omit_urls_and_env_names() {
        let marker = "synthetic-s3-config-marker";
        let bad_url = Offsite { endpoint: format!("not a url {marker}"), bucket: "b".into(), ..Offsite::default() };
        let error = match S3::new(&bad_url, Credentials::new("a", "b", None)) {
            Ok(_) => panic!("invalid endpoint should be refused"),
            Err(error) => error.to_string(),
        };
        assert!(!error.contains(marker), "{error}");

        let missing_creds = Offsite {
            access_key_env: format!("CHORUS_TEST_ABSENT_{marker}"),
            secret_key_env: format!("CHORUS_TEST_SECRET_{marker}"),
            ..Offsite::default()
        };
        let error = S3::credentials(&missing_creds).unwrap_err().to_string();
        assert!(!error.contains(marker), "{error}");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let offsite = Offsite {
            endpoint: format!("http://{addr}/{marker}"),
            bucket: format!("bucket-{marker}"),
            path_style: true,
            ..Offsite::default()
        };
        let mut client = S3::new(&offsite, Credentials::new("a", "b", None)).unwrap();
        client.set_timeouts(Duration::from_secs(2), Duration::from_secs(2));
        let error = client.get_bytes(&format!("{marker}.json")).await.unwrap_err().to_string();
        assert!(!error.contains(marker), "{error}");
    }

    #[test]
    fn a_service_error_code_is_readable() {
        let body = "<Error><Code>AccessDenied</Code><Message>no</Message></Error>";
        assert_eq!(error_code(body).as_deref(), Some("AccessDenied"));
    }

    /// A credentials file as OPS says to make it: 0600 where the platform has modes (the client
    /// refuses a file a group or others can read).
    fn write_credentials(path: &std::path::Path, text: &str) {
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file =
                std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path).unwrap();
            file.write_all(text.as_bytes()).unwrap();
        }
        #[cfg(not(unix))]
        {
            std::fs::write(path, text).unwrap();
        }
    }

    #[test]
    fn credentials_come_from_the_named_environment_or_file() {
        let dir = std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let dir = dir.join(format!("offsite-cred-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let tree = crate::offsite::Tree(dir.clone());
        let file = dir.join("creds");
        write_credentials(&file, "  access-id \n\nsecret-key\n");
        let offsite = Offsite {
            access_key_env: "CHORUS_TEST_OFFSITE_ABSENT_A".into(),
            secret_key_env: "CHORUS_TEST_OFFSITE_ABSENT_B".into(),
            credentials_file: file.to_string_lossy().into_owned(),
            ..Offsite::default()
        };
        let creds = S3::credentials(&offsite).unwrap();
        assert_eq!(creds.access_key, "access-id");
        assert!(creds.session_token_text().is_none());
        // a file with only one line is refused, without echoing it
        write_credentials(&file, "only-an-access-key\n");
        let error = S3::credentials(&offsite).unwrap_err();
        assert!(error.to_string().contains("access key id and a secret key"), "{error}");
        // no credentials anywhere: a clear refusal
        let none = Offsite { credentials_file: String::new(), ..offsite };
        let error = S3::credentials(&none).unwrap_err();
        assert!(error.to_string().contains("configured environment"), "{error}");
        drop(tree);
    }

    #[test]
    fn host_and_path_follow_the_addressing_style() {
        let base = Offsite {
            endpoint: "https://s3.example:9443".into(),
            bucket: "bucket".into(),
            path_style: true,
            ..Offsite::default()
        };
        let s3 = S3::new(&base, Credentials::new("a", "b", None)).unwrap();
        assert_eq!(s3.authority(), "s3.example:9443");
        assert_eq!(s3.object_host(), "s3.example:9443");
        assert_eq!(s3.object_path("k/ey.age"), "/bucket/k/ey.age");
        assert_eq!(s3.connect_base(), "https://s3.example:9443");
        assert_eq!(s3.bucket_path(), "/bucket");
        let virtual_host = Offsite { path_style: false, ..base.clone() };
        let s3 = S3::new(&virtual_host, Credentials::new("a", "b", None)).unwrap();
        assert_eq!(s3.object_host(), "bucket.s3.example:9443");
        assert_eq!(s3.object_path("k/ey.age"), "/k/ey.age");
        assert_eq!(s3.connect_base(), "https://bucket.s3.example:9443");
        assert_eq!(s3.bucket_path(), "/");
        // the Host is case-insensitive and the signature covers the lowercased form: a bucket with
        // capitals is signed and sent lowercased
        let mixed = Offsite { bucket: "Bucket-Name".into(), ..virtual_host.clone() };
        let s3 = S3::new(&mixed, Credentials::new("a", "b", None)).unwrap();
        assert_eq!(s3.object_host(), "bucket-name.s3.example:9443");
        // an endpoint with a base path (a gateway served under /s3)
        let gateway = Offsite { endpoint: "https://gateway.example/s3/".into(), ..base };
        let s3 = S3::new(&gateway, Credentials::new("a", "b", None)).unwrap();
        assert_eq!(s3.object_path("k"), "/s3/bucket/k");
        assert_eq!(s3.bucket_path(), "/s3/bucket");
        // a non-http scheme is refused
        let ftp = Offsite { endpoint: "ftp://gateway.example".into(), ..gateway };
        assert!(matches!(S3::new(&ftp, Credentials::new("a", "b", None)), Err(S3Error::Config(_))));
    }

    #[cfg(unix)]
    #[test]
    fn a_group_or_world_readable_credentials_file_is_refused_by_mode_not_contents() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let dir = root.join(format!("offsite-mode-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let tree = crate::offsite::Tree(dir.clone());
        let file = dir.join("creds");
        write_credentials(&file, "access-id\nsecret-key\n");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let offsite = Offsite {
            access_key_env: "CHORUS_TEST_OFFSITE_ABSENT_A".into(),
            secret_key_env: "CHORUS_TEST_OFFSITE_ABSENT_B".into(),
            credentials_file: file.to_string_lossy().into_owned(),
            ..Offsite::default()
        };
        let error = S3::credentials(&offsite).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("readable by group or others"), "{text}");
        assert!(!text.contains("creds"), "the message omits the configured path: {text}");
        assert!(!text.contains("secret-key"), "never the contents: {text}");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(S3::credentials(&offsite).is_ok(), "0600 is accepted");
        drop(tree);
    }
}
