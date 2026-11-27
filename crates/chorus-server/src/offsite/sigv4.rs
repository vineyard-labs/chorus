//! AWS Signature Version 4, for S3 (D-165): written by hand on `hmac` and `sha2`, no SDK.
//!
//! The canonical request, string to sign and signing key are the specification's, step for step:
//! the URI is absolute and encoded per segment and never double-encoded, the query is sorted by
//! encoded name then value, the host is signed trimmed and lowercased, headers are lowercased and
//! their values have runs of spaces collapsed, no signed header may carry a line break, and the
//! payload is either its SHA-256 or `UNSIGNED-PAYLOAD`.
//!
//! **What the tests check, and what they do not.** There is no published Signature Version 4 test
//! vector here: none could be checked byte for byte on this machine (no `botocore`, no other AWS
//! implementation, and the expected signatures could not be confirmed without a search provider).
//! The unit tests below pin the *steps* against the specification's wording — the encoding rules,
//! the canonical request's shape, which headers are signed, that every input changes the signature,
//! and the `UNSIGNED-PAYLOAD` marker — and the real conformance check is the stand-in in
//! `tests/s3_standin/`: it re-derives every request's signature with its own, separately written
//! canonicalisation (no call into this module except the HMAC primitives) and refuses anything that
//! does not match. The owner's first real upload is the first check against a real provider.

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

pub const ALGORITHM: &str = "AWS4-HMAC-SHA256";
/// What S3 accepts as a payload hash when the body cannot be hashed first (streamed uploads).
pub const UNSIGNED: &str = "UNSIGNED-PAYLOAD";

/// The long-lived credentials (or a session's). `Debug` redacts the secret: nothing that formats
/// this value can leak it, and no error below carries it.
#[derive(Clone)]
pub struct Credentials {
    pub access_key: String,
    secret_key: String,
    session_token: Option<String>,
}

impl Credentials {
    pub fn new(access_key: impl Into<String>, secret_key: impl Into<String>, session_token: Option<String>) -> Self {
        Credentials { access_key: access_key.into(), secret_key: secret_key.into(), session_token }
    }

    /// Visible to the signer only; never logged, never formatted into an error.
    fn secret(&self) -> &str {
        &self.secret_key
    }

    /// The session token (temporary credentials), for the signer.
    pub(crate) fn session_token_text(&self) -> Option<&str> {
        self.session_token.as_deref()
    }

    /// The values that must never leave in a routing field (the access key id too: it names the
    /// account), for [`crate::config::Offsite::routing_carries_secret`].
    pub(crate) fn values(&self) -> Vec<&str> {
        let mut values = vec![self.access_key.as_str(), self.secret_key.as_str()];
        values.extend(self.session_token.as_deref());
        values
    }

