//! Offsite backups against the in-process S3 stand-in (D-165, D-425): the client (multipart upload
//! and read-back, abort, retries, signing, listings, timeouts), the nightly upload and its memory
//! bound, the receipt, and the owner's check and restore. Nothing here talks to a real bucket.

mod s3_standin;

use chorus_server::config::Offsite;
use chorus_server::offsite::s3::{S3, S3Error};
use chorus_server::offsite::sigv4::Credentials;
use s3_standin::{ACCESS_KEY, Listing, SECRET, StandIn};

/// The tests that move tens of MB hold this, so one test's peak is not another's.
static HEAVY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Sample one process's working set while the work runs, from one PowerShell process: wait for
/// `start`, sample until `done`, then write `stopped` so the child can proceed knowing no later
/// allocation will be counted. `max_seconds` bounds the whole sampler, so a panicking test cannot
/// leave it running. The workspace forbids `unsafe`, so the test cannot install a counting global
/// allocator; the sampled working set is the process's real high-water mark, and
/// `Uploaded::max_buffered` remains the client's own bound.
fn watch_memory_for(
    pid: u32,
    start: &std::path::Path,
    done: &std::path::Path,
    stopped: &std::path::Path,
    max_seconds: u32,
) -> Option<std::process::Child> {
    let script = format!(
        "$p=Get-Process -Id {pid}; $max=0; $i=0; $n={limit}; \
         while (-not (Test-Path '{}') -and -not (Test-Path '{}') -and $i -lt $n) {{ \
         Start-Sleep -Milliseconds 25; $i++ }}; \
         $i=0; while (-not (Test-Path '{}') -and $i -lt $n) {{ $p.Refresh(); \
         if ($p.WorkingSet64 -gt $max) {{ $max=$p.WorkingSet64 }}; \
         Start-Sleep -Milliseconds 25; $i++ }}; \
         Set-Content -Path '{}' -Value 'stopped'; \
         if ($max -gt 0) {{ $max }}",
        start.display(),
        done.display(),
        done.display(),
        stopped.display(),
        limit = max_seconds * 40
    );
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .ok()
}

/// Stop the sampler the work started and return its maximum over the sampled window.
fn stop_watching(done: &std::path::Path, child: Option<std::process::Child>) -> Option<u64> {
    let _ = std::fs::write(done, b"done");
    watched_peak(child)
}

/// Tell the parent's sampler the measured upload is about to start (fixture setup is not charged to
/// the upload). No-op when the child is run by hand.
fn measured_upload_started() {
    if let Some(path) = std::env::var_os("CHORUS_MEASURED_START") {
        let _ = std::fs::write(path, b"upload starting");
    }
}

/// Tell the sampler the measured upload is over, and wait for it to confirm it stopped, so its
/// post-upload checks (which hash or decrypt the object) are never counted against the upload's
/// bound. No-op when the child is run by hand.
fn measured_upload_finished() {
    let Some(done) = std::env::var_os("CHORUS_MEASURED_DONE") else {
        return;
    };
    let _ = std::fs::write(done, b"upload finished");
    if let Some(stopped) = std::env::var_os("CHORUS_MEASURED_STOPPED") {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !std::path::Path::new(&stopped).exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

/// The SHA-256 of an object in the stand-in, read in 64 KiB chunks: the measured children must not
/// load a whole ciphertext into memory for their post-upload checks.
fn object_sha256(stand: &StandIn, key: &str) -> String {
    use sha2::Digest;
    let mut file = stand.object_file(key).expect("the object in the stand-in");
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut file, &mut buffer).unwrap();
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Run one measured test in a process of its own and sample *that* process's working set. The
/// shared test binary's allocator pages from earlier tests (the 144 MB round-trip test sorts before
/// the 200 MB upload) must not count against an upload's bound: measuring them made the assertion
/// depend on test order (a full-suite run read 56.6 MiB against a 48 MiB bound). The child runs only
/// the named `#[ignore]` test, which does the work and its non-memory assertions.
fn measured_in_a_fresh_process(test: &str, bound: u64, what: &str) {
    let exe = std::env::current_exe().expect("the test binary's path");
    let dir = test_dir("measured");
    let start = dir.0.join("memory-start");
    let done = dir.0.join("memory-done");
    let stopped = dir.0.join("memory-stopped");
    let mut child = std::process::Command::new(&exe)
        .args(["--exact", test, "--ignored", "--nocapture", "--test-threads=1"])
        .env("CHORUS_MEASURED_START", &start)
        .env("CHORUS_MEASURED_DONE", &done)
        .env("CHORUS_MEASURED_STOPPED", &stopped)
        .spawn()
        .unwrap_or_else(|error| panic!("can't start the measured child {test}: {error}"));
    let watcher = watch_memory_for(child.id(), &start, &done, &stopped, 300);
    let status = child.wait().expect("the measured child");
    // End the sampler before reporting: writing `done` also breaks the start loop, so a child that
    // panicked before the upload started cannot make the sampler wait out its whole budget and
    // hide the child's own failure.
    let peak = stop_watching(&done, watcher);
    assert!(status.success(), "the measured child {test} failed ({status}); run it with --ignored --exact {test}");
    let sampled = measured_peak(peak, what);
    eprintln!("offsite {what}: sampled working-set peak {sampled:?} bytes (bound {bound})");
    if let Some(sampled) = sampled {
        assert!(sampled <= bound, "{what}: the process worked at {sampled} bytes (bound {bound})");
    }
}

fn watched_peak(child: Option<std::process::Child>) -> Option<u64> {
    let output = child?.wait_with_output().ok()?;
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

fn config(base: &str) -> Offsite {
    Offsite {
        endpoint: base.to_string(),
        bucket: "chorus-test".into(),
        region: "us-east-1".into(),
        path_style: true,
        recipient: "age1testrecipient".into(),
        part_bytes: 8 * 1024 * 1024,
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
    let listed = s3.list("chorus/").await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].key, key);
    assert_eq!(listed[0].size, expected.len() as u64);
    assert!(s3.list("nothing/").await.unwrap().is_empty());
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
fn the_object_path_is_path_style_or_virtual_host() {
    let mut offsite = config("https://s3.example:9443");
    offsite.path_style = true;
    let s3 = client(&offsite, SECRET);
    assert_eq!(s3.object_path("chorus/a b.age"), "/chorus-test/chorus/a b.age");
    offsite.path_style = false;
    let s3 = client(&offsite, SECRET);
    assert_eq!(s3.object_path("chorus/a.age"), "/chorus/a.age");
}

// ─── the nightly upload and its memory bound ─────────────────────────────────

use std::path::Path as TestPath;

use chorus_server::config::Config;
use chorus_server::offsite::{self, Receipt, crypto, set};
use chorus_server::{backup, db, health, ingest, metrics};
use rusqlite::params;

fn seeded(dir: &TestPath) -> Config {
    let mut cfg = Config::default();
    cfg.server.data_dir = dir.join("data");
    cfg.backup.dir = Some(dir.join("backups"));
    std::fs::create_dir_all(&cfg.server.data_dir).unwrap();
    let mut conn = db::open(&cfg.db_path()).unwrap();
    db::migrate(&mut conn).unwrap();
    // The database through the real acceptance path (ingest), not rows written by hand.
    let at = chorus_server::now_ms();
    let account = chorus_core::id::new_id(at as u64, [9; 10]);
    let scope = format!("account:{account}");
    let device = chorus_core::id::new_id(at as u64, [8; 10]);
    conn.execute(
        "INSERT INTO account(id,kind,handle,is_admin,created_at) VALUES (?1,'system','alice',1,0)",
        params![account],
    )
    .unwrap();
    ingest::grant(&conn, &account, &scope).unwrap();
    for i in 0..3u8 {
        let member = chorus_core::id::new_id(at as u64, [i; 10]);
        let (ack, op) = ingest::op_as(
            &conn,
            &account,
            &device,
            "member.create",
            &scope,
            Some(&member),
            serde_json::json!({"name": format!("member {i}")}),
            at + i64::from(i),
            None,
        )
        .unwrap();
        assert!(op.is_some(), "member.create was refused: {:?}", ack.error);
    }
    drop(conn);
    cfg
}

/// Write a credentials file the way the owner must: 0600 where the platform has modes, because the
/// client refuses a file a group or others can read (on Windows there are no mode bits and OPS says
/// to restrict the ACL instead). Created with the mode, not chmod'ed afterwards, so there is no
/// window in which it is readable.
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

/// A configured `[offsite]` whose credentials really reach the stand-in: a file, not the
/// process's environment, so two tests never fight over a variable.
fn storage_config(base: &str, recipient: &str, dir: &TestPath) -> Offsite {
    let file = dir.join("s3-credentials");
    write_credentials(&file, &format!("{ACCESS_KEY}\n{SECRET}\n"));
    Offsite {
        endpoint: base.to_string(),
        bucket: "chorus-test".into(),
        region: "us-east-1".into(),
        path_style: true,
        recipient: recipient.to_string(),
        part_bytes: 8 * 1024 * 1024,
        credentials_file: file.to_string_lossy().into_owned(),
        access_key_env: "CHORUS_TEST_OFFSITE_UNSET_ACCESS".into(),
        secret_key_env: "CHORUS_TEST_OFFSITE_UNSET_SECRET".into(),
        ..Offsite::default()
    }
}

#[tokio::test]
async fn a_200_listing_body_that_is_not_a_listing_is_refused() {
    // M2: `parse_list` reads any body without `<Contents>` as an empty listing, so a 200 `<Error>`
    // or a proxy's HTML page must be an error, not "no objects" (which a probe would read as a
    // missing copy and an `offsite list` as an empty bucket).
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    stand.listing(Listing::ErrorBody("<Error><Code>AccessDenied</Code><Message>no</Message></Error>"));
    let error = s3.list("chorus/").await.unwrap_err();
    assert!(matches!(error, S3Error::Refused(_)), "{error:?}");
    assert!(error.to_string().contains("AccessDenied"), "{error}");
    stand.listing(Listing::RawBody("<html>not a listing</html>"));
    let error = s3.list("chorus/").await.unwrap_err();
    assert!(matches!(error, S3Error::Xml(_)), "{error:?}");
    // A truncated body that never closes the element is not an empty listing either.
    stand.listing(Listing::RawBody("<ListBucketResult><Contents>"));
    let error = s3.list("chorus/").await.unwrap_err();
    assert!(matches!(error, S3Error::Xml(_)), "{error:?}");
}

#[cfg(unix)]
#[test]
fn the_credential_fixture_is_0600_so_the_client_reads_it() {
    use std::os::unix::fs::PermissionsExt;
    let dir = test_dir("cred-mode");
    let offsite = storage_config("http://127.0.0.1:1", "age1testrecipient", &dir.0);
    let path = std::path::Path::new(&offsite.credentials_file);
    let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "a credentials fixture must be 0600; it is {mode:03o}");
    assert!(S3::credentials(&offsite).is_ok(), "the client refuses a fixture that is not 0600");
}

fn test_dir(name: &str) -> offsite::Tree {
    let root = std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = root.join(format!("offsite-{name}-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    offsite::Tree(dir)
}

/// The measured 200 MB upload, run in its own process by
/// [`the_upload_holds_one_part_and_not_the_backup`]: other tests in this binary leave allocator
/// pages behind, and those must not count against the upload's bound.
#[tokio::test]
#[ignore = "run by the_upload_holds_one_part_and_not_the_backup in a fresh process"]
async fn measured_200mb_upload_child() {
    // A 200 MB set: one blob, written and hashed in 1 MiB chunks (never in one buffer).
    let stand = StandIn::start().await;
    let (secret, public) = crypto::keygen();
    let dir = test_dir("large");
    let mut cfg = seeded(&dir.0);
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let size = 200u64 * 1024 * 1024;
    let hash = {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        let staging = dir.0.join("staging.bin");
        let mut file = std::fs::File::create(&staging).unwrap();
        let chunk = vec![0u8; 1024 * 1024];
        for _ in 0..200 {
            std::io::Write::write_all(&mut file, &chunk).unwrap();
            hasher.update(&chunk);
        }
        drop(file);
        let hash: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        // the sharded path `blobs::sharded` uses (`pub(crate)`, so spelled out here)
        let target = cfg.blob_dir().join(&hash[..2]).join(&hash[2..4]).join(&hash);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::rename(&staging, &target).unwrap();
        let conn = db::open(&cfg.db_path()).unwrap();
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,is_complete) VALUES (?1,?2,'application/octet-stream',0,'a',1)",
            params![hash, size as i64],
        )
        .unwrap();
        hash
    };
    let snapshot = backup::create(&cfg, None).unwrap();
    assert!(std::fs::metadata(snapshot.join("chorus.db")).unwrap().len() < 1024 * 1024);
    assert!(hash.len() == 64);

    let part = cfg.offsite.part_size();
    measured_upload_started();
    let uploaded = offsite::upload(&cfg, &snapshot).await.unwrap();
    measured_upload_finished();
    assert!(uploaded.max_buffered <= part, "buffered {} bytes for a {part}-byte part", uploaded.max_buffered);
    assert_eq!(uploaded.parts, (uploaded.receipt.bytes as usize).div_ceil(part));
    assert!(uploaded.receipt.bytes >= size, "the ciphertext carries the 200 MB blob");
    assert_eq!(stand.object_size(&uploaded.receipt.object), Some(uploaded.receipt.bytes));
    assert_eq!(uploaded.receipt.sha256, object_sha256(&stand, &uploaded.receipt.object));
    // The object is a coherent age stream of exactly the tar that was written: it decrypts (age
    // authenticates every chunk) to the same bytes as a fresh tar of the same set.
    let identity = crypto::identity(&secret).unwrap();
    let mut reader =
        crypto::decrypt_reader(&identity, Box::new(stand.object_file(&uploaded.receipt.object).unwrap())).unwrap();
    let mut plain_hasher = sha2::Sha256::new();
    let mut plain_len = 0u64;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        use sha2::Digest;
        let n = std::io::Read::read(&mut reader, &mut chunk).unwrap();
        if n == 0 {
            break;
        }
        plain_hasher.update(&chunk[..n]);
        plain_len += n as u64;
    }
    assert_eq!(plain_len, uploaded.tar_bytes, "the object decrypts to the tar's length");
    let plain = plain_hasher.finalize().to_vec();
    let set = set::Set::open(&snapshot).unwrap();
    let mut expected = sha2::Sha256::new();
    let written = set::write_tar(&set, &mut HashingWriter(&mut expected)).unwrap();
    use sha2::Digest;
    assert_eq!(written, plain_len);
    assert_eq!(expected.finalize().to_vec(), plain, "and to the tar itself");
}

/// The 200 MB upload is measured in a process of its own: one part on each side (the client and the
/// in-process stand-in's buffered request body) plus 32 MiB for that process's own harness.
#[test]
fn the_upload_holds_one_part_and_not_the_backup() {
    let part = chorus_server::config::Offsite::default().part_size();
    measured_in_a_fresh_process("measured_200mb_upload_child", 2 * part as u64 + 32 * 1024 * 1024, "the 200 MB upload");
}

/// A working-set sample, or `None` where there is no measurement. On Windows a sampler that did not
/// produce a number fails the test: silently treating it as 0 would make the memory assertion
/// vacuous, which is exactly how the old test passed.
fn measured_peak(peak: Option<u64>, what: &str) -> Option<u64> {
    match peak {
        Some(peak) => Some(peak),
        None => {
            #[cfg(windows)]
            panic!("the working-set measurement failed for {what}");
            #[cfg(not(windows))]
            {
                eprintln!("no working-set measurement on this platform: the memory assertion for {what} is skipped");
                None
            }
        }
    }
}

/// The measured 100,000-blob upload, run in its own process by
/// [`a_hundred_thousand_blobs_upload_one_entry_at_a_time`].
#[tokio::test]
#[ignore = "run by a_hundred_thousand_blobs_upload_one_entry_at_a_time in a fresh process"]
async fn measured_hundred_thousand_blobs_child() {
    // The same 100,000-blob set `set::entries` documents, but through a full upload: the tar is
    // walked one entry at a time, so the extra memory is the manifest (about 120 bytes per blob),
    // never a second list of paths. Each blob is its own 8-byte counter (the packer checks every
    // digest), so the set is about 100 MB of tar and the run is short; what is asserted is memory,
    // parts and the byte-for-byte object.
    let stand = StandIn::start().await;
    let (secret, public) = crypto::keygen();
    let dir = test_dir("blobs-100k");
    let mut cfg = seeded(&dir.0);
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let pool = cfg.backup_dir().join("blobs");
    let snapshot = cfg.backup_dir().join("chorus-20261118-000000-0badf00d");
    std::fs::create_dir_all(&snapshot).unwrap();
    // The snapshot's own database lists all 100,000 blobs: `Set::open` checks the manifest against it
    // (L1), so a synthetic set has to be an honest one.
    let mut database = rusqlite::Connection::open(snapshot.join("chorus.db")).unwrap();
    // and the purge counter every real snapshot carries (the upload re-checks it, Astra R2-2)
    database
        .execute_batch(
            "CREATE TABLE blob (hash TEXT UNIQUE, size INTEGER, is_complete INTEGER);
             CREATE TABLE server_meta (key TEXT PRIMARY KEY, value TEXT)",
        )
        .unwrap();
    {
        let transaction = database.transaction().unwrap();
        {
            let mut insert = transaction.prepare("INSERT INTO blob VALUES (?1, 8, 1)").unwrap();
            for i in 0..100_000u64 {
                let content = i.to_le_bytes();
                let hash = chorus_server::offsite::s3::sha256_hex(&content);
                insert.execute([&hash]).unwrap();
                let shard = pool.join(&hash[..2]).join(&hash[2..4]);
                std::fs::create_dir_all(&shard).unwrap();
                std::fs::write(shard.join(&hash), content).unwrap();
            }
        }
        transaction.commit().unwrap();
    }
    drop(database);
    let database_sha256 = chorus_server::offsite::s3::sha256_hex(&std::fs::read(snapshot.join("chorus.db")).unwrap());
    let mut manifest =
        format!("{{\"format\":1,\"created_at_ms\":0,\"database_sha256\":\"{database_sha256}\",\"blobs\":[");
    for i in 0..100_000u64 {
        if i > 0 {
            manifest.push(',');
        }
        let hash = chorus_server::offsite::s3::sha256_hex(&i.to_le_bytes());
        manifest.push_str(&format!("{{\"hash\":\"{hash}\",\"size\":8}}"));
    }
    manifest.push_str("]}");
    std::fs::write(snapshot.join("manifest.json"), &manifest).unwrap();
    drop(manifest); // the test's own copy must not count against the upload's peak

    let part = cfg.offsite.part_size();
    measured_upload_started();
    let uploaded = offsite::upload(&cfg, &snapshot).await.unwrap();
    measured_upload_finished();
    assert!(uploaded.max_buffered <= part, "buffered {} bytes for a {part}-byte part", uploaded.max_buffered);
    assert_eq!(uploaded.parts, (uploaded.receipt.bytes as usize).div_ceil(part));
    assert_eq!(stand.object_size(&uploaded.receipt.object), Some(uploaded.receipt.bytes));
    assert_eq!(uploaded.receipt.sha256, object_sha256(&stand, &uploaded.receipt.object));
    // Everything that was listed went into the stream: the ciphertext decrypts to the tar's length.
    let identity = crypto::identity(&secret).unwrap();
    let mut reader =
        crypto::decrypt_reader(&identity, Box::new(stand.object_file(&uploaded.receipt.object).unwrap())).unwrap();
    let mut plain_len = 0u64;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut reader, &mut buffer).unwrap();
        if n == 0 {
            break;
        }
        plain_len += n as u64;
    }
    assert_eq!(plain_len, uploaded.tar_bytes, "the object decrypts to the tar's length");
    assert!(
        plain_len > 100_000 * 512,
        "a tar entry for each of the 100,000 blobs is in the stream ({plain_len} bytes)"
    );
}

