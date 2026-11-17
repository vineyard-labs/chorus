//! The offsite S3 client against the in-process stand-in (D-165): multipart upload and read-back,
//! abort, a retried part, and a wrong secret. Nothing here talks to a real bucket.

mod s3_standin;

use chorus_server::config::Offsite;
use chorus_server::offsite::s3::{S3, S3Error};
use chorus_server::offsite::sigv4::Credentials;
use s3_standin::{ACCESS_KEY, SECRET, StandIn};

fn config(base: &str) -> Offsite {
    Offsite {
        endpoint: base.to_string(),
        bucket: "chorus-test".into(),
        region: "us-east-1".into(),
        path_style: true,
        recipient: "age1testrecipient".into(),
        part_bytes: 64 * 1024,
        ..Offsite::default()
    }
}

fn client(offsite: &Offsite, secret: &str) -> S3 {
    S3::new(offsite, Credentials::new(ACCESS_KEY, secret, None)).unwrap()
}

fn payload(len: usize, byte: u8) -> Vec<u8> {
    (0..len).map(|i| byte.wrapping_add((i % 251) as u8)).collect()
}

#[tokio::test]
async fn a_multipart_upload_reads_back_byte_for_byte() {
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    let key = "chorus/server-1/20261117-0a0b0c0d.age";
    let parts = [payload(64 * 1024, 1), payload(64 * 1024, 2), payload(1234, 3)];
    let upload = s3.create_multipart(key, "application/octet-stream").await.unwrap();
    let mut etags = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        let etag = s3.upload_part(key, &upload, index as u32 + 1, part.clone()).await.unwrap();
        // S3 answers a quoted ETag; the client keeps it as it came.
        assert!(etag.starts_with('"') && etag.ends_with('"'), "{etag}");
        etags.push((index as u32 + 1, etag));
    }
    s3.complete_multipart(key, &upload, &etags).await.unwrap();
    let expected: Vec<u8> = parts.concat();
    assert_eq!(stand.object(key), Some(expected.clone()), "the object holds every part, in order");
    assert_eq!(stand.object_size(key), Some(expected.len() as u64));
    assert_eq!(s3.get_bytes(key).await.unwrap(), expected, "and reads back through the client");
    // Listing, and "newest" by name.
    let listed = s3.list("chorus/").await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].key, key);
    assert_eq!(s3.newest("chorus/").await.unwrap().unwrap().key, key);
    assert!(s3.newest("nothing/").await.unwrap().is_none());
}

#[tokio::test]
async fn a_plain_put_is_an_object_too() {
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    s3.put_object("chorus/manifest.json", b"{\"format\":1}".to_vec(), "application/json").await.unwrap();
    assert_eq!(stand.object("chorus/manifest.json"), Some(b"{\"format\":1}".to_vec()));
    assert_eq!(s3.get_bytes("chorus/manifest.json").await.unwrap(), b"{\"format\":1}");
}

#[tokio::test]
async fn an_aborted_upload_leaves_nothing() {
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    let key = "chorus/server-1/never.age";
    let upload = s3.create_multipart(key, "application/octet-stream").await.unwrap();
    s3.upload_part(key, &upload, 1, payload(1000, 9)).await.unwrap();
    assert_eq!(stand.open_uploads(), 1);
    s3.abort_multipart(key, &upload).await.unwrap();
    assert_eq!(stand.open_uploads(), 0, "the stand-in forgot the upload");
    assert!(!stand.has_object(key), "and nothing was written");
    assert!(s3.list("chorus/").await.unwrap().is_empty());
    assert_eq!(stand.object(key), None);
}