    /// Whether this value would expose the secret if it appeared in a string (used by tests that
    /// assert errors do not contain it).
    pub fn leaks(&self, text: &str) -> bool {
        (!self.secret_key.is_empty() && text.contains(&self.secret_key))
            || self.session_token.as_deref().is_some_and(|token| !token.is_empty() && text.contains(token))
    }
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("access_key", &"<redacted>")
            .field("secret_key", &"<redacted>")
            .field("session_token", &self.session_token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Payload<'a> {
    /// Hash these bytes (a small body the caller already has).
    Bytes(&'a [u8]),
    /// A hash the caller computed while streaming.
    Prehashed(&'a str),
    /// `UNSIGNED-PAYLOAD`: the body is streamed and never hashed for the signature.
    Unsigned,
}

/// One request to sign. `path` and `query` are **decoded** (the signer encodes them, and returns
/// the encoded forms the caller must put on the wire so both sides see the same bytes).
pub struct SignInput<'a> {
    pub method: &'a str,
    /// `host[:port]`, the default port omitted (the value of the `Host` header).
    pub host: &'a str,
    /// The decoded path, e.g. `/bucket/key with spaces`.
    pub path: &'a str,
    /// Decoded query pairs, in any order.
    pub query: &'a [(String, String)],
    /// Extra headers to sign, e.g. `content-type`. `host`, `x-amz-date` and
    /// `x-amz-content-sha256` are added here.
    pub headers: &'a [(String, String)],
    pub payload: Payload<'a>,
    /// Milliseconds since the epoch; the signing time is its UTC second.
    pub at_ms: i64,
}

/// The headers to add to the request, and the parts of the signature for a caller that wants to
/// see them (tests, logs that carry no secret — the signature itself is not a secret).
#[derive(Clone)]
pub struct Signed {
    pub authorization: String,
    /// The encoded path and query exactly as signed.
    pub path: String,
    pub query: String,
    /// `host`, `x-amz-date`, `x-amz-content-sha256`, the session token when there is one, and any
    /// caller header, in the order given.
    pub headers: Vec<(String, String)>,
    pub canonical_request: String,
    pub string_to_sign: String,
    pub signature: String,
}

impl std::fmt::Debug for Signed {
    // The canonical request and headers name the `x-amz-security-token`, so neither may be logged.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Signed")
            .field("authorization", &format!("{ALGORITHM} <redacted>"))
            .field("signed_header_count", &self.headers.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SigError {
    #[error("the request has no host to sign")]
    NoHost,
    #[error("the method is empty")]
    NoMethod,
    #[error("a header name is not ASCII")]
    BadHeaderName,
    #[error("a header value is invalid")]
    BadHeaderValue,
    #[error("a prehashed payload is not a lowercase hex SHA-256")]
    BadPayloadHash,
    #[error("the signing time is not representable")]
    BadTime,
}

/// Percent-encoding as AWS defines it: everything but `A-Z a-z 0-9 - . _ ~` is `%XX`, uppercase.
/// A `/` is kept between path segments; in a query value it is encoded.
pub fn uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(*b as char),
            b'/' if !encode_slash => out.push('/'),
            _ => {
                out.push('%');
                out.push_str(&format!("{b:02X}"));
            }
        }
    }
    out
}

/// The canonical URI: the path split on `/`, each segment encoded (including a literal `%`). A path
/// always begins with `/`, whether the caller passed one or not: SigV4's canonical URI is absolute.
pub fn canonical_uri(path: &str) -> String {
    let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    let mut out = String::with_capacity(path.len() + 8);
    for (index, segment) in path.split('/').enumerate() {
        if index > 0 {
            out.push('/');
        }
        out.push_str(&uri_encode(segment, true));
    }
    out
}

/// The canonical query: pairs sorted by encoded name, then encoded value; `&` joins them.
pub fn canonical_query(query: &[(String, String)]) -> String {
    let mut pairs: Vec<(String, String)> =
        query.iter().map(|(name, value)| (uri_encode(name, true), uri_encode(value, true))).collect();
    pairs.sort();
    pairs.into_iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join("&")
}

/// A header value as signed: trimmed, with runs of spaces collapsed to one.
fn header_value(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `YYYYMMDD'T'HHMMSS'Z'` and `YYYYMMDD` in UTC, from milliseconds since the epoch.
fn amz_dates(at_ms: i64) -> Result<(String, String), SigError> {
    let seconds = at_ms.div_euclid(1000);
    if seconds < 0 {
        return Err(SigError::BadTime);
    }
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    if !(0..=9999).contains(&year) {
        return Err(SigError::BadTime);
    }
    let (hour, minute, second) = (of_day / 3600, (of_day % 3600) / 60, of_day % 60);
    let date = format!("{year:04}{month:02}{day:02}");
    Ok((format!("{date}T{hour:02}{minute:02}{second:02}Z"), date))
}

/// Howard Hinnant's `civil_from_days`: days since 1970-01-01 to (year, month, day), proleptic.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether `text` is exactly a lowercase hex SHA-256 (64 characters), the only form a prehashed
/// payload may be signed in.
fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

/// `AWS4<secret>`, then the date, region, service and `aws4_request`, each step HMAC-SHA256.
pub fn signing_key(secret: &str, date: &str, region: &str, service: &str) -> Vec<u8> {
    let k_date = hmac(format!("AWS4{secret}").as_bytes(), date.as_bytes());
    let k_region = hmac(&k_date, region.as_bytes());
    let k_service = hmac(&k_region, service.as_bytes());
    hmac(&k_service, b"aws4_request")
}

/// Sign `input` for `region`/`service`. Nothing here returns or formats the secret. The host is
/// signed trimmed and lowercased (its case is not significant, and the wire `Host` header must be
/// the same value), and no signed header may carry a line break.
pub fn sign(input: &SignInput<'_>, creds: &Credentials, region: &str, service: &str) -> Result<Signed, SigError> {
    // Before any trimming: a line break at either edge would otherwise be normalised away and then
    // signed as a header value nobody sent.
    if [input.host, creds.access_key.as_str(), region, service].iter().any(|value| value.contains(['\r', '\n'])) {
        return Err(SigError::BadHeaderValue);
    }
    let host = input.host.trim();
    if host.is_empty() {
        return Err(SigError::NoHost);
    }
    if !host.is_ascii() || host.contains('\r') || host.contains('\n') {
        return Err(SigError::BadHeaderValue);
    }
    let host = host.to_ascii_lowercase();
    if input.method.is_empty() {
        return Err(SigError::NoMethod);
    }
    let (amz_date, date) = amz_dates(input.at_ms)?;
    let (content_hash, payload_hash) = match input.payload {
        Payload::Bytes(bytes) => {
            let hash = hex(&Sha256::digest(bytes));
            (hash.clone(), hash)
        }
        Payload::Prehashed(hash) => {
            // The caller's hash goes into a signed header verbatim: it must be exactly a lowercase
            // hex SHA-256, or a value (or a line break) would be signed and sent unchecked.
            if !is_sha256_hex(hash) {
                return Err(SigError::BadPayloadHash);
            }
            (hash.to_string(), hash.to_string())
        }
        Payload::Unsigned => (UNSIGNED.to_string(), UNSIGNED.to_string()),
    };

    // Every header that is signed, lowercased and trimmed, then sorted by name.
    let mut headers: Vec<(String, String)> = vec![
        ("host".to_string(), host),
        ("x-amz-content-sha256".to_string(), content_hash.clone()),
        ("x-amz-date".to_string(), amz_date.clone()),
    ];
    if let Some(token) = creds.session_token_text() {
        if !token.is_ascii() || token.contains('\r') || token.contains('\n') {
            return Err(SigError::BadHeaderValue);
        }
        headers.push(("x-amz-security-token".to_string(), token.to_string()));
    }
    for (name, value) in input.headers {
        let name = name.as_str();
        if name.trim().is_empty() || !name.is_ascii() || name.contains('\r') || name.contains('\n') {
            return Err(SigError::BadHeaderName);
        }
        if !value.is_ascii() || value.contains('\r') || value.contains('\n') {
            return Err(SigError::BadHeaderValue);
        }
        let lower = name.trim().to_ascii_lowercase();
        // A caller's duplicate is the last word, like an HTTP client's.
        match headers.iter_mut().find(|(existing, _)| *existing == lower) {
            Some(slot) => slot.1 = value.clone(),
            None => headers.push((lower, value.clone())),
        }
    }
    headers.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    headers.dedup_by(|a, b| a.0 == b.0);
    let signed_headers = headers.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(";");
    let mut canonical_headers = String::new();
    for (name, value) in &headers {
        canonical_headers.push_str(name);
        canonical_headers.push(':');
        canonical_headers.push_str(&header_value(value));
        canonical_headers.push('\n');
    }

    let path = canonical_uri(input.path);
    let query = canonical_query(input.query);
    let canonical_request =
        format!("{}\n{}\n{}\n{}\n{}\n{}", input.method, path, query, canonical_headers, signed_headers, payload_hash);
    let scope = format!("{date}/{region}/{service}/aws4_request");
    let string_to_sign =
        format!("{ALGORITHM}\n{amz_date}\n{scope}\n{}", hex(&Sha256::digest(canonical_request.as_bytes())));
    let key = signing_key(creds.secret(), &date, region, service);
    let signature = hex(&hmac(&key, string_to_sign.as_bytes()));
    let authorization = format!(
        "{ALGORITHM} Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        creds.access_key
    );

    let mut out = Vec::with_capacity(headers.len());
    for (name, value) in headers {
        // The `Host` header is set by the HTTP client from the URL; the rest are ours to add.
        if name != "host" {
            out.push((name, value));
        }
    }
    Ok(Signed { authorization, path, query, headers: out, canonical_request, string_to_sign, signature })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AKID: &str = "AKIDEXAMPLE";
    const SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";

    fn creds() -> Credentials {
        Credentials::new(AKID, SECRET, None)
    }

    fn simple<'a>(
        query: &'a [(String, String)],
        headers: &'a [(String, String)],
        path: &'a str,
        payload: Payload<'a>,
    ) -> SignInput<'a> {
        SignInput {
            method: "GET",
            host: "example.amazonaws.com",
            path,
            query,
            headers,
            payload,
            at_ms: 1_440_938_160_000, // 2015-08-30T12:36:00Z, the time the public examples use
        }
    }