/// One part on each side, the manifest (12 MB at 100k blobs), the 10 MB manifest text the set reads
/// whole, and 32 MiB for the measured process's own harness.
#[test]
fn a_hundred_thousand_blobs_upload_one_entry_at_a_time() {
    let part = chorus_server::config::Offsite::default().part_size();
    measured_in_a_fresh_process(
        "measured_hundred_thousand_blobs_child",
        2 * part as u64 + 12 * 1024 * 1024 + 10 * 1024 * 1024 + 32 * 1024 * 1024,
        "the 100k-blob upload",
    );
}

#[tokio::test]
async fn an_upload_that_loses_a_blob_mid_stream_aborts_the_multipart() {
    // A finished local set whose second blob is gone when the tar reaches it. The first blob fills
    // more than one part, so the upload has already started: the failure must abort the multipart
    // and complete nothing, not leave parts or a half-written object behind.
    let stand = StandIn::start().await;
    let dir = test_dir("interrupted");
    let mut cfg = seeded(&dir.0);
    let (_, public) = crypto::keygen();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let pool = cfg.backup_dir().join("blobs");
    let snapshot = cfg.backup_dir().join("chorus-20261119-000000-0badf00d");
    std::fs::create_dir_all(&snapshot).unwrap();
    let size = 10u64 * 1024 * 1024;
    let big_content = vec![7u8; size as usize];
    let big = chorus_server::offsite::s3::sha256_hex(&big_content);
    let big_path = pool.join(&big[..2]).join(&big[2..4]).join(&big);
    std::fs::create_dir_all(big_path.parent().unwrap()).unwrap();
    std::fs::write(&big_path, &big_content).unwrap();
    let missing = "bb".repeat(32);
    // The database lists both blobs, so `Set::open`'s inventory check (L1) passes and the failure is
    // the second blob's file being gone when the tar reaches it, mid-stream.
    let database = rusqlite::Connection::open(snapshot.join("chorus.db")).unwrap();
    // and the purge counter every real snapshot carries (the upload re-checks it, Astra R2-2)
    database
        .execute_batch(
            "CREATE TABLE blob (hash TEXT UNIQUE, size INTEGER, is_complete INTEGER);
             CREATE TABLE server_meta (key TEXT PRIMARY KEY, value TEXT)",
        )
        .unwrap();
    for (hash, bytes) in [(&big, size), (&missing, 1)] {
        database.execute("INSERT INTO blob VALUES (?1, ?2, 1)", rusqlite::params![hash, bytes as i64]).unwrap();
    }
    drop(database);
    let database_sha256 = chorus_server::offsite::s3::sha256_hex(&std::fs::read(snapshot.join("chorus.db")).unwrap());
    std::fs::write(
        snapshot.join("manifest.json"),
        format!(
            "{{\"format\":1,\"created_at_ms\":0,\"database_sha256\":\"{database_sha256}\",\"blobs\":[\
             {{\"hash\":\"{big}\",\"size\":{size}}},{{\"hash\":\"{missing}\",\"size\":1}}]}}"
        ),
    )
    .unwrap();

    let error = offsite::upload(&cfg, &snapshot).await.unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("missing blob"), "{text}");
    assert!(!text.contains(&missing), "direct upload errors must omit blob hashes: {text}");
    assert_eq!(stand.open_uploads(), 0, "the interrupted upload was aborted");
    assert!(stand.keys().is_empty(), "neither an object nor its manifest was written: {:?}", stand.keys());
}

struct HashingWriter<'a>(&'a mut sha2::Sha256);

impl std::io::Write for HashingWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        use sha2::Digest;
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn an_endpoint_with_userinfo_or_a_query_is_refused_at_validation() {
    let mut offsite = Offsite {
        endpoint: "https://user:pass@storage.example/x?token=1#frag".into(),
        bucket: "bucket".into(),
        recipient: "age1testrecipient".into(),
        ..Offsite::default()
    };
    let error = offsite.validate().unwrap_err();
    assert!(format!("{error:#}").contains("endpoint"), "{error:#}");
    offsite.endpoint = "https://storage.example/s3".into();
    assert!(offsite.validate().is_ok(), "a plain endpoint is fine");
}