#[tokio::test]
async fn a_part_that_fails_once_is_retried() {
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    let key = "chorus/server-1/retry.age";
    let upload = s3.create_multipart(key, "application/octet-stream").await.unwrap();
    let first = payload(64 * 1024, 4);
    let second = payload(64 * 1024, 5);
    let e1 = s3.upload_part(key, &upload, 1, first.clone()).await.unwrap();
    stand.fail_part_once(2);
    let e2 = s3.upload_part(key, &upload, 2, second.clone()).await.unwrap();
    assert!(stand.refused() == 0, "a 500 is not a signature failure");
    s3.complete_multipart(key, &upload, &[(1, e1), (2, e2)]).await.unwrap();
    assert_eq!(stand.object(key), Some([first, second].concat()), "the retried part is in the object");
}

#[tokio::test]
async fn a_wrong_secret_is_refused_without_appearing_in_the_error() {
    let stand = StandIn::start().await;
    let wrong = "this-is-the-wrong-secret-4f2c";
    let s3 = client(&config(&stand.base), wrong);
    let error = s3.put_object("chorus/denied.json", b"x".to_vec(), "application/json").await.unwrap_err();
    match &error {
        S3Error::Status { status, detail } => {
            assert_eq!(*status, 403);
            assert!(detail.as_deref().unwrap_or_default().contains("SignatureDoesNotMatch"), "{detail:?}");
        }
        other => panic!("expected a 403, got {other:?}"),
    }
    let seen = format!("{error} {error:?}");
    assert!(!seen.contains(wrong), "the secret leaked into an error: {seen}");
    assert!(stand.refused() > 0, "the stand-in refused the signature");
    assert!(!stand.has_object("chorus/denied.json"));
}

#[tokio::test]
async fn a_tampered_request_header_is_refused() {
    // A signed request whose body is changed after signing: the payload hash no longer matches.
    let stand = StandIn::start().await;
    let url = format!("{}/chorus-test/chorus/tampered.json", stand.base);
    let signed = chorus_server::offsite::sigv4::sign(
        &chorus_server::offsite::sigv4::SignInput {
            method: "PUT",
            host: stand.base.trim_start_matches("http://"),
            path: "/chorus-test/chorus/tampered.json",
            query: &[],
            headers: &[],
            payload: chorus_server::offsite::sigv4::Payload::Bytes(b"original"),
            at_ms: chorus_server::now_ms(),
        },
        &Credentials::new(ACCESS_KEY, SECRET, None),
        "us-east-1",
        "s3",
    )
    .unwrap();
    let response = reqwest::Client::new()
        .put(&url)
        .header("authorization", &signed.authorization)
        .header("x-amz-date", &signed.headers.iter().find(|(n, _)| n == "x-amz-date").unwrap().1)
        .header("x-amz-content-sha256", &signed.headers.iter().find(|(n, _)| n == "x-amz-content-sha256").unwrap().1)
        .body(Vec::from("ALTERED"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 403, "the stand-in checks the payload hash");
    assert!(!stand.has_object("chorus/tampered.json"));
    // The same request with the body it signed is accepted.
    let response = reqwest::Client::new()
        .put(&url)
        .header("authorization", &signed.authorization)
        .header("x-amz-date", &signed.headers.iter().find(|(n, _)| n == "x-amz-date").unwrap().1)
        .header("x-amz-content-sha256", &signed.headers.iter().find(|(n, _)| n == "x-amz-content-sha256").unwrap().1)
        .body(Vec::from("original"))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    assert_eq!(stand.object("chorus/tampered.json"), Some(b"original".to_vec()));
}

#[test]
fn the_object_url_is_path_style_or_virtual_host() {
    let mut offsite = config("https://s3.example:9443");
    offsite.path_style = true;
    let s3 = client(&offsite, SECRET);
    assert_eq!(
        s3.object_url("chorus/a b.age"),
        ("https://s3.example:9443/chorus-test/chorus/a b.age".into(), "/chorus-test/chorus/a b.age".into())
    );
    offsite.path_style = false;
    let s3 = client(&offsite, SECRET);
    assert_eq!(
        s3.object_url("chorus/a.age"),
        ("https://chorus-test.s3.example:9443/chorus/a.age".into(), "/chorus/a.age".into())
    );
}