    #[test]
    fn percent_encoding_follows_the_specification() {
        assert_eq!(uri_encode("a b", true), "a%20b");
        assert_eq!(uri_encode("a/b", true), "a%2Fb");
        assert_eq!(uri_encode("a/b", false), "a/b");
        assert_eq!(uri_encode("-._~", true), "-._~");
        assert_eq!(uri_encode("a+b=c", true), "a%2Bb%3Dc");
        assert_eq!(uri_encode("é", true), "%C3%A9");
        assert_eq!(uri_encode("%", true), "%25");
        // the path keeps its separators, each segment encoded
        assert_eq!(canonical_uri("/bucket/a key/b"), "/bucket/a%20key/b");
        assert_eq!(canonical_uri(""), "/");
        // a literal % in a key is encoded once, never twice
        assert_eq!(canonical_uri("/b/a%20b"), "/b/a%2520b");
    }

    #[test]
    fn the_query_is_sorted_by_encoded_name_then_value() {
        let query = vec![
            ("b".to_string(), "2".to_string()),
            ("a".to_string(), "z z".to_string()),
            ("a".to_string(), "1".to_string()),
        ];
        assert_eq!(canonical_query(&query), "a=1&a=z%20z&b=2");
        assert_eq!(canonical_query(&[]), "");
    }