#[tokio::test]
async fn ten_eight_mib_parts_read_back_byte_for_byte() {
    let _heavy = HEAVY.lock().await;
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    let key = "chorus/many.age";
    let upload = s3.create_multipart(key, "application/octet-stream").await.unwrap();
    let mut etags = Vec::new();
    let mut expected = Vec::new();
    for n in 1..=10u32 {
        let len = if n < 10 { 8 * 1024 * 1024 } else { 123_456 };
        let part: Vec<u8> = (0..len).map(|i| (i as u8).wrapping_add(n as u8)).collect();
        expected.extend_from_slice(&part);
        let etag = s3.upload_part(key, &upload, n, part).await.unwrap();
        etags.push((n, etag));
    }
    s3.complete_multipart(key, &upload, &etags).await.unwrap();
    assert_eq!(stand.object(key), Some(expected));
}

// ─── the owner's key ───────────────────────────────────────────────────────

#[tokio::test]
async fn keygen_never_overwrites_a_key() {
    let dir = test_dir("keygen");
    let first = dir.0.join("a.key");
    let public = offsite::keygen(&first).unwrap();
    assert!(public.starts_with("age1"));
    let text = std::fs::read_to_string(&first).unwrap();
    assert!(text.trim_start().starts_with("AGE-SECRET-KEY-1"));
    let error = offsite::keygen(&first).unwrap_err();
    assert!(format!("{error:#}").contains("refusing to overwrite"), "{error:#}");
}

// ─── crafted archives ───────────────────────────────────────────────────────

/// A ustar header built here, as a hostile archive would carry it (no writer validation).
fn raw_header(name: &str, size: u64) -> [u8; 512] {
    let mut block = [0u8; 512];
    let put = |field: &mut [u8], value: &[u8]| {
        let n = value.len().min(field.len());
        field[..n].copy_from_slice(&value[..n]);
    };
    put(&mut block[0..100], name.as_bytes());
    put(&mut block[100..108], b"0000644\0");
    put(&mut block[108..116], b"0000000\0");
    put(&mut block[116..124], b"0000000\0");
    put(&mut block[124..136], format!("{size:011o}\0").as_bytes());
    put(&mut block[136..148], b"00000000000\0");
    block[156] = b'0';
    put(&mut block[257..263], b"ustar\0");
    put(&mut block[263..265], b"00");
    for byte in &mut block[148..156] {
        *byte = b' ';
    }
    let sum: u32 = block.iter().map(|b| u32::from(*b)).sum();
    put(&mut block[148..156], format!("{sum:06o}\0 ").as_bytes());
    block
}

/// A tar carrying exactly the given entries, with no writer-side validation (for crafted archives).
fn hostile_tar_for(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut tar = Vec::new();
    for (name, data) in entries {
        tar.extend_from_slice(&raw_header(name, data.len() as u64));
        tar.extend_from_slice(data);
        let remainder = data.len() % 512;
        if remainder != 0 {
            tar.extend(std::iter::repeat_n(0u8, 512 - remainder));
        }
    }
    tar.extend_from_slice(&[0u8; 1024]);
    tar
}

// ─── completion is checked, and a failure aborts ────────────────────────────

#[tokio::test]
async fn a_200_with_an_error_body_is_not_a_completed_upload() {
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    let key = "chorus/server-1/complete.age";
    let upload = s3.create_multipart(key, "application/octet-stream").await.unwrap();
    let etag = s3.upload_part(key, &upload, 1, payload(1024, 1)).await.unwrap();
    // a terminal completion error: no object, and the multipart upload is aborted
    stand.fail_complete_once("InvalidPart");
    let error = s3.complete_multipart(key, &upload, &[(1, etag)]).await.unwrap_err();
    assert!(format!("{error}").contains("InvalidPart"), "{error}");
    assert!(!stand.has_object(key));
    assert_eq!(stand.open_uploads(), 0, "a terminal completion failure aborts the upload");
}

#[tokio::test]
async fn a_completion_error_that_is_retryable_is_retried() {
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    let key = "chorus/server-1/complete-retry.age";
    let upload = s3.create_multipart(key, "application/octet-stream").await.unwrap();
    let etag = s3.upload_part(key, &upload, 1, payload(1024, 2)).await.unwrap();
    stand.fail_complete_once("InternalError");
    s3.complete_multipart(key, &upload, &[(1, etag)]).await.unwrap();
    assert!(stand.has_object(key));
}

#[tokio::test]
async fn a_completion_without_a_result_is_a_failure() {
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    let key = "chorus/server-1/empty-complete.age";
    let upload = s3.create_multipart(key, "application/octet-stream").await.unwrap();
    let etag = s3.upload_part(key, &upload, 1, payload(100, 3)).await.unwrap();
    stand.empty_complete_once();
    let error = s3.complete_multipart(key, &upload, &[(1, etag)]).await.unwrap_err();
    assert!(format!("{error}").contains("completion"), "{error}");
    assert!(!stand.has_object(key));
    assert_eq!(stand.open_uploads(), 0);
}

#[tokio::test]
async fn listing_follows_every_page_in_key_order() {
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    stand.page_size(2);
    for day in 1..=5 {
        let key = format!("chorus/server-1/2026-11-0{day}-aaaaaaaa.age");
        stand.put_raw(&key, b"object");
        stand.put_raw(&format!("{}.json", &key[..key.len() - 4]), b"{}");
    }
    let listed = s3.list("chorus/").await.unwrap();
    assert_eq!(listed.len(), 10, "every page is followed");
    assert!(listed.iter().any(|object| object.key == "chorus/server-1/2026-11-05-aaaaaaaa.age"));
    assert!(listed.windows(2).all(|pair| pair[0].key < pair[1].key), "in key order across pages");
}

// ─── what is signed is what is sent, and listings that must not be trusted ──

#[tokio::test]
async fn a_truncated_page_without_a_token_is_refused_not_taken_as_the_end() {
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    stand.page_size(2);
    for day in 1..=4 {
        let key = format!("chorus/server-1/2026-11-0{day}-aaaaaaaa.age");
        stand.put_raw(&key, b"object");
        stand.put_raw(&format!("{}.json", &key[..key.len() - 4]), b"{}");
    }
    stand.listing(Listing::TruncatedWithoutToken);
    let error = s3.list("chorus/").await.unwrap_err();
    let text = format!("{error}");
    assert!(text.contains("truncated"), "a truncated page is not the end: {text}");
    assert!(text.contains("NextContinuationToken"), "and the error says what was missing: {text}");
}

#[tokio::test]
async fn a_listing_that_repeats_its_token_or_never_ends_is_refused() {
    use std::time::Duration;
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    stand.page_size(2);
    for day in 1..=3 {
        let key = format!("chorus/server-1/2026-11-0{day}-aaaaaaaa.age");
        stand.put_raw(&key, b"object");
        stand.put_raw(&format!("{}.json", &key[..key.len() - 4]), b"{}");
    }

    // The same continuation token on every page: following it makes no progress.
    stand.listing(Listing::RepeatedToken);
    let outcome = tokio::time::timeout(Duration::from_secs(10), s3.list("chorus/")).await;
    let error = outcome.expect("the listing must stop, not loop").unwrap_err();
    assert!(format!("{error}").contains("repeated"), "{error}");

    // A fresh token on every page: the traversal is bounded.
    stand.listing(Listing::EndlessTokens);
    let outcome = tokio::time::timeout(Duration::from_secs(30), s3.list("chorus/")).await;
    let error = outcome.expect("the listing must stop, not never end").unwrap_err();
    assert!(format!("{error}").contains("pages"), "{error}");
}

#[tokio::test]
async fn a_key_with_reserved_characters_is_signed_as_it_is_sent() {
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    let key = "chorus/server-1/a b%c+d#e?f-é.age";
    s3.put_object(key, b"body".to_vec(), "application/octet-stream").await.unwrap();
    assert_eq!(s3.get_bytes(key).await.unwrap(), b"body");
    assert!(stand.has_object(key));
    let listed = s3.list("chorus/server-1/").await.unwrap();
    assert!(listed.iter().any(|object| object.key == key), "{listed:?}");
    // and the multipart path, with the same kind of key
    let upload = s3.create_multipart(key, "application/octet-stream").await.unwrap();
    let part = payload(2048, 5);
    let etag = s3.upload_part(key, &upload, 1, part.clone()).await.unwrap();
    s3.complete_multipart(key, &upload, &[(1, etag)]).await.unwrap();
    assert_eq!(s3.get_bytes(key).await.unwrap(), part);
}

#[tokio::test]
async fn virtual_host_addressing_works_for_every_call() {
    let stand = StandIn::start().await;
    stand.virtual_host("chorus-test");
    let mut offsite = config(&stand.base);
    offsite.path_style = false;
    let mut s3 = client(&offsite, SECRET);
    s3.route_via(&stand.base);
    assert_eq!(
        stand.virtual_authority("chorus-test"),
        format!("chorus-test.{}", stand.base.trim_start_matches("http://"))
    );
    s3.put_object("chorus/v.age", b"virtual".to_vec(), "application/octet-stream").await.unwrap();
    assert_eq!(s3.get_bytes("chorus/v.age").await.unwrap(), b"virtual");
    s3.put_object("chorus/v.json", b"{}".to_vec(), "application/json").await.unwrap();
    let listed = s3.list("chorus/").await.unwrap();
    assert_eq!(listed.len(), 2, "{listed:?}");
    // multipart through the bucket host too
    let upload = s3.create_multipart("chorus/m.age", "application/octet-stream").await.unwrap();
    let part = payload(4096, 7);
    let etag = s3.upload_part("chorus/m.age", &upload, 1, part.clone()).await.unwrap();
    s3.complete_multipart("chorus/m.age", &upload, &[(1, etag)]).await.unwrap();
    assert_eq!(s3.get_bytes("chorus/m.age").await.unwrap(), part);
}

#[tokio::test]
async fn a_mixed_case_bucket_signs_the_host_it_sends() {
    // The Host header is case-insensitive, but what is signed must be what goes on the wire: a
    // bucket configured with capitals must not send `Host: Chorus-Test...` while signing
    // `host:chorus-test...`.
    let stand = StandIn::start().await;
    stand.virtual_host("chorus-test");
    let mut offsite = config(&stand.base);
    offsite.path_style = false;
    offsite.bucket = "Chorus-Test".into();
    let mut s3 = client(&offsite, SECRET);
    s3.route_via(&stand.base);
    s3.put_object("chorus/v.age", b"virtual".to_vec(), "application/octet-stream").await.unwrap();
    assert!(stand.has_object("chorus/v.age"));
    assert_eq!(s3.get_bytes("chorus/v.age").await.unwrap(), b"virtual");
}

/// A listener that answers any request with `total` bytes of body, either with a Content-Length or
/// as a chunked stream with none.
async fn big_body_listener(total: usize, chunked: bool) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut seen = Vec::new();
                let mut byte = [0u8; 1024];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut byte).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&byte[..n]),
                    }
                }
                let head = if chunked {
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_string()
                } else {
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\n\r\n")
                };
                if socket.write_all(head.as_bytes()).await.is_err() {
                    return;
                }
                let block = vec![b'x'; 64 * 1024];
                let mut left = total;
                while left > 0 {
                    let n = left.min(block.len());
                    if chunked {
                        let frame = format!("{n:x}\r\n");
                        if socket.write_all(frame.as_bytes()).await.is_err()
                            || socket.write_all(&block[..n]).await.is_err()
                            || socket.write_all(b"\r\n").await.is_err()
                        {
                            return;
                        }
                    } else if socket.write_all(&block[..n]).await.is_err() {
                        return;
                    }
                    left -= n;
                }
                if chunked {
                    let _ = socket.write_all(b"0\r\n\r\n").await;
                }
            });
        }
    });
    base
}