    #[test]
    fn the_canonical_request_has_the_specified_shape() {
        let query = vec![("prefix".to_string(), "a b/".to_string())];
        let headers = vec![("Content-Type".to_string(), "  text/plain   ; charset=utf-8 ".to_string())];
        let signed =
            sign(&simple(&query, &headers, "/bucket/a key", Payload::Bytes(b"hello")), &creds(), "us-east-1", "s3")
                .unwrap();
        // The method, URI, query, canonical headers, signed header names and payload hash, in order.
        assert!(signed.canonical_request.starts_with("GET\n/bucket/a%20key\nprefix=a%20b%2F\n"));
        assert!(signed.canonical_request.contains("\ncontent-type:text/plain ; charset=utf-8\n"));
        assert!(signed.canonical_request.contains("\nhost:example.amazonaws.com\n"));
        assert!(
            signed.canonical_request.contains(&format!("\nx-amz-content-sha256:{}\n", hex(&Sha256::digest(b"hello"))))
        );
        assert!(signed.canonical_request.contains("\nx-amz-date:20150830T123600Z\n"));
        let signed_headers = "content-type;host;x-amz-content-sha256;x-amz-date";
        let payload = hex(&Sha256::digest(b"hello"));
        assert!(signed.canonical_request.ends_with(&format!("\n{signed_headers}\n{payload}")));
        assert_eq!(signed.path, "/bucket/a%20key");
        assert_eq!(signed.query, "prefix=a%20b%2F");
        assert_eq!(signed.string_to_sign.lines().next(), Some(ALGORITHM));
        assert_eq!(signed.string_to_sign.lines().nth(1), Some("20150830T123600Z"));
        assert_eq!(signed.string_to_sign.lines().nth(2), Some("20150830/us-east-1/s3/aws4_request"));
        assert_eq!(
            signed.authorization,
            format!(
                "{ALGORITHM} Credential={AKID}/20150830/us-east-1/s3/aws4_request, \
                 SignedHeaders={signed_headers}, Signature={}",
                signed.signature
            )
        );
        // The headers to add do not repeat `Host` (the HTTP client sets it).
        assert!(signed.headers.iter().all(|(name, _)| name != "host"));
        assert!(signed.headers.iter().any(|(name, value)| name == "x-amz-date" && value == "20150830T123600Z"));
    }

    #[test]
    fn every_input_changes_the_signature() {
        let base = sign(&simple(&[], &[], "/k", Payload::Bytes(b"")), &creds(), "us-east-1", "s3").unwrap();
        let variants = [
            sign(&simple(&[], &[], "/j", Payload::Bytes(b"")), &creds(), "us-east-1", "s3").unwrap(),
            sign(&simple(&[("a".into(), "1".into())], &[], "/k", Payload::Bytes(b"")), &creds(), "us-east-1", "s3")
                .unwrap(),
            sign(&simple(&[], &[("x".into(), "y".into())], "/k", Payload::Bytes(b"")), &creds(), "us-east-1", "s3")
                .unwrap(),
            sign(&simple(&[], &[], "/k", Payload::Bytes(b"")), &creds(), "eu-west-1", "s3").unwrap(),
            sign(&simple(&[], &[], "/k", Payload::Bytes(b"")), &creds(), "us-east-1", "sts").unwrap(),
            sign(&simple(&[], &[], "/k", Payload::Bytes(b"x")), &creds(), "us-east-1", "s3").unwrap(),
            sign(
                &SignInput { at_ms: 1_440_938_161_000, ..simple(&[], &[], "/k", Payload::Bytes(b"")) },
                &creds(),
                "us-east-1",
                "s3",
            )
            .unwrap(),
            sign(
                &SignInput { method: "PUT", ..simple(&[], &[], "/k", Payload::Bytes(b"")) },
                &creds(),
                "us-east-1",
                "s3",
            )
            .unwrap(),
            sign(
                &simple(&[], &[], "/k", Payload::Bytes(b"")),
                &Credentials::new(AKID, "another", None),
                "us-east-1",
                "s3",
            )
            .unwrap(),
        ];
        for (i, variant) in variants.iter().enumerate() {
            assert_ne!(base.signature, variant.signature, "variant {i} signed the same");
        }
        // …and the same inputs sign the same twice.
        let again = sign(&simple(&[], &[], "/k", Payload::Bytes(b"")), &creds(), "us-east-1", "s3").unwrap();
        assert_eq!(base.signature, again.signature);
    }

    #[test]
    fn unsigned_and_prehashed_payloads() {
        let unsigned = sign(&simple(&[], &[], "/k", Payload::Unsigned), &creds(), "us-east-1", "s3").unwrap();
        assert!(unsigned.canonical_request.ends_with(&format!("\n{UNSIGNED}")));
        assert!(unsigned.headers.iter().any(|(name, value)| name == "x-amz-content-sha256" && value == UNSIGNED));

        let hash = hex(&Sha256::digest(b"streamed elsewhere"));
        let prehashed = sign(&simple(&[], &[], "/k", Payload::Prehashed(&hash)), &creds(), "us-east-1", "s3").unwrap();
        assert!(prehashed.canonical_request.ends_with(&format!("\n{hash}")));
        assert!(prehashed.headers.iter().any(|(name, value)| name == "x-amz-content-sha256" && value == &hash));
    }

    #[test]
    fn a_session_token_is_signed() {
        let plain = sign(&simple(&[], &[], "/k", Payload::Bytes(b"")), &creds(), "us-east-1", "s3").unwrap();
        let token = Credentials::new(AKID, SECRET, Some("session".into()));
        let with = sign(&simple(&[], &[], "/k", Payload::Bytes(b"")), &token, "us-east-1", "s3").unwrap();
        assert!(with.authorization.contains("x-amz-security-token"));
        assert!(with.headers.iter().any(|(name, value)| name == "x-amz-security-token" && value == "session"));
        assert_ne!(plain.signature, with.signature);
    }

    #[test]
    fn the_canonical_uri_starts_with_a_slash() {
        assert_eq!(canonical_uri("bucket/k"), "/bucket/k");
        assert_eq!(canonical_uri("/bucket/k"), "/bucket/k");
        assert_eq!(canonical_uri(""), "/");
        assert_eq!(canonical_uri("a b"), "/a%20b");
    }