#[tokio::test]
async fn an_xml_escaped_listing_names_the_real_key() {
    // A provider escapes keys in listing XML; the client must return the real key and use it, or a
    // restore of an object whose prefix or name contains an ampersand requests a name that does not
    // exist.
    let stand = StandIn::start().await;
    stand.xml_escape_listing();
    let s3 = client(&config(&stand.base), SECRET);
    let key = "chorus&test/server-1/2026-11-20-aaaaaaaa.age";
    stand.put_raw(key, b"object");
    stand.put_raw("chorus&test/server-1/2026-11-20-aaaaaaaa.json", b"{}");
    let listed = s3.list("chorus&test/").await.unwrap();
    assert_eq!(listed.len(), 2, "{listed:?}");
    assert!(listed.iter().any(|object| object.key == key), "the real key is listed: {listed:?}");
    assert_eq!(s3.get_bytes(key).await.unwrap(), b"object", "and the key is usable as it is");

    // A prefix with an ampersand is not a configuration this server accepts (N1, Astra R2-5): the
    // key would be printed into a pasted `--object`, so neither the config nor a receipt naming it
    // is taken. The listing above still names such a key exactly as storage holds it.
    let mut offsite = config(&stand.base);
    offsite.prefix = "chorus&backups".into();
    assert!(offsite.validate().is_err());
    let receipt = Receipt { object: key.into(), bytes: 6, sha256: sha256_hex(b"object"), uploaded_at_ms: 0 };
    assert!(receipt.validate().is_err());
}

#[tokio::test]
async fn listing_pages_are_handed_over_as_they_arrive() {
    // The CLI must print a page while the next is still being fetched, and never hold the whole
    // listing: `for_each_page` visits one page at a time.
    let stand = StandIn::start().await;
    let s3 = client(&config(&stand.base), SECRET);
    stand.page_size(2);
    for day in 1..=5 {
        let key = format!("chorus/server-1/2026-11-0{day}-aaaaaaaa.age");
        stand.put_raw(&key, b"object");
        stand.put_raw(&format!("{}.json", &key[..key.len() - 4]), b"{}");
    }
    let mut pages: Vec<Vec<String>> = Vec::new();
    let mut requests_at_first_page = None;
    s3.for_each_page("chorus/", |page| {
        if requests_at_first_page.is_none() {
            requests_at_first_page = Some(stand.requests());
        }
        pages.push(page.iter().map(|object| object.key.clone()).collect());
        Ok(())
    })
    .await
    .unwrap();
    assert!(pages.len() > 1, "the listing has several pages: {pages:?}");
    assert_eq!(requests_at_first_page, Some(1), "the first page was handed over before the second page was fetched");
    assert_eq!(pages.iter().map(Vec::len).sum::<usize>(), 10, "every object was visited once");
}

#[tokio::test]
async fn a_control_response_is_cut_at_its_byte_limit_with_or_without_content_length() {
    // A misplaced large object at a manifest key must not become an allocation of its whole size:
    // the reader stops as soon as the cap is crossed, whether the body is length-delimited or
    // chunked.
    for chunked in [false, true] {
        let base = big_body_listener(4096, chunked).await;
        let mut s3 = client(&config(&base), SECRET);
        s3.set_control_limit(1024);
        let error = s3.get_bytes("chorus/manifest.json").await.unwrap_err();
        let text = format!("{error}");
        assert!(text.contains("larger than"), "chunked={chunked}: {text}");
    }
}

#[tokio::test]
async fn a_signed_request_never_follows_a_redirect_to_another_origin() {
    // reqwest's cross-origin cleanup strips Authorization and cookies but not the custom
    // x-amz-security-token header, so following a redirect would hand the session token to another
    // origin. A signed request must treat a redirect as an answer, not a detour.
    use std::sync::atomic::{AtomicUsize, Ordering};
    let victim = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let victim_base = format!("http://{}", victim.local_addr().unwrap());
    let seen = std::sync::Arc::new(AtomicUsize::new(0));
    let count = seen.clone();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut socket, _)) = victim.accept().await {
            count.fetch_add(1, Ordering::Relaxed);
            let mut buffer = [0u8; 4096];
            let _ = socket.read(&mut buffer).await;
            let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
        }
    });
    let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", origin.local_addr().unwrap());
    let location = format!("{victim_base}/stolen.json");
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut socket, _)) = origin.accept().await {
            let mut buffer = [0u8; 4096];
            let _ = socket.read(&mut buffer).await;
            let response =
                format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n");
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });
    let token = "redirect-token-4f2c";
    let s3 = S3::new(&config(&base), Credentials::new(ACCESS_KEY, SECRET, Some(token.into()))).unwrap();
    let error = s3.put_object("chorus/redirect.json", b"x".to_vec(), "application/json").await.unwrap_err();
    assert!(matches!(error, S3Error::Status { status: 307, .. }), "{error:?}");
    assert_eq!(
        seen.load(Ordering::Relaxed),
        0,
        "the redirect target was never asked, so it never saw the session token"
    );
}

#[tokio::test]
async fn a_skewed_date_is_refused() {
    let stand = StandIn::start().await;
    let authority = stand.base.trim_start_matches("http://");
    let creds = Credentials::new(ACCESS_KEY, SECRET, None);
    for skew in [-20 * 60 * 1000, 20 * 60 * 1000] {
        let signed = chorus_server::offsite::sigv4::sign(
            &chorus_server::offsite::sigv4::SignInput {
                method: "PUT",
                host: authority,
                path: "/chorus-test/skew.json",
                query: &[],
                headers: &[],
                payload: chorus_server::offsite::sigv4::Payload::Bytes(b"x"),
                at_ms: chorus_server::now_ms() + skew,
            },
            &creds,
            "us-east-1",
            "s3",
        )
        .unwrap();
        let header = |name: &str| signed.headers.iter().find(|(n, _)| n == name).unwrap().1.clone();
        let response = reqwest::Client::new()
            .put(format!("{}/chorus-test/skew.json", stand.base))
            .header("authorization", &signed.authorization)
            .header("x-amz-date", header("x-amz-date"))
            .header("x-amz-content-sha256", header("x-amz-content-sha256"))
            .body(b"x".to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 403, "a {skew} ms skew must be refused");
    }
    assert!(stand.refused() >= 2);
}

// ─── timeouts, and body reads inside the retry ──────────────────────────────

/// A listener that accepts connections and either never answers (the read times out) or answers with
/// a body shorter than its Content-Length (the body read fails mid-answer). Returns the endpoint and
/// the number of connections accepted.
async fn stall_listener(short_body: bool) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::Ordering;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = accepted.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::Relaxed);
            if short_body {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buffer = [0u8; 4096];
                let _ = socket.read(&mut buffer).await;
                let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nshort").await;
                let _ = socket.shutdown().await;
            } else {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
        }
    });
    (base, accepted)
}

/// A listener that answers with the request headers read, then writes `chunks` blocks of `chunk`
/// bytes `gap_ms` apart (a slow but live body), or - with `stall` - answers the headers and then
/// sends nothing (an idle read).
async fn slow_body_listener(chunks: usize, chunk: usize, gap_ms: u64, stall: bool) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut seen = Vec::new();
                let mut byte = [0u8; 1024];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut byte).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&byte[..n]),
                    }
                }
                let total = if stall { 100 } else { chunks * chunk };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\n\r\n");
                let _ = socket.write_all(head.as_bytes()).await;
                if stall {
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    return;
                }
                let block = vec![7u8; chunk];
                for _ in 0..chunks {
                    if socket.write_all(&block).await.is_err() {
                        return;
                    }
                    let _ = socket.flush().await;
                    tokio::time::sleep(std::time::Duration::from_millis(gap_ms)).await;
                }
            });
        }
    });
    base
}

#[tokio::test]
async fn a_whole_object_download_is_not_cut_by_the_control_request_timeout() {
    // A body that takes longer than the control requests' total timeout (about 900 ms against
    // 300 ms). A check or a restore of a large backup must not fail because the link is slow.
    let (chunks, chunk, gap) = (6usize, 64 * 1024, 150u64);
    let base = slow_body_listener(chunks, chunk, gap, false).await;
    let mut s3 = client(&config(&base), SECRET);
    s3.set_timeouts(std::time::Duration::from_millis(300), std::time::Duration::from_secs(5));
    let started = std::time::Instant::now();
    let mut response = s3.get("chorus/slow.age").await.unwrap();
    let mut body = Vec::new();
    while let Some(part) = response.chunk().await.unwrap() {
        body.extend_from_slice(&part);
    }
    assert_eq!(body.len(), chunks * chunk, "every byte of the slow body arrived");
    assert!(body.iter().all(|byte| *byte == 7));
    assert!(started.elapsed() > std::time::Duration::from_millis(600), "the body really was slow");
}

#[tokio::test]
async fn a_stalled_download_still_times_out_on_an_idle_read() {
    let base = slow_body_listener(0, 1, 0, true).await;
    let mut s3 = client(&config(&base), SECRET);
    s3.set_timeouts(std::time::Duration::from_secs(10), std::time::Duration::from_millis(200));
    let mut response = s3.get("chorus/stall.age").await.unwrap();
    let started = std::time::Instant::now();
    let error = loop {
        match response.chunk().await {
            Ok(Some(_)) => continue,
            Ok(None) => panic!("a stalled body answered an end"),
            Err(error) => break error,
        }
    };
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "the idle read timed out: {error}");
}

#[tokio::test]
async fn a_small_object_read_keeps_the_control_deadline() {
    // A small object read is a control request (the nightly's own probes use a listing; this drives
    // the bounded read): a trickling peer must not hold the caller - or the nightly loop awaiting it
    // - without a bound. 40 bytes at one every 50 ms takes 2 s, far past the 300 ms control
    // deadline.
    let base = slow_body_listener(40, 1, 50, false).await;
    let mut s3 = client(&config(&base), SECRET);
    s3.set_timeouts(std::time::Duration::from_millis(300), std::time::Duration::from_secs(5));
    let started = std::time::Instant::now();
    let error = s3.get_bytes("chorus/manifest.json").await.unwrap_err();
    assert!(matches!(error, S3Error::Http(_)), "{error:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(2), "the control deadline cut it");
}

#[tokio::test]
async fn a_stalled_socket_times_out_and_is_retried() {
    let (base, _accepted) = stall_listener(false).await;
    let mut s3 = client(&config(&base), SECRET);
    s3.set_timeouts(std::time::Duration::from_millis(300), std::time::Duration::from_millis(300));
    let started = std::time::Instant::now();
    let error = s3.put_object("chorus/stall.json", b"x".to_vec(), "application/json").await.unwrap_err();
    assert!(matches!(error, S3Error::Http(_)), "{error:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "the timeout fired, not a hang");
}

#[tokio::test]
async fn a_body_dropped_mid_answer_is_retried() {
    use std::sync::atomic::Ordering;
    let (base, accepted) = stall_listener(true).await;
    let s3 = client(&config(&base), SECRET);
    let error = s3.create_multipart("chorus/dropped.age", "application/octet-stream").await.unwrap_err();
    assert!(matches!(error, S3Error::Http(_)), "{error:?}");
    assert!(
        accepted.load(Ordering::Relaxed) >= 3,
        "the body read is inside the retry: {} connections",
        accepted.load(Ordering::Relaxed)
    );
}

#[tokio::test]
async fn a_completion_error_that_echoes_credentials_is_scrubbed() {
    let stand = StandIn::start().await;
    let token = "completion-token-11bb";
    let s3 = S3::new(&config(&stand.base), Credentials::new(ACCESS_KEY, SECRET, Some(token.into()))).unwrap();
    let key = "chorus/server-1/echo-complete.age";
    let upload = s3.create_multipart(key, "application/octet-stream").await.unwrap();
    let etag = s3.upload_part(key, &upload, 1, payload(100, 1)).await.unwrap();
    // S3 sends 200 then an <Error> body, and this one echoes what it was sent.
    stand.fail_complete_message_once("AccessDenied", &format!("the secret {SECRET} and the token {token} are wrong"));
    let error = s3.complete_multipart(key, &upload, &[(1, etag)]).await.unwrap_err();
    let text = format!("{error}|{error:?}");
    assert!(!text.contains(SECRET), "the secret leaked: {text}");
    assert!(!text.contains(token), "the session token leaked: {text}");
    assert!(text.contains("<redacted>"), "{text}");
    assert!(text.contains("AccessDenied"), "the code still explains the failure: {text}");
    assert_eq!(stand.open_uploads(), 0, "a failed completion aborts the upload");
}

// ─── D-425: one object, a receipt, and the owner's check and restore ────────

/// A seeded server configured against the stand-in, its owner's key on disk, and one local
/// snapshot. `stand` is dropped before `dir`, which removes the files.
struct Owner {
    stand: StandIn,
    dir: offsite::Tree,
    cfg: Config,
    identity: std::path::PathBuf,
    snapshot: std::path::PathBuf,
}

async fn owner(name: &str) -> Owner {
    let stand = StandIn::start().await;
    let dir = test_dir(name);
    let mut cfg = seeded(&dir.0);
    let identity = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    Owner { stand, dir, cfg, identity, snapshot }
}

/// The receipts the server recorded, newest first.
fn recorded(cfg: &Config) -> Vec<Receipt> {
    offsite::receipts(&rusqlite::Connection::open(cfg.db_path()).unwrap()).unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    chorus_server::offsite::s3::sha256_hex(bytes)
}

/// Entries of `dir` whose names start with one of the scratch prefixes this code makes.
fn scratch_left_in(dir: &TestPath) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("chorus-offsite-") || name.starts_with("chorus-restore-"))
        .collect()
}