    #[test]
    fn the_host_is_signed_lowercased_and_trimmed() {
        let signed = sign(
            &SignInput { host: "  S3.Example.COM:9443 ", ..simple(&[], &[], "/k", Payload::Bytes(b"")) },
            &creds(),
            "us-east-1",
            "s3",
        )
        .unwrap();
        assert!(signed.canonical_request.contains("\nhost:s3.example.com:9443\n"), "{}", signed.canonical_request);
        assert!(signed.authorization.contains("host;"), "{}", signed.authorization);
        // the same host in another case signs the same request
        let lower = sign(
            &SignInput { host: "s3.example.com:9443", ..simple(&[], &[], "/k", Payload::Bytes(b"")) },
            &creds(),
            "us-east-1",
            "s3",
        )
        .unwrap();
        assert_eq!(signed.signature, lower.signature);
    }

    #[test]
    fn a_line_break_in_any_signed_header_is_refused() {
        for host in ["exa\r\nmple.com", "exa\nmple.com", "exa\rmple.com"] {
            let input = SignInput { host, ..simple(&[], &[], "/k", Payload::Bytes(b"")) };
            assert_eq!(sign(&input, &creds(), "us-east-1", "s3").unwrap_err(), SigError::BadHeaderValue, "{host:?}");
        }
        for value in ["a\rb", "a\nb", "a\r\nb"] {
            let headers = [("x-test".to_string(), value.to_string())];
            let input = simple(&[], &headers, "/k", Payload::Bytes(b""));
            assert_eq!(sign(&input, &creds(), "us-east-1", "s3").unwrap_err(), SigError::BadHeaderValue, "{value:?}");
        }
        for name in ["x\rtest", "x\ntest", "x-test\r\n", "x-test\n", " "] {
            let headers = [(name.to_string(), "v".to_string())];
            let input = simple(&[], &headers, "/k", Payload::Bytes(b""));
            assert_eq!(sign(&input, &creds(), "us-east-1", "s3").unwrap_err(), SigError::BadHeaderName, "{name:?}");
        }
    }

    #[test]
    fn a_prehashed_payload_must_be_a_lowercase_hex_sha256() {
        for bad in ["nope", "", &"A".repeat(64), &"a".repeat(63), &"a".repeat(65), &format!("{}\n", "a".repeat(64))] {
            let error =
                sign(&simple(&[], &[], "/k", Payload::Prehashed(bad)), &creds(), "us-east-1", "s3").unwrap_err();
            assert_eq!(error, SigError::BadPayloadHash, "{bad:?}");
        }
        let good = "a".repeat(64);
        assert!(sign(&simple(&[], &[], "/k", Payload::Prehashed(&good)), &creds(), "us-east-1", "s3").is_ok());
    }

    #[test]
    fn a_host_line_break_is_refused_before_trimming() {
        for host in ["\nexample.com", "example.com\r", " example.com\n", "\r\nexample.com"] {
            let input = SignInput { host, ..simple(&[], &[], "/k", Payload::Bytes(b"")) };
            assert_eq!(sign(&input, &creds(), "us-east-1", "s3").unwrap_err(), SigError::BadHeaderValue, "{host:?}");
        }
        // surrounding spaces without a line break are still trimmed and signed
        let signed = sign(
            &SignInput { host: " example.com ", ..simple(&[], &[], "/k", Payload::Bytes(b"")) },
            &creds(),
            "us-east-1",
            "s3",
        )
        .unwrap();
        assert!(signed.canonical_request.contains("\nhost:example.com\n"));
    }

    #[test]
    fn debug_output_omits_request_routing_values_and_access_key() {
        let marker = "synthetic-signed-routing-marker";
        let query = [("uploadId".into(), marker.into())];
        let path = format!("/{marker}.age");
        let creds = Credentials::new(marker, "test-secret", None);
        let signed = sign(&simple(&query, &[], &path, Payload::Bytes(b"")), &creds, "us-east-1", "s3").unwrap();
        assert!(!format!("{creds:?}").contains(marker));
        assert!(!format!("{signed:?}").contains(marker));
    }