/// Encrypt `plain` to the owner's recipient, put it at `key`, and return a receipt for exactly
/// those bytes (what a compromised server would have recorded).
fn put_encrypted(o: &Owner, key: &str, plain: &[u8]) -> Receipt {
    let recipient = crypto::recipient(&o.cfg.offsite.recipient).unwrap();
    let mut ciphertext = Vec::new();
    crypto::encrypt(&recipient, &mut ciphertext, |out| out.write_all(plain).map_err(Into::into)).unwrap();
    o.stand.put_raw(key, &ciphertext);
    Receipt { object: key.into(), bytes: ciphertext.len() as u64, sha256: sha256_hex(&ciphertext), uploaded_at_ms: 0 }
}

#[tokio::test]
async fn a_nightly_upload_is_one_object_that_decrypts_to_exactly_the_snapshot() {
    let o = owner("upload").await;
    let uploaded = offsite::upload(&o.cfg, &o.snapshot).await.unwrap();
    let receipt = &uploaded.receipt;
    assert!(receipt.object.starts_with("chorus/") && receipt.object.ends_with(".age"), "{}", receipt.object);
    let backup_id = o.snapshot.file_name().unwrap().to_string_lossy().rsplit('-').next().unwrap().to_string();
    assert!(receipt.object.contains(&format!("-{backup_id}-")), "{}", receipt.object);
    assert_eq!(o.stand.keys(), vec![receipt.object.clone()], "one object, and nothing beside it");

    let ciphertext = o.stand.object(&receipt.object).unwrap();
    assert_eq!(ciphertext.len() as u64, receipt.bytes);
    assert_eq!(receipt.sha256, sha256_hex(&ciphertext));
    assert_eq!(uploaded.parts, (receipt.bytes as usize).div_ceil(o.cfg.offsite.part_size()));
    assert!(uploaded.max_buffered <= o.cfg.offsite.part_size());

    // With the owner's identity it decrypts to a tar of the very files of the local snapshot.
    let identity = crypto::identity(&std::fs::read_to_string(&o.identity).unwrap()).unwrap();
    let mut plain = Vec::new();
    crypto::decrypt(&identity, &mut &ciphertext[..], &mut plain).unwrap();
    assert_eq!(plain.len() as u64, uploaded.tar_bytes);
    let into = o.dir.0.join("unpacked");
    let names = set::read_tar(&plain[..], &into).unwrap();
    for name in ["chorus.db", "manifest.json"] {
        assert!(names.contains(&format!("snapshot/{name}")), "{names:?}");
        assert_eq!(
            std::fs::read(into.join("snapshot").join(name)).unwrap(),
            std::fs::read(o.snapshot.join(name)).unwrap(),
            "{name} is byte for byte the local snapshot's"
        );
    }
}

#[tokio::test]
async fn an_empty_offsite_prefix_uploads_and_lists_cleanly() {
    // D-459 (a): an empty prefix is a valid configuration (objects sit at the bucket root). It used
    // to produce `/<server>/...`: the upload completed, then the listing of that exact key could
    // never match the stored `"<server>/..."`, so no night could ever record a receipt.
    let mut o = owner("empty-prefix").await;
    o.cfg.offsite.prefix = String::new();
    assert!(o.cfg.offsite.validate().is_ok(), "an empty prefix is valid");
    let uploaded = offsite::upload(&o.cfg, &o.snapshot).await.unwrap();
    assert!(!uploaded.receipt.object.starts_with('/'), "{}", uploaded.receipt.object);
    assert!(!uploaded.receipt.object.contains("//"), "{}", uploaded.receipt.object);
    assert_eq!(o.stand.keys(), vec![uploaded.receipt.object.clone()], "one object under the receipt's key");
    assert_eq!(o.stand.object_size(&uploaded.receipt.object), Some(uploaded.receipt.bytes));
    // A listing at the bucket root finds the object at the size that was sent.
    let listed = client(&o.cfg.offsite, SECRET).list("").await.unwrap();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].key, uploaded.receipt.object);
    assert_eq!(listed[0].size, uploaded.receipt.bytes);
}

#[tokio::test]
async fn the_nightly_hook_records_a_receipt_that_reaches_health_and_metrics_without_the_secret() {
    let mut o = owner("receipt").await;
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    let receipts = recorded(&o.cfg);
    assert_eq!(receipts.len(), 1, "a successful night records its receipt");
    let receipt = &receipts[0];
    assert_eq!(o.stand.object_size(&receipt.object), Some(receipt.bytes));
    assert_eq!(sha256_hex(&o.stand.object(&receipt.object).unwrap()), receipt.sha256);
    let conn = rusqlite::Connection::open(o.cfg.db_path()).unwrap();
    let answer = health::snapshot_db(&conn, 0, &o.cfg.offsite).unwrap();
    assert_eq!(answer["offsite"]["configured"], true);
    assert_eq!(answer["offsite"]["last_success_at"], receipt.uploaded_at_ms);
    assert_eq!(answer["offsite"]["last_upload"]["sha256"], receipt.sha256);
    let text = metrics::render(&metrics::Live::default());
    assert!(text.contains("chorus_offsite_last_success_timestamp"), "{text}");
    assert!(text.contains("chorus_offsite_last_failure_timestamp"));
    assert!(!text.contains("chorus_offsite_check"), "the monthly check is the owner's, not a server gauge");
    // L3: the gauges are the recorded times, not in-process atomics, so a restart does not reset
    // them. Both the handler and health read them from the database.
    let (success, failure) = offsite::recorded_times(&conn);
    assert_eq!(success, Some(receipt.uploaded_at_ms));
    assert_eq!(failure, None);
    let live =
        metrics::Live { offsite_last_success_ms: success, offsite_last_failure_ms: failure, ..Default::default() };
    assert!(
        metrics::render(&live)
            .contains(&format!("chorus_offsite_last_success_timestamp {}", receipt.uploaded_at_ms / 1000)),
        "the gauge is the receipt's time"
    );

    // A failure (a wrong secret) is recorded, no receipt is added, and nothing carries the secret.
    let secret_file = o.dir.0.join("wrong-credentials");
    write_credentials(&secret_file, &format!("{ACCESS_KEY}\nthis-wrong-secret-91b3\n"));
    o.cfg.offsite.credentials_file = secret_file.to_string_lossy().into_owned();
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    assert_eq!(recorded(&o.cfg).len(), 1, "a failed night records no receipt");
    let answer = health::snapshot_db(&conn, 0, &o.cfg.offsite).unwrap();
    assert!(answer["offsite"]["last_failure_at"].as_i64().unwrap() > 0, "{answer}");
    let all = format!("{answer}\n{}", metrics::render(&metrics::Live::default()));
    assert!(!all.contains("this-wrong-secret-91b3"), "the secret leaked: {all}");
}

#[tokio::test]
async fn an_upload_storage_does_not_hold_at_the_sent_size_is_not_recorded() {
    // D-459 (a): the completion answer is the provider's word; one listing of the exact key is the
    // object. A provider that acknowledged a completion it stored short, or lost, fails that night
    // instead of hiding behind a month of green nights.
    let o = owner("listed-size").await;
    o.stand.misreport_listed_size("chorus/", Some(1));
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    assert!(recorded(&o.cfg).is_empty(), "no receipt for an object storage lists at another size");
    let conn = rusqlite::Connection::open(o.cfg.db_path()).unwrap();
    let answer = health::snapshot_db(&conn, 0, &o.cfg.offsite).unwrap();
    assert!(answer["offsite"]["last_failure_at"].as_i64().is_some(), "{answer}");
    assert_eq!(answer["offsite"]["last_failure"], "an offsite upload failed");

    // Acknowledge the completion, then do not list the object at all.
    o.stand.misreport_listed_size("chorus/", None);
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    assert!(recorded(&o.cfg).is_empty(), "and none for an object storage does not list");
    assert_eq!(o.stand.keys().len(), 2, "both attempts are in the bucket; neither got a receipt");
}

/// Astra R2-4: a prefix carrying the owner's private age identity, or the active session token, is
/// refused before anything is signed or sent: a fixed error, no request, no receipt.
#[tokio::test]
async fn a_secret_pasted_into_the_prefix_never_reaches_storage_or_a_receipt() {
    let mut o = owner("secret-prefix").await;
    let identity = std::fs::read_to_string(&o.identity).unwrap();
    let identity = identity.lines().find(|l| l.starts_with("AGE-SECRET-KEY-")).unwrap().to_string();
    let token = "SyntheticSessionTok3n";
    write_credentials(TestPath::new(&o.cfg.offsite.credentials_file), &format!("{ACCESS_KEY}\n{SECRET}\n{token}\n"));
    for prefix in [identity.clone(), identity.to_ascii_lowercase(), format!("chorus/{token}")] {
        o.cfg.offsite.prefix = prefix.clone();
        let error = format!("{:#}", offsite::upload(&o.cfg, &o.snapshot).await.unwrap_err());
        assert_eq!(error, chorus_server::config::ROUTING_SECRET, "{prefix}");
        offsite::run_nightly(&o.cfg, &o.snapshot).await;
    }
    assert_eq!(o.stand.requests(), 0, "nothing reached storage");
    assert!(recorded(&o.cfg).is_empty(), "no receipt");
    let conn = rusqlite::Connection::open(o.cfg.db_path()).unwrap();
    let meta: Vec<String> =
        conn.prepare("SELECT value FROM server_meta").unwrap().query_map([], |r| r.get(0)).unwrap().flatten().collect();
    for value in meta {
        assert!(!value.to_ascii_lowercase().contains(&identity.to_ascii_lowercase()[16..]), "{value}");
        assert!(!value.contains(token), "{value}");
    }
}

/// D-464 (Astra R2-13): a client for a remote plain-HTTP endpoint is never made, so no signed
/// request or session token can be sent there; the refusal names neither credential.
#[tokio::test]
async fn a_remote_plain_http_endpoint_gets_no_signed_request() {
    let mut offsite = config("http://storage.example.net:9000");
    offsite.endpoint = "http://storage.example.net:9000".into();
    let token = "SyntheticSessionTok3n";
    let error = match S3::new(&offsite, Credentials::new(ACCESS_KEY, SECRET, Some(token.into()))) {
        Ok(_) => panic!("a client for a remote http endpoint was made"),
        Err(error) => error.to_string(),
    };
    assert_eq!(error, chorus_server::config::PLAIN_HTTP_REMOTE);
    assert!(!error.contains(token) && !error.contains(SECRET));
    // the loopback stand-in stays allowed
    let stand = StandIn::start().await;
    assert!(S3::new(&config(&stand.base), Credentials::new(ACCESS_KEY, SECRET, Some(token.into()))).is_ok());
}

/// One op the seeded server holds, to purge.
fn an_op(cfg: &Config) -> String {
    rusqlite::Connection::open(cfg.db_path())
        .unwrap()
        .query_row("SELECT id FROM op WHERE kind = 'member.create' ORDER BY id LIMIT 1", [], |r| r.get(0))
        .unwrap()
}

fn purge_op(cfg: &Config, op: &str) -> anyhow::Result<Vec<String>> {
    let mut conn = db::open(&cfg.db_path()).unwrap();
    chorus_server::purge::run(cfg, &mut conn, &chorus_server::purge::Target::Op(op.to_string()), "test")
}

/// Astra R2-2: a purge that commits while the parts stream is never followed by an object of the
/// older snapshot: the upload re-checks the purge generation before it completes, aborts, and
/// records no receipt. The bucket holds no copy of what the purge erased, with nothing to clean up.
#[tokio::test]
async fn a_purge_between_parts_and_completion_abandons_the_upload() {
    let o = owner("purge-mid-upload").await;
    let (cfg, op) = (o.cfg.clone(), an_op(&o.cfg));
    let purged = std::sync::Arc::new(std::sync::Mutex::new(None));
    let seen = purged.clone();
    o.stand.on_part(move || *seen.lock().unwrap() = Some(purge_op(&cfg, &op).map(drop).map_err(|e| e.to_string())));
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    assert_eq!(*purged.lock().unwrap(), Some(Ok(())), "the purge committed while the parts were uploading");
    assert!(o.stand.keys().is_empty(), "no object of the pre-purge snapshot ever became visible");
    assert_eq!(o.stand.open_uploads(), 0, "and its parts were aborted");
    assert!(recorded(&o.cfg).is_empty(), "no receipt");
    let conn = rusqlite::Connection::open(o.cfg.db_path()).unwrap();
    let answer = health::snapshot_db(&conn, 0, &o.cfg.offsite).unwrap();
    assert_eq!(answer["offsite"]["last_failure"], "an offsite upload failed", "{answer}");
}

/// Astra R2-2: while an object is being published (its completion is in flight), a purge refuses
/// before it changes anything; run again once the upload has finished, it goes ahead. The object is
/// then older than the purge, so the OPS cleanup (delete the objects completed before the purge)
/// leaves no restorable copy of what it erased.
#[tokio::test]
async fn a_purge_waits_for_an_object_being_published() {
    let o = owner("purge-while-publishing").await;
    let (cfg, op) = (o.cfg.clone(), an_op(&o.cfg));
    let during = std::sync::Arc::new(std::sync::Mutex::new(None));
    let seen = during.clone();
    let hook_op = op.clone();
    o.stand.on_complete(move || *seen.lock().unwrap() = Some(purge_op(&cfg, &hook_op).map_err(|e| e.to_string())));
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    let refused = during.lock().unwrap().take().expect("the purge ran while the object was being completed");
    let refusal = refused.expect_err("a purge must not commit while an older snapshot is being published");
    assert!(refusal.contains("being published"), "{refusal}");
    let receipts = recorded(&o.cfg);
    assert_eq!(receipts.len(), 1, "the upload itself went on");
    let generation = |cfg: &Config| db::meta(&db::open(&cfg.db_path()).unwrap(), "purge_generation").unwrap();
    assert_eq!(generation(&o.cfg), None, "and nothing of the purge was committed");

    // Afterwards the purge goes ahead, and the cleanup OPS §5 asks for removes every object that
    // completed before it: no restorable copy of the purged op is left.
    purge_op(&o.cfg, &op).unwrap();
    for key in o.stand.keys() {
        assert!(o.stand.remove(&key));
    }
    assert!(o.stand.keys().is_empty());
}

#[tokio::test]
async fn a_completion_the_listing_contradicts_is_a_storage_error() {
    // M2/§5: a completion that storage then fails to list, or lists short, is the provider's
    // answer, not a local snapshot failure. `run_nightly` tells them apart by downcasting to
    // `S3Error`; a plain `anyhow::bail!` here used to be logged as "preparing or streaming the
    // local snapshot failed" (OPS §5).
    let o = owner("listed-mismatch").await;
    o.stand.misreport_listed_size("chorus/", Some(1));
    let error = offsite::upload(&o.cfg, &o.snapshot).await.unwrap_err();
    let storage = error.downcast_ref::<S3Error>().expect("a listing mismatch must be an S3Error");
    assert!(storage.to_string().contains("lists the completed object at a different size"), "{storage}");

    o.stand.misreport_listed_size("chorus/", None);
    let error = offsite::upload(&o.cfg, &o.snapshot).await.unwrap_err();
    let storage = error.downcast_ref::<S3Error>().expect("a missing completion listing must be an S3Error");
    assert!(storage.to_string().contains("does not list the object"), "{storage}");

    // The nightly hook records the upload failure (not a probe kind), and health says so.
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    let conn = rusqlite::Connection::open(o.cfg.db_path()).unwrap();
    let answer = health::snapshot_db(&conn, 0, &o.cfg.offsite).unwrap();
    assert_eq!(answer["offsite"]["last_failure"], "an offsite upload failed");
    assert!(answer["offsite"]["last_failure_at"].as_i64().is_some(), "{answer}");
}

#[tokio::test]
async fn a_transient_probe_error_does_not_claim_the_old_copy_is_missing_or_short() {
    // D-459 (b)/M2: a transport error, a 5xx exhausting the retries, a refused listing - none of
    // them says the object is gone. It used to record "an older offsite copy is missing or short"
    // and raise the leaked-key alarm on a routine blip.
    let o = owner("probe-transient").await;
    let now = chorus_server::now_ms();
    let old = Receipt {
        object: "chorus/server/2026-10-19-0ld0-0.age".into(),
        bytes: 4096,
        sha256: "b".repeat(64),
        uploaded_at_ms: now - 36 * 86_400_000,
    };
    let mut conn = rusqlite::Connection::open(o.cfg.db_path()).unwrap();
    offsite::record_upload(&mut conn, &old).unwrap();
    // Tonight's post-completion listing is the first list request; the probe's (and its retries)
    // all answer 503.
    o.stand.fail_list_after(1);
    offsite::run_nightly(&o.cfg, &o.snapshot).await;

    assert_eq!(recorded(&o.cfg).len(), 2, "tonight's upload still succeeded and is recorded");
    let answer = health::snapshot_db(&conn, 0, &o.cfg.offsite).unwrap();
    assert_ne!(answer["offsite"]["last_failure"], "an older offsite copy is missing or short", "{answer}");
    assert_eq!(answer["offsite"]["last_failure"], "checking an older offsite copy failed", "{answer}");
    assert!(answer["offsite"]["last_failure_at"].as_i64().is_some(), "{answer}");
    // The old receipt is kept: nothing was learned about its object.
    assert_eq!(recorded(&o.cfg).len(), 2);
}

/// Astra R2-15: a listing that names the old receipt's key with an invalid size, or a record with
/// no key, is not evidence about the copy: it is a listing error ("checking an older offsite copy
/// failed"), never "missing or short".
#[tokio::test]
async fn a_malformed_listing_is_a_listing_error_not_a_missing_copy() {
    let key = "chorus/server/2026-10-19-0ld0-0.age";
    for body in [
        format!(
            "<ListBucketResult><IsTruncated>false</IsTruncated><Contents><Key>{key}</Key>\
             <Size>not-a-size</Size></Contents></ListBucketResult>"
        ),
        format!(
            "<ListBucketResult><IsTruncated>false</IsTruncated><Contents><Key>{key}</Key></Contents></ListBucketResult>"
        ),
        "<ListBucketResult><IsTruncated>false</IsTruncated><Contents><Size>4096</Size></Contents></ListBucketResult>"
            .to_string(),
        format!("<ListBucketResult><IsTruncated>false</IsTruncated><Contents><Key>{key}</Key><Size>4096</Size>"),
    ] {
        let o = owner("probe-malformed").await;
        let now = chorus_server::now_ms();
        let old =
            Receipt { object: key.into(), bytes: 4096, sha256: "b".repeat(64), uploaded_at_ms: now - 36 * 86_400_000 };
        let mut conn = rusqlite::Connection::open(o.cfg.db_path()).unwrap();
        offsite::record_upload(&mut conn, &old).unwrap();
        // tonight's own listing is answered normally; the probe's is malformed
        o.stand.raw_list_after(1, &body);
        offsite::run_nightly(&o.cfg, &o.snapshot).await;
        assert_eq!(recorded(&o.cfg).len(), 2, "tonight's upload is recorded");
        let answer = health::snapshot_db(&conn, 0, &o.cfg.offsite).unwrap();
        assert_eq!(answer["offsite"]["last_failure"], "checking an older offsite copy failed", "{body}: {answer}");
    }
}

#[tokio::test]
async fn an_old_receipt_whose_object_is_missing_or_short_is_a_recorded_failure() {
    // D-459 (b): each night, the newest receipt at least 35 days old is checked by listing its exact
    // key (no download, no key). It is the only automatic signal for a lifecycle rule set too short
    // or a leaked key deleting the older objects (M2).
    let o = owner("probe-old").await;
    let now = chorus_server::now_ms();
    let old = Receipt {
        object: "chorus/server/2026-10-19-0ld0-0.age".into(),
        bytes: 4096,
        sha256: "b".repeat(64),
        uploaded_at_ms: now - 36 * 86_400_000,
    };
    let mut conn = rusqlite::Connection::open(o.cfg.db_path()).unwrap();
    offsite::record_upload(&mut conn, &old).unwrap();
    // Tonight's upload lands; the old object the receipt names is not in the bucket (expired, or
    // deleted with a leaked key).
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    assert_eq!(recorded(&o.cfg).len(), 2, "tonight's receipt is there and the old one is kept");
    let answer = health::snapshot_db(&conn, 0, &o.cfg.offsite).unwrap();
    assert!(answer["offsite"]["last_failure_at"].as_i64().is_some(), "{answer}");
    assert_eq!(answer["offsite"]["last_failure"], "an older offsite copy is missing or short");
    // The same recorded time reaches /metrics as the failure gauge.
    let (success, failure) = offsite::recorded_times(&conn);
    assert!(success.is_some() && failure.is_some());
    let live =
        metrics::Live { offsite_last_success_ms: success, offsite_last_failure_ms: failure, ..Default::default() };
    assert!(
        metrics::render(&live).contains(&format!("chorus_offsite_last_failure_timestamp {}", failure.unwrap() / 1000)),
        "the failure gauge is the recorded time"
    );

    // The object present but listed short: the same failure, one night later.
    let short = Receipt { uploaded_at_ms: now - 35 * 86_400_000, bytes: 4096, ..old.clone() };
    o.stand.put_raw(&short.object, b"short");
    let mut conn = rusqlite::Connection::open(o.cfg.db_path()).unwrap();
    offsite::record_upload(&mut conn, &short).unwrap();
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    assert_eq!(recorded(&o.cfg).len(), 4, "both nights' receipts and both old ones are kept");
    let answer = health::snapshot_db(&conn, 0, &o.cfg.offsite).unwrap();
    assert_eq!(answer["offsite"]["last_failure"], "an older offsite copy is missing or short");
}

#[tokio::test]
async fn a_retry_never_replaces_a_completed_object() {
    // Astra R8-6: the same snapshot uploaded again gets a key of its own, so the first completed
    // object and its receipt stay valid whatever happens to the second attempt.
    let o = owner("retry").await;
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    let first = recorded(&o.cfg)[0].clone();
    // The second attempt fails at completion: it must not touch the first object.
    o.stand.fail_complete_once("AccessDenied");
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    assert_eq!(recorded(&o.cfg), vec![first.clone()], "the failed attempt records nothing");
    // A third attempt succeeds under yet another key.
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    let receipts = recorded(&o.cfg);
    assert_eq!(receipts.len(), 2);
    assert_ne!(receipts[0].object, first.object, "every attempt has a key of its own");
    assert_eq!(receipts[1], first);
    assert_eq!(sha256_hex(&o.stand.object(&first.object).unwrap()), first.sha256, "the first object is intact");
    let work = o.dir.0.join("work");
    std::fs::create_dir(&work).unwrap();
    let verdict = offsite::check(&o.cfg, &o.identity, &first, &work).await.unwrap();
    assert!(verdict.ok, "the first receipt still verifies: {:?}", verdict.lines);
}