    #[test]
    fn authorization_inputs_cannot_contain_line_breaks() {
        let input = simple(&[], &[], "/k", Payload::Bytes(b""));
        for newline in ["\r", "\n"] {
            let account = Credentials::new(format!("access{newline}key"), "test-secret", None);
            assert_eq!(sign(&input, &account, "us-east-1", "s3").unwrap_err(), SigError::BadHeaderValue);
            assert_eq!(
                sign(&input, &creds(), &format!("us{newline}east-1"), "s3").unwrap_err(),
                SigError::BadHeaderValue
            );
            assert_eq!(
                sign(&input, &creds(), "us-east-1", &format!("s{newline}3")).unwrap_err(),
                SigError::BadHeaderValue
            );
        }
    }

    #[test]
    fn a_bad_input_is_refused_without_a_secret_in_the_message() {
        let creds = creds();
        let inputs = [
            SignInput { host: " ", ..simple(&[], &[], "/k", Payload::Bytes(b"")) },
            SignInput { method: "", ..simple(&[], &[], "/k", Payload::Bytes(b"")) },
            SignInput { host: "hé", ..simple(&[], &[], "/k", Payload::Bytes(b"")) },
        ];
        let errors = [
            sign(&inputs[0], &creds, "us-east-1", "s3").unwrap_err(),
            sign(&inputs[1], &creds, "us-east-1", "s3").unwrap_err(),
            sign(&inputs[2], &creds, "us-east-1", "s3").unwrap_err(),
            sign(&SignInput { at_ms: -1, ..simple(&[], &[], "/k", Payload::Bytes(b"")) }, &creds, "us-east-1", "s3")
                .unwrap_err(),
        ];
        for error in errors {
            assert!(!creds.leaks(&error.to_string()), "an error leaked the secret: {error}");
            assert!(!creds.leaks(&format!("{error:?}")));
        }
        assert!(!creds.leaks(&format!("{creds:?}")));
        assert!(!creds.leaks(&format!("{:?}", creds.session_token)));
    }

    #[test]
    fn the_signing_key_is_the_documented_chain() {
        // The chain itself, step by step, with the public example key and date: each step is an
        // HMAC-SHA256 of the previous value, not a published signature.
        let key = signing_key(SECRET, "20150830", "us-east-1", "iam");
        let k_date = hmac(format!("AWS4{SECRET}").as_bytes(), b"20150830");
        let k_region = hmac(&k_date, b"us-east-1");
        let k_service = hmac(&k_region, b"iam");
        assert_eq!(key, hmac(&k_service, b"aws4_request"));
        assert_eq!(key.len(), 32);
    }

    #[test]
    fn dates_are_utc_and_reject_unrepresentable_times() {
        assert_eq!(amz_dates(0).unwrap(), ("19700101T000000Z".into(), "19700101".into()));
        assert_eq!(amz_dates(1_440_938_160_000).unwrap(), ("20150830T123600Z".into(), "20150830".into()));
        assert_eq!(amz_dates(1_440_938_160_999).unwrap().0, "20150830T123600Z");
        assert!(amz_dates(-1000).is_err());
    }

    #[test]
    fn a_session_token_leaks_through_neither_an_error_nor_debug() {
        let token = "session-token-4f2c";
        let creds = Credentials::new(AKID, SECRET, Some(token.into()));
        assert!(creds.leaks(token), "leaks() must see the session token");
        assert!(creds.leaks(SECRET));
        let signed = sign(&simple(&[], &[], "/k", Payload::Bytes(b"")), &creds, "us-east-1", "s3").unwrap();
        assert!(signed.headers.iter().any(|(name, value)| name == "x-amz-security-token" && value == token));
        let debug = format!("{signed:?}");
        assert!(!debug.contains(token), "the token leaked through Signed's Debug: {debug}");
        assert!(!debug.contains(SECRET), "the secret leaked through Signed's Debug: {debug}");
        assert!(!creds.leaks(&debug));
        // a header value or a token with a line break is refused, never signed
        let bad = Credentials::new(AKID, SECRET, Some("a\r\nb".into()));
        assert_eq!(
            sign(&simple(&[], &[], "/k", Payload::Bytes(b"")), &bad, "us-east-1", "s3").unwrap_err(),
            SigError::BadHeaderValue
        );
        let headers = [("x-test".to_string(), "a\nb".to_string())];
        assert_eq!(
            sign(&simple(&[], &headers, "/k", Payload::Bytes(b"")), &creds, "us-east-1", "s3").unwrap_err(),
            SigError::BadHeaderValue
        );
    }
}