#[tokio::test]
async fn the_owners_restore_round_trips_through_the_ordinary_restore() {
    let o = owner("restore").await;
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    let receipt = recorded(&o.cfg)[0].clone();
    let parent = o.dir.0.join("restores");
    let into = parent.join("data");
    let verdict = offsite::restore(&o.cfg, &o.identity, &receipt, &into).await.unwrap();
    assert!(verdict.ok, "{}: {:?}", verdict.paragraph(), verdict.lines);
    // A data directory, as `chorus-server restore` publishes it: the epoch bumped, the window open.
    let restored = rusqlite::Connection::open(into.join("chorus.db")).unwrap();
    let source = rusqlite::Connection::open(o.snapshot.join("chorus.db")).unwrap();
    let epoch = |conn: &rusqlite::Connection| db::meta(conn, "epoch").unwrap().and_then(|e| e.parse::<u64>().ok());
    assert_eq!(epoch(&restored), epoch(&source).or(Some(1)).map(|e| e + 1));
    assert_eq!(db::meta(&restored, "restore_open").unwrap().as_deref(), Some("1"));
    let ops =
        |conn: &rusqlite::Connection| conn.query_row("SELECT count(*) FROM op", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(ops(&restored), ops(&source));
    assert!(scratch_left_in(&parent).is_empty(), "nothing of the run's own is left: {:?}", scratch_left_in(&parent));

    // The destination must be new, and must not climb; neither reaches storage.
    let requests = o.stand.requests();
    assert!(offsite::restore(&o.cfg, &o.identity, &receipt, &into).await.is_err(), "an existing destination");
    let climbing = parent.join("..").join("elsewhere");
    assert!(offsite::restore(&o.cfg, &o.identity, &receipt, &climbing).await.is_err(), "a `..` component");
    assert_eq!(o.stand.requests(), requests, "refused before any request");
}

#[tokio::test]
async fn the_monthly_check_runs_the_restore_checks_and_publishes_nothing() {
    let o = owner("check").await;
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    let receipt = recorded(&o.cfg)[0].clone();
    let work = o.dir.0.join("work");
    std::fs::create_dir(&work).unwrap();
    let verdict = offsite::check(&o.cfg, &o.identity, &receipt, &work).await.unwrap();
    assert!(verdict.ok, "{:?}", verdict.lines);
    assert!(verdict.lines.iter().any(|line| line.contains("nothing was published")), "{:?}", verdict.lines);
    assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0, "a check leaves nothing behind");

    // A receipt whose digest differs: nothing is decrypted, and the work directory stays empty.
    let wrong = Receipt { sha256: "0".repeat(64), ..receipt.clone() };
    let verdict = offsite::check(&o.cfg, &o.identity, &wrong, &work).await.unwrap();
    assert!(!verdict.ok);
    assert!(verdict.lines.iter().any(|line| line.contains("nothing was decrypted")), "{:?}", verdict.lines);
    assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);

    // An object the lifecycle rule expired fails the check rather than verifying anything else.
    assert!(o.stand.remove(&receipt.object));
    let verdict = offsite::check(&o.cfg, &o.identity, &receipt, &work).await.unwrap();
    assert!(!verdict.ok, "a removed object fails");
}

#[tokio::test]
async fn a_restore_for_one_receipt_refuses_another_genuine_backup() {
    // Astra R8-1: two genuine backups for the same owner. Storage serving the second at the first
    // one's key (or a consistent replacement of everything it holds) cannot pass the first receipt.
    let o = owner("substitute").await;
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    let later = backup::create(&o.cfg, None).unwrap();
    offsite::run_nightly(&o.cfg, &later).await;
    let receipts = recorded(&o.cfg);
    let (second, first) = (&receipts[0], &receipts[1]);
    o.stand.put_raw(&first.object, &o.stand.object(&second.object).unwrap());
    let into = o.dir.0.join("restored");
    let verdict = offsite::restore(&o.cfg, &o.identity, first, &into).await.unwrap();
    assert!(!verdict.ok, "another backup is not the one the receipt names");
    assert!(verdict.lines.iter().any(|line| line.contains("receipt")), "{:?}", verdict.lines);
    assert!(into.symlink_metadata().is_err(), "the destination stays absent");
    assert!(scratch_left_in(&o.dir.0).is_empty());
}

#[tokio::test]
async fn the_download_stops_at_the_receipts_byte_count() {
    // Astra R8-2: the receipt, not storage, sets the disk budget.
    let o = owner("budget").await;
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    let receipt = recorded(&o.cfg)[0].clone();
    let mut grown = o.stand.object(&receipt.object).unwrap();
    grown.extend(std::iter::repeat_n(0u8, 4 * 1024 * 1024));
    o.stand.put_raw(&receipt.object, &grown);
    let into = o.dir.0.join("restored");
    let verdict = offsite::restore(&o.cfg, &o.identity, &receipt, &into).await.unwrap();
    assert!(!verdict.ok);
    assert!(verdict.lines.iter().any(|line| line.contains("larger than the receipt")), "{:?}", verdict.lines);
    // A small budget from the receipt itself.
    let small = Receipt { bytes: 1000, ..receipt.clone() };
    let verdict = offsite::restore(&o.cfg, &o.identity, &small, &into).await.unwrap();
    assert!(!verdict.ok);
    assert!(into.symlink_metadata().is_err());
    assert!(scratch_left_in(&o.dir.0).is_empty());
}

#[tokio::test]
async fn an_archive_with_an_unlisted_blob_is_refused_before_publication() {
    // Astra R8-2: the unpacked inventory must match the snapshot's manifest.
    let o = owner("extra-blob").await;
    let set = set::Set::open(&o.snapshot).unwrap();
    let mut tar = Vec::new();
    set::write_tar(&set, &mut tar).unwrap();
    tar.truncate(tar.len() - 1024);
    let extra = b"an attachment nobody listed";
    let hash = sha256_hex(extra);
    tar.extend_from_slice(&hostile_tar_for(&[(
        &format!("blobs/{}/{}/{hash}", &hash[..2], &hash[2..4]),
        extra.to_vec(),
    )]));
    let receipt = put_encrypted(&o, "chorus/server/2026-11-22-extra-0.age", &tar);
    let into = o.dir.0.join("restored");
    let verdict = offsite::restore(&o.cfg, &o.identity, &receipt, &into).await.unwrap();
    assert!(!verdict.ok);
    assert!(verdict.lines.iter().any(|line| line.contains("differ from its snapshot manifest")), "{:?}", verdict.lines);
    assert!(into.symlink_metadata().is_err());
    assert!(scratch_left_in(&o.dir.0).is_empty());
}

#[tokio::test]
async fn a_snapshot_that_does_not_verify_is_refused_by_the_ordinary_restore() {
    // A changed blob inside an archive that matches its receipt: the ordinary restore's digests
    // catch it, so nothing D7-specific has to.
    let o = owner("inner-verify").await;
    let blob = b"an attachment";
    let hash = sha256_hex(blob);
    let conn = rusqlite::Connection::open(o.cfg.db_path()).unwrap();
    conn.execute(
        "INSERT INTO blob (hash, size, mime, stored_at, uploaded_by, received, is_complete) VALUES (?1, ?2, 'text/plain', 0, 'x', ?2, 1)",
        params![hash, blob.len() as i64],
    )
    .unwrap();
    drop(conn);
    let pool = o.cfg.blob_dir().join(&hash[..2]).join(&hash[2..4]);
    std::fs::create_dir_all(&pool).unwrap();
    std::fs::write(pool.join(&hash), blob).unwrap();
    let snapshot = backup::create(&o.cfg, None).unwrap();
    let set = set::Set::open(&snapshot).unwrap();
    let mut tar = Vec::new();
    set::write_tar(&set, &mut tar).unwrap();
    // flip one byte of the blob's data inside the tar
    let at = tar.windows(blob.len()).position(|window| window == blob).unwrap();
    tar[at] ^= 1;
    let receipt = put_encrypted(&o, "chorus/server/2026-11-22-inner-0.age", &tar);
    let into = o.dir.0.join("restored");
    let verdict = offsite::restore(&o.cfg, &o.identity, &receipt, &into).await.unwrap();
    assert!(!verdict.ok);
    assert!(verdict.lines.iter().any(|line| line.contains("blob mismatch")), "{:?}", verdict.lines);
    assert!(into.symlink_metadata().is_err());
}

#[tokio::test]
async fn a_corrupted_final_age_chunk_fails_before_publication() {
    let o = owner("age-tail").await;
    let set = set::Set::open(&o.snapshot).unwrap();
    let recipient = crypto::recipient(&o.cfg.offsite.recipient).unwrap();
    // intact files and tar terminator, then another full 64 KiB age chunk of zero padding
    let mut ciphertext = Vec::new();
    crypto::encrypt(&recipient, &mut ciphertext, |out| {
        set::write_tar(&set, out)?;
        out.write_all(&vec![0u8; 64 * 1024])?;
        Ok(())
    })
    .unwrap();
    let last = ciphertext.len() - 1;
    ciphertext[last] ^= 0xff;
    let key = "chorus/server/2026-11-22-tail-0.age";
    o.stand.put_raw(key, &ciphertext);
    let receipt = Receipt {
        object: key.into(),
        bytes: ciphertext.len() as u64,
        sha256: sha256_hex(&ciphertext),
        uploaded_at_ms: 0,
    };
    let into = o.dir.0.join("restored");
    let verdict = offsite::restore(&o.cfg, &o.identity, &receipt, &into).await.unwrap();
    assert!(!verdict.ok, "age authenticates the final chunk before anything is published");
    assert!(into.symlink_metadata().is_err());
}

#[tokio::test]
async fn a_wrong_identity_or_a_malformed_receipt_leaves_nothing_behind() {
    let o = owner("wrong-key").await;
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    let receipt = recorded(&o.cfg)[0].clone();
    let other = o.dir.0.join("other.key");
    offsite::keygen(&other).unwrap();
    let into = o.dir.0.join("restored");
    let verdict = offsite::restore(&o.cfg, &other, &receipt, &into).await.unwrap();
    assert!(!verdict.ok);
    assert!(into.symlink_metadata().is_err());
    assert!(scratch_left_in(&o.dir.0).is_empty());

    // A receipt typed in wrong is refused before any request.
    let requests = o.stand.requests();
    for bad in [
        Receipt { object: "chorus/x.json".into(), ..receipt.clone() },
        Receipt { sha256: receipt.sha256.to_uppercase(), ..receipt.clone() },
        Receipt { bytes: 0, ..receipt.clone() },
    ] {
        assert!(offsite::restore(&o.cfg, &o.identity, &bad, &into).await.is_err(), "{bad:?}");
    }
    assert_eq!(o.stand.requests(), requests);
}

#[tokio::test]
async fn storage_values_do_not_escape_a_failed_fetch() {
    let o = owner("storage-values").await;
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    let receipt = recorded(&o.cfg)[0].clone();
    let marker = "synthetic-storage-marker-5e1a";
    o.stand.echo_next_error(&format!("<Error><Code>{marker}</Code><Message>{marker}</Message></Error>"));
    o.stand.remove(&receipt.object);
    let verdict = offsite::restore(&o.cfg, &o.identity, &receipt, &o.dir.0.join("restored")).await.unwrap();
    assert!(!verdict.ok);
    let text = format!("{} {:?}", verdict.paragraph(), verdict.lines);
    assert!(!text.contains(marker), "a storage value reached the verdict: {text}");
}

#[tokio::test]
async fn the_restore_keeps_plaintext_private_under_a_readable_parent() {
    let o = owner("private").await;
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    let receipt = recorded(&o.cfg)[0].clone();
    let parent = test_dir("private-readable-parent");
    #[cfg(windows)]
    {
        use windows_permissions::constants::{SeObjectType, SecurityInformation};
        use windows_permissions::wrappers::SetNamedSecurityInfo;
        use windows_permissions::{LocalBox, SecurityDescriptor};
        use winsafe::{HACCESSTOKEN, TokenInfo, co};

        let token = HACCESSTOKEN::GetCurrentThreadEffectiveToken();
        let TokenInfo::User(user) = token.GetTokenInformation(co::TOKEN_INFORMATION_CLASS::User).unwrap() else {
            panic!("no user sid");
        };
        let sid = winsafe::ConvertSidToStringSid(user.User.Sid().unwrap()).unwrap();
        let acl = format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FR;;;AU)").parse::<LocalBox<SecurityDescriptor>>().unwrap();
        SetNamedSecurityInfo(
            parent.0.as_os_str(),
            SeObjectType::SE_FILE_OBJECT,
            SecurityInformation::Dacl | SecurityInformation::ProtectedDacl,
            None,
            None,
            acl.dacl(),
            None,
        )
        .unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&parent.0, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let into = parent.0.join("data");
    let verdict = offsite::restore(&o.cfg, &o.identity, &receipt, &into).await.unwrap();
    assert!(verdict.ok, "{:?}", verdict.lines);
    #[cfg(windows)]
    {
        use windows_permissions::constants::{AccessRights, SeObjectType, SecurityInformation};
        use windows_permissions::wrappers::GetNamedSecurityInfo;
        use windows_permissions::{LocalBox, Sid, Trustee};
        let readable_by_au = |path: &std::path::Path| {
            let sid: LocalBox<Sid> = "AU".parse().unwrap();
            let trustees: Trustee = sid.as_ref().into();
            let sd = GetNamedSecurityInfo(path.as_os_str(), SeObjectType::SE_FILE_OBJECT, SecurityInformation::Dacl)
                .unwrap();
            sd.dacl().unwrap().effective_rights(&trustees).unwrap().contains(AccessRights::Bit0)
        };
        assert!(readable_by_au(&parent.0));
        assert!(!readable_by_au(&into));
        assert!(!readable_by_au(&into.join("chorus.db")));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(std::fs::symlink_metadata(&into).unwrap().mode() & 0o777, 0o700);
        assert_eq!(std::fs::symlink_metadata(into.join("chorus.db")).unwrap().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn an_unconfigured_server_skips_quietly() {
    let dir = test_dir("unconfigured");
    let mut cfg = seeded(&dir.0);
    cfg.offsite = Offsite::default();
    let snapshot = backup::create(&cfg, None).unwrap();
    offsite::run_nightly(&cfg, &snapshot).await;
    assert!(recorded(&cfg).is_empty());
    let conn = rusqlite::Connection::open(cfg.db_path()).unwrap();
    let answer = health::snapshot_db(&conn, 0, &cfg.offsite).unwrap();
    assert_eq!(answer["offsite"]["configured"], false);
    assert_eq!(answer["offsite"]["last_failure_at"], serde_json::Value::Null, "skipping is not a failure");
    let receipt = Receipt { object: "chorus/a.age".into(), bytes: 1, sha256: "a".repeat(64), uploaded_at_ms: 0 };
    assert!(offsite::check(&cfg, &dir.0.join("none.key"), &receipt, &dir.0).await.is_err());
}

#[tokio::test]
async fn health_never_echoes_a_pasted_identity_or_endpoint_secrets() {
    // A configured-but-wrong server must not turn the health answer into a way to read the owner's
    // private key or a URL's userinfo/query: the recipient is echoed only when it parses as an
    // age1 public key, and the endpoint never.
    let dir = test_dir("health-secrets");
    let mut cfg = seeded(&dir.0);
    let pasted = "AGE-SECRET-KEY-1QQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQ";
    cfg.offsite.endpoint = "https://user:endpoint-secret-77@storage.example/prefix?token=query-secret-88".into();
    cfg.offsite.bucket = "bucket".into();
    cfg.offsite.recipient = pasted.into();
    let conn = rusqlite::Connection::open(cfg.db_path()).unwrap();
    let answer = health::snapshot_db(&conn, 0, &cfg.offsite).unwrap()["offsite"].clone();
    let text = answer.to_string();
    for secret in ["endpoint-secret-77", "query-secret-88", pasted] {
        assert!(!text.contains(secret), "the health answer echoed {secret}: {text}");
    }
    assert_eq!(answer["configured"], true, "still reported as configured (it is), without the values");
    assert_eq!(answer["recipient"], serde_json::Value::Null, "an unparseable recipient is not echoed");
    assert!(answer.get("endpoint").is_none(), "the endpoint is only used for routing");
}

#[tokio::test]
async fn an_echoed_secret_and_session_token_reach_no_error_record_or_health() {
    let mut o = owner("echo").await;
    // temporary credentials whose secret and token the service will echo back
    let secret = "echoed-secret-91b3";
    let token = "echoed-token-4f2c";
    let file = o.dir.0.join("bad-credentials");
    write_credentials(&file, &format!("{ACCESS_KEY}\n{secret}\n{token}\n"));
    o.cfg.offsite.credentials_file = file.to_string_lossy().into_owned();
    o.stand.echo_next_error(&format!("the secret {secret} and the token {token} are wrong"));
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    let conn = rusqlite::Connection::open(o.cfg.db_path()).unwrap();
    let meta: Vec<String> = conn
        .prepare("SELECT value FROM server_meta WHERE key LIKE 'offsite%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let answer = health::snapshot_db(&conn, 0, &o.cfg.offsite).unwrap();
    assert!(answer["offsite"]["last_failure_at"].as_i64().is_some(), "a failure is recorded");
    let all = format!("{meta:?}\n{answer}");
    assert!(!all.contains(secret), "the secret leaked: {all}");
    assert!(!all.contains(token), "the session token leaked: {all}");
}

#[tokio::test]
async fn parts_are_hashed_and_the_receipt_recorded_on_blocking_threads() {
    let o = owner("off-worker").await;
    // The counters are process-wide and other offsite tests run beside this one, so count the
    // delta: it can only grow, and a rise of at least one per part is the claim.
    let hashes_before = offsite::hash_jobs();
    let uploaded = offsite::upload(&o.cfg, &o.snapshot).await.unwrap();
    assert!(
        offsite::hash_jobs() - hashes_before >= uploaded.parts,
        "each of the {} parts is hashed off the async worker",
        uploaded.parts
    );
    let jobs_before = offsite::blocking_jobs();
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    // the credential read and the receipt write
    assert!(offsite::blocking_jobs() >= jobs_before + 2, "{}", offsite::blocking_jobs() - jobs_before);
    assert_eq!(recorded(&o.cfg).len(), 1);
}

#[tokio::test]
async fn an_oversized_local_manifest_cannot_upload_or_record_a_receipt() {
    let o = owner("oversized-manifest").await;
    let manifest = std::fs::OpenOptions::new().write(true).open(o.snapshot.join("manifest.json")).unwrap();
    manifest.set_len(64 * 1024 * 1024 + 1).unwrap();
    drop(manifest);
    assert!(offsite::upload(&o.cfg, &o.snapshot).await.is_err());
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    assert!(recorded(&o.cfg).is_empty(), "no receipt for a set the restore would refuse");
    assert!(o.stand.keys().is_empty(), "and no object");
}

#[tokio::test]
async fn an_unreadable_receipt_record_is_kept_and_the_night_counts_as_failed() {
    let o = owner("unreadable-receipts").await;
    let conn = rusqlite::Connection::open(o.cfg.db_path()).unwrap();
    db::set_meta(&conn, "offsite_receipts", "not json").unwrap();
    offsite::run_nightly(&o.cfg, &o.snapshot).await;
    assert_eq!(db::meta(&conn, "offsite_receipts").unwrap().as_deref(), Some("not json"), "never overwritten");
    let answer = health::snapshot_db(&conn, 0, &o.cfg.offsite).unwrap();
    assert_eq!(answer["offsite"]["receipts_readable"], false);
    assert!(answer["offsite"]["last_failure_at"].as_i64().is_some(), "an upload without a receipt is a failure");
}

/// A listener serving one object in small pieces with pauses between them.
async fn slow_object_listener(object: Vec<u8>, chunk: usize, gap_ms: u64) -> String {
    let object = std::sync::Arc::new(object);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let object = object.clone();
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut seen = Vec::new();
                let mut byte = [0u8; 1024];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut byte).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&byte[..n]),
                    }
                }
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", object.len());
                let _ = socket.write_all(head.as_bytes()).await;
                for piece in object.chunks(chunk.max(1)) {
                    if socket.write_all(piece).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(gap_ms)).await;
                }
            });
        }
    });
    base
}

#[tokio::test]
async fn a_progressing_read_finishes_and_a_trickling_one_is_cut() {
    // Through the owner's check: the object arrives in small pieces with pauses. A short progress
    // window (the seam) stands in for the production minute.
    use std::time::Duration;
    let o = owner("progress").await;
    let set = set::Set::open(&o.snapshot).unwrap();
    let mut tar = Vec::new();
    set::write_tar(&set, &mut tar).unwrap();
    let recipient = crypto::recipient(&o.cfg.offsite.recipient).unwrap();
    let mut object = Vec::new();
    crypto::encrypt(&recipient, &mut object, |out| out.write_all(&tar).map_err(Into::into)).unwrap();
    let receipt = Receipt {
        object: "chorus/server/2026-11-20-0badf00d-0.age".into(),
        bytes: object.len() as u64,
        sha256: sha256_hex(&object),
        uploaded_at_ms: 0,
    };
    let policy = offsite::ProgressPolicy { window: Duration::from_millis(120), min_bytes: 8 };
    let work = o.dir.0.join("work");
    std::fs::create_dir(&work).unwrap();

    // slow but progressing passes (a few KiB every 20 ms)
    let mut cfg = o.cfg.clone();
    cfg.offsite.endpoint = slow_object_listener(object.clone(), 8 * 1024, 20).await;
    let verdict = offsite::check_with_policy(&cfg, &o.identity, &receipt, &work, policy).await.unwrap();
    assert!(verdict.ok, "{:?}", verdict.lines);

    // one byte every 60 ms is under 8 bytes per 120 ms window: cut off with a progress error
    cfg.offsite.endpoint = slow_object_listener(object.clone(), 1, 60).await;
    let verdict = offsite::check_with_policy(&cfg, &o.identity, &receipt, &work, policy).await.unwrap();
    assert!(!verdict.ok);
    assert!(verdict.lines.iter().any(|line| line.contains("making progress")), "{:?}", verdict.lines);
    assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);
}

/// Astra R2-10: a snapshot that cannot fit one object (10,000 parts) fails before anything is sent,
/// and the night is recorded as a failed upload - the same alarm - so the local snapshots and the
/// offsite copies never diverge silently. The 100 GiB attachment exists only in the manifest and the
/// database: nothing that size is written.
#[tokio::test]
async fn a_snapshot_too_large_for_one_object_fails_before_sending_and_is_recorded() {
    let stand = StandIn::start().await;
    let dir = test_dir("too-large");
    let mut cfg = seeded(&dir.0);
    let (_, public) = crypto::keygen();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = cfg.backup_dir().join("chorus-20261119-000000-0badf00d");
    std::fs::create_dir_all(&snapshot).unwrap();
    let huge = "cc".repeat(32);
    let size: u64 = 100 * 1024 * 1024 * 1024;
    let database = rusqlite::Connection::open(snapshot.join("chorus.db")).unwrap();
    database
        .execute_batch(
            "CREATE TABLE blob (hash TEXT UNIQUE, size INTEGER, is_complete INTEGER);
             CREATE TABLE server_meta (key TEXT PRIMARY KEY, value TEXT)",
        )
        .unwrap();
    database.execute("INSERT INTO blob VALUES (?1, ?2, 1)", rusqlite::params![huge, size as i64]).unwrap();
    drop(database);
    let database_sha256 = sha256_hex(&std::fs::read(snapshot.join("chorus.db")).unwrap());
    std::fs::write(
        snapshot.join("manifest.json"),
        format!(
            "{{\"format\":1,\"created_at_ms\":0,\"database_sha256\":\"{database_sha256}\",\"blobs\":[\
             {{\"hash\":\"{huge}\",\"size\":{size}}}]}}"
        ),
    )
    .unwrap();
    let error = format!("{:#}", offsite::upload(&cfg, &snapshot).await.unwrap_err());
    assert!(error.contains("larger than one offsite object"), "{error}");
    assert_eq!(stand.requests(), 0, "nothing was sent");
    offsite::run_nightly(&cfg, &snapshot).await;
    assert_eq!(stand.requests(), 0);
    let conn = rusqlite::Connection::open(cfg.db_path()).unwrap();
    let answer = health::snapshot_db(&conn, 0, &cfg.offsite).unwrap();
    assert_eq!(answer["offsite"]["last_failure"], "an offsite upload failed", "{answer}");
}
