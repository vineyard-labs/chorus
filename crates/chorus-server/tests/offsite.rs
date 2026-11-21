//! The offsite S3 client against the in-process stand-in (D-165): multipart upload and read-back,
//! abort, a retried part, and a wrong secret. Nothing here talks to a real bucket.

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
    // Listing, and "newest" by name: an object counts only once its manifest is beside it.
    assert!(s3.newest("chorus/").await.unwrap().is_none(), "no manifest yet");
    s3.put_object("chorus/server-1/20261117-0a0b0c0d.json", b"{}".to_vec(), "application/json").await.unwrap();
    let listed = s3.list("chorus/").await.unwrap();
    assert_eq!(listed.len(), 2);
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
fn the_object_path_is_path_style_or_virtual_host() {
    let mut offsite = config("https://s3.example:9443");
    offsite.path_style = true;
    let s3 = client(&offsite, SECRET);
    assert_eq!(s3.object_path("chorus/a b.age"), "/chorus-test/chorus/a b.age");
    offsite.path_style = false;
    let s3 = client(&offsite, SECRET);
    assert_eq!(s3.object_path("chorus/a.age"), "/chorus/a.age");
}

// ─── step 3: the nightly upload, the memory bound, the monthly check ─────────

use std::path::Path as TestPath;

use chorus_server::config::Config;
use chorus_server::offsite::{self, Manifest, crypto, set};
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

#[tokio::test]
async fn a_nightly_upload_decrypts_to_exactly_the_backup_set() {
    let stand = StandIn::start().await;
    let (secret, public) = crypto::keygen();
    let dir = test_dir("upload");
    let mut cfg = seeded(&dir.0);
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();

    let uploaded = offsite::upload(&cfg, &snapshot).await.unwrap();
    assert!(uploaded.object.starts_with("chorus/"), "{}", uploaded.object);
    assert!(uploaded.object.ends_with(".age"));
    assert_eq!(uploaded.manifest.recipient, public);
    assert_eq!(uploaded.manifest.server_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(uploaded.manifest.schema_version as usize, db::MIGRATIONS.len());
    assert_eq!(uploaded.manifest.max_seq, 3);
    assert_eq!(uploaded.manifest.op_count, 3);
    assert_eq!(
        uploaded.manifest.backup_id,
        snapshot.file_name().unwrap().to_string_lossy().rsplit('-').next().unwrap()
    );

    let ciphertext = stand.object(&uploaded.object).unwrap();
    assert_eq!(ciphertext.len() as u64, uploaded.manifest.ciphertext_bytes);
    assert_eq!(
        uploaded.manifest.parts,
        (uploaded.manifest.ciphertext_bytes as usize).div_ceil(cfg.offsite.part_size()),
        "the object is split at the configured part size"
    );
    assert!(uploaded.max_buffered <= cfg.offsite.part_size());

    // The manifest object beside it is the same document.
    let stored = Manifest::from_json(&stand.object(&uploaded.manifest_object).unwrap()).unwrap();
    assert_eq!(stored, uploaded.manifest);
    assert_eq!(uploaded.manifest.ciphertext_sha256, chorus_server::offsite::s3::sha256_hex(&ciphertext));

    // With the owner's identity it decrypts to a tar of the very files that were backed up.
    let identity = crypto::identity(&secret).unwrap();
    let mut plain = Vec::new();
    crypto::decrypt(&identity, &mut &ciphertext[..], &mut plain).unwrap();
    let into = dir.0.join("unpacked");
    let names = set::read_tar(&plain[..], &into).unwrap();
    assert!(names.contains(&"snapshot/chorus.db".to_string()));
    assert!(names.contains(&"snapshot/manifest.json".to_string()));
    assert_eq!(
        std::fs::read(into.join("snapshot/chorus.db")).unwrap(),
        std::fs::read(snapshot.join("chorus.db")).unwrap(),
        "the restored database is byte for byte the snapshot's"
    );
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
    assert_eq!(uploaded.manifest.parts, (uploaded.manifest.ciphertext_bytes as usize).div_ceil(part));
    assert!(uploaded.manifest.ciphertext_bytes >= size, "the ciphertext carries the 200 MB blob");
    assert_eq!(uploaded.manifest.blob_bytes, size);
    assert_eq!(stand.object_size(&uploaded.object), Some(uploaded.manifest.ciphertext_bytes));
    assert_eq!(uploaded.manifest.ciphertext_sha256, object_sha256(&stand, &uploaded.object));
    // The object is a coherent age stream of exactly the tar that was written: it decrypts (age
    // authenticates every chunk) to the same bytes as a fresh tar of the same set.
    let identity = crypto::identity(&secret).unwrap();
    let mut reader = crypto::decrypt_reader(&identity, Box::new(stand.object_file(&uploaded.object).unwrap())).unwrap();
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
    assert_eq!(plain_len, uploaded.manifest.tar_bytes, "the object decrypts to the tar's length");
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
    // never a second list of paths. The blobs are empty files, so the set is about 51 MB of tar and
    // the run is short; what is asserted is memory, parts and the byte-for-byte object.
    let stand = StandIn::start().await;
    let (secret, public) = crypto::keygen();
    let dir = test_dir("blobs-100k");
    let mut cfg = seeded(&dir.0);
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let pool = cfg.backup_dir().join("blobs");
    let snapshot = cfg.backup_dir().join("chorus-20261118-000000-0badf00d");
    std::fs::create_dir_all(&snapshot).unwrap();
    std::fs::copy(cfg.db_path(), snapshot.join("chorus.db")).unwrap();
    let mut manifest = String::from("{\"format\":1,\"created_at_ms\":0,\"database_sha256\":\"x\",\"blobs\":[");
    for i in 0..100_000u64 {
        // an odd multiplier is a permutation of u64, so the hashes are distinct and spread across
        // the 256 shard directories instead of all landing in one
        let hash = format!("{:064x}", i.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        if i > 0 {
            manifest.push(',');
        }
        manifest.push_str(&format!("{{\"hash\":\"{hash}\",\"size\":0}}"));
        let shard = pool.join(&hash[..2]).join(&hash[2..4]);
        std::fs::create_dir_all(&shard).unwrap();
        std::fs::write(shard.join(&hash), b"").unwrap();
    }
    manifest.push_str("]}");
    std::fs::write(snapshot.join("manifest.json"), &manifest).unwrap();
    drop(manifest); // the test's own copy must not count against the upload's peak

    let part = cfg.offsite.part_size();
    measured_upload_started();
    let uploaded = offsite::upload(&cfg, &snapshot).await.unwrap();
    measured_upload_finished();
    assert!(uploaded.max_buffered <= part, "buffered {} bytes for a {part}-byte part", uploaded.max_buffered);
    assert_eq!(uploaded.manifest.parts, (uploaded.manifest.ciphertext_bytes as usize).div_ceil(part));
    assert_eq!(uploaded.manifest.blob_bytes, 0, "the blobs are empty, and the set counts what it lists");
    assert_eq!(stand.object_size(&uploaded.object), Some(uploaded.manifest.ciphertext_bytes));
    assert_eq!(uploaded.manifest.ciphertext_sha256, object_sha256(&stand, &uploaded.object));
    // Everything that was listed went into the stream: the ciphertext decrypts to the tar's length.
    let identity = crypto::identity(&secret).unwrap();
    let mut reader = crypto::decrypt_reader(&identity, Box::new(stand.object_file(&uploaded.object).unwrap())).unwrap();
    let mut plain_len = 0u64;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut reader, &mut buffer).unwrap();
        if n == 0 {
            break;
        }
        plain_len += n as u64;
    }
    assert_eq!(plain_len, uploaded.manifest.tar_bytes, "the object decrypts to the tar's length");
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
    std::fs::copy(cfg.db_path(), snapshot.join("chorus.db")).unwrap();
    let size = 10u64 * 1024 * 1024;
    let big = "aa".repeat(32);
    let big_path = pool.join(&big[..2]).join(&big[2..4]).join(&big);
    std::fs::create_dir_all(big_path.parent().unwrap()).unwrap();
    std::fs::write(&big_path, vec![7u8; size as usize]).unwrap();
    let missing = "bb".repeat(32);
    std::fs::write(
        snapshot.join("manifest.json"),
        format!(
            "{{\"format\":1,\"created_at_ms\":0,\"database_sha256\":\"x\",\"blobs\":[\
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
async fn the_monthly_check_proves_the_object_is_intact_and_notices_a_changed_one() {
    let stand = StandIn::start().await;
    let (_, public) = crypto::keygen();
    let dir = test_dir("check");
    let mut cfg = seeded(&dir.0);
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    let uploaded = offsite::upload(&cfg, &snapshot).await.unwrap();
    // `upload` alone does not touch the state file; the nightly hook records what it sent, and the
    // check now refuses any object this server did not record uploading.
    let mut state = offsite::State::read(&cfg).unwrap();
    state.success(
        chorus_server::now_ms(),
        offsite::UploadRecord {
            object: uploaded.object.clone(),
            bytes: uploaded.manifest.ciphertext_bytes,
            sha256: uploaded.manifest.ciphertext_sha256.clone(),
            manifest_sha256: uploaded.manifest_sha256.clone(),
        },
    );
    state.write(&cfg).unwrap();

    let found = offsite::check(&cfg, None).await.unwrap();
    assert_eq!(found.object, uploaded.object);
    assert_eq!(found.manifest, uploaded.manifest);
    assert!(found.summary().contains("intact"));

    // A tampered object: its hash no longer matches the manifest.
    let mut tampered = stand.object(&uploaded.object).unwrap();
    let last = tampered.len() - 1;
    tampered[last] ^= 0xff;
    stand.put_raw(&uploaded.object, &tampered);
    let error = offsite::check(&cfg, None).await.unwrap_err();
    assert!(format!("{error:#}").contains("SHA-256"), "{error:#}");

    // A manifest that names a different hash: refused too.
    stand.put_raw(&uploaded.object, &stand.object(&uploaded.object).unwrap());
    let mut manifest = uploaded.manifest.clone();
    manifest.ciphertext_sha256 = "00".repeat(32);
    stand.put_raw(&uploaded.manifest_object, &manifest.to_json().unwrap());
    let error = offsite::check(&cfg, None).await.unwrap_err();
    assert!(format!("{error:#}").contains("SHA-256"), "{error:#}");
}

#[tokio::test]
async fn the_last_run_reaches_metrics_and_health_without_the_secret() {
    let stand = StandIn::start().await;
    let (_, public) = crypto::keygen();
    let dir = test_dir("state");
    let mut cfg = seeded(&dir.0);
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();

    offsite::run_nightly(&cfg, &snapshot).await;
    let state = offsite::State::read(&cfg).unwrap();
    assert!(state.last_success.is_some(), "a successful night is remembered");
    assert!(state.last_failure.is_none());
    let disk = health::snapshot_disk(&cfg).await.unwrap();
    assert_eq!(disk["offsite"]["configured"], true);
    assert!(disk["offsite"]["last_success_at"].as_i64().unwrap() > 0);
    let text = metrics::render(&metrics::Live::default());
    assert!(text.contains("chorus_offsite_last_success_timestamp"), "{text}");
    assert!(text.contains("chorus_offsite_last_failure_timestamp"));

    // A failure (a wrong secret) is recorded, and nothing carries the secret.
    let secret_file = dir.0.join("wrong-credentials");
    write_credentials(&secret_file, &format!("{ACCESS_KEY}\nthis-wrong-secret-91b3\n"));
    cfg.offsite.access_key_env = "CHORUS_TEST_OFFSITE_MISSING_A".into();
    cfg.offsite.secret_key_env = "CHORUS_TEST_OFFSITE_MISSING_B".into();
    cfg.offsite.credentials_file = secret_file.to_string_lossy().into_owned();
    offsite::run_nightly(&cfg, &snapshot).await;
    let state = offsite::State::read(&cfg).unwrap();
    let failure = state.last_failure.unwrap();
    assert!(failure.reason.as_deref().unwrap_or_default().contains("403"), "{failure:?}");
    let disk = health::snapshot_disk(&cfg).await.unwrap().to_string();
    assert!(!disk.contains("this-wrong-secret-91b3"), "the health answer leaked the secret");
    let text = metrics::render(&metrics::Live::default());
    assert!(!text.contains("this-wrong-secret-91b3"));
}

#[tokio::test]
async fn health_never_echoes_a_pasted_identity_or_endpoint_secrets() {
    // A configured-but-wrong server must not turn the health answer into a way to read the owner's
    // private key or a URL's userinfo/query: the recipient is echoed only when it parses as an
    // age1 public key, and the endpoint only in its sanitized form.
    let dir = test_dir("health-secrets");
    let mut cfg = seeded(&dir.0);
    let pasted = "AGE-SECRET-KEY-1QQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQ";
    cfg.offsite.endpoint = "https://user:endpoint-secret-77@storage.example/prefix?token=query-secret-88".into();
    cfg.offsite.bucket = "bucket".into();
    cfg.offsite.recipient = pasted.into();
    let answer = offsite::health(&cfg).await;
    let text = answer.to_string();
    for secret in ["endpoint-secret-77", "query-secret-88", pasted] {
        assert!(!text.contains(secret), "the health answer echoed {secret}: {text}");
    }
    assert_eq!(answer["configured"], true, "still reported as configured (it is), without the values");
    assert_eq!(answer["recipient"], serde_json::Value::Null, "an unparseable recipient is not echoed");
    assert!(answer.get("endpoint").is_none(), "the endpoint is only used for routing");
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
async fn an_unconfigured_server_skips_quietly() {
    let dir = test_dir("unconfigured");
    let mut cfg = seeded(&dir.0);
    cfg.offsite = Offsite::default();
    let snapshot = backup::create(&cfg, None).unwrap();
    offsite::run_nightly(&cfg, &snapshot).await;
    assert!(offsite::State::read(&cfg).unwrap().last_success.is_none());
    assert!(offsite::check(&cfg, None).await.is_err(), "checking without config is an error");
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

// ─── step 4: the owner's restore ─────────────────────────────────────────────

#[tokio::test]
async fn the_owners_restore_round_trips_and_verifies() {
    let stand = StandIn::start().await;
    let dir = test_dir("restore");
    let mut cfg = seeded(&dir.0);
    // the key the owner keeps, made by `chorus-server offsite keygen`
    let identity_file = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity_file).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    let uploaded = offsite::upload(&cfg, &snapshot).await.unwrap();

    let into = dir.0.join("restored");
    let verdict = offsite::restore(&cfg, &identity_file, &into, None).await.unwrap();
    assert!(verdict.ok, "{}", verdict.paragraph());
    assert_eq!(verdict.object, uploaded.object);
    assert!(into.join("snapshot/chorus.db").is_file());
    assert!(into.join("snapshot/manifest.json").is_file());
    assert_eq!(
        std::fs::read(into.join("snapshot/chorus.db")).unwrap(),
        std::fs::read(snapshot.join("chorus.db")).unwrap()
    );
    let conn = rusqlite::Connection::open(into.join("snapshot/chorus.db")).unwrap();
    let ops: i64 = conn.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
    assert_eq!(ops, 3);
    // the temporary ciphertext is gone
    let leftovers = std::fs::read_dir(&dir.0)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("chorus-offsite-"))
        .count();
    assert_eq!(leftovers, 0, "the downloaded ciphertext is deleted");

    // The same restore an explicit object key.
    let by_key = dir.0.join("restored-by-key");
    let verdict = offsite::restore(&cfg, &identity_file, &by_key, Some(&uploaded.object)).await.unwrap();
    assert!(verdict.ok, "{}", verdict.paragraph());
}

#[tokio::test]
async fn a_wrong_identity_and_a_changed_manifest_leave_nothing_behind() {
    let stand = StandIn::start().await;
    let dir = test_dir("restore-bad");
    let mut cfg = seeded(&dir.0);
    let identity_file = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity_file).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    let uploaded = offsite::upload(&cfg, &snapshot).await.unwrap();

    // Another identity cannot open it; the destination is removed, not left half-written.
    let other = dir.0.join("other.key");
    offsite::keygen(&other).unwrap();
    let into = dir.0.join("into-other");
    let verdict = offsite::restore(&cfg, &other, &into, None).await.unwrap();
    assert!(!verdict.ok, "{}", verdict.paragraph());
    assert!(!into.exists(), "a failed restore leaves no directory");

    // A manifest that names a different ciphertext hash is refused before decryption.
    let mut manifest = uploaded.manifest.clone();
    manifest.ciphertext_sha256 = "11".repeat(32);
    stand.put_raw(&uploaded.manifest_object, &manifest.to_json().unwrap());
    let into = dir.0.join("into-hash");
    let verdict = offsite::restore(&cfg, &identity_file, &into, None).await.unwrap();
    assert!(!verdict.ok, "{}", verdict.paragraph());
    assert!(!into.exists());
    assert!(verdict.lines.iter().any(|l| l.contains("does not match")), "{:?}", verdict.lines);

    // An existing destination is refused, and the server's own data directory is never a target.
    let existing = dir.0.join("existing");
    std::fs::create_dir_all(&existing).unwrap();
    let error = offsite::restore(&cfg, &identity_file, &existing, None).await.unwrap_err();
    assert!(format!("{error:#}").contains("already exists"), "{error:#}");
    let inside = cfg.server.data_dir.join("sneaky");
    let error = offsite::restore(&cfg, &identity_file, &inside, None).await.unwrap_err();
    assert!(format!("{error:#}").contains("data directory"), "{error:#}");
}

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

// ─── restore writes only what it unpacked, inside a directory it made ────────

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

fn hostile_tar(name: &str) -> Vec<u8> {
    let mut tar = Vec::new();
    tar.extend_from_slice(&raw_header(name, 7));
    tar.extend_from_slice(b"payload");
    tar.extend_from_slice(&[0u8; 512 - 7]);
    tar.extend_from_slice(&[0u8; 1024]);
    tar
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

/// Put an age-encrypted arbitrary tar in the bucket with a manifest that describes it honestly.
fn put_crafted(stand: &StandIn, recipient: &str, ciphertext: &[u8], key: &str, manifest: &Manifest) {
    assert_eq!(crypto::recipient(recipient).unwrap().to_string(), recipient);
    stand.put_raw(key, ciphertext);
    stand.put_raw(&format!("{}.json", &key[..key.len() - 4]), &manifest.to_json().unwrap());
}

fn crafted_manifest(key: &str, recipient: &str, ciphertext: &[u8]) -> Manifest {
    Manifest {
        format: 1,
        backup_id: "0badf00d".into(),
        server_id: "server".into(),
        created_at_ms: chorus_server::now_ms(),
        recipient: recipient.to_string(),
        database_bytes: 0,
        blob_bytes: 0,
        tar_bytes: ciphertext.len() as u64,
        ciphertext_bytes: ciphertext.len() as u64,
        ciphertext_sha256: chorus_server::offsite::s3::sha256_hex(ciphertext),
        schema_version: 1,
        epoch: 1,
        max_seq: 0,
        op_count: 0,
        server_version: "test".into(),
        parts: 1,
        uploaded_at_ms: chorus_server::now_ms(),
        object: key.to_string(),
    }
}

#[tokio::test]
async fn a_crafted_archive_cannot_write_outside_the_restore_directory() {
    let stand = StandIn::start().await;
    let dir = test_dir("crafted");
    let mut cfg = seeded(&dir.0);
    let identity_file = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity_file).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);

    for name in ["../outside.txt", "..\\outside.txt", "C:\\outside.txt", "/absolute.txt"] {
        let tar = hostile_tar(name);
        let mut ciphertext = Vec::new();
        let recipient = crypto::recipient(&public).unwrap();
        crypto::encrypt(&recipient, &mut ciphertext, |out| {
            out.write_all(&tar)?;
            Ok(())
        })
        .unwrap();
        let key = format!("chorus/server/{}-0badf00d.age", rand::random::<u32>());
        let manifest = crafted_manifest(&key, &public, &ciphertext);
        put_crafted(&stand, &public, &ciphertext, &key, &manifest);

        // a file beside the destination that a traversal would overwrite
        let sentinel = dir.0.join("outside.txt");
        std::fs::write(&sentinel, b"untouched").unwrap();
        let into = dir.0.join(format!("restore-{:08x}", rand::random::<u32>()));
        let verdict = offsite::restore(&cfg, &identity_file, &into, Some(&key)).await.unwrap();
        assert!(!verdict.ok, "{name}: {}", verdict.paragraph());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"untouched", "{name}");
        assert!(!into.exists(), "{name}: the target must not be created");
        let leftovers = std::fs::read_dir(&dir.0)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("chorus-offsite-"))
            .count();
        assert_eq!(leftovers, 0, "{name}: staging and download are cleaned up");
    }
}

#[tokio::test]
async fn a_restore_destination_that_appears_mid_restore_is_refused_and_left_alone() {
    // The target must still be absent when the unpacking is done: a directory that appeared while
    // the restore ran (another process, a person) is never merged into. The test waits for the
    // staging directory (so the window is the whole unpacking, not a guess), and fails loudly if it
    // could not create the target in time instead of passing without exercising the check. The only
    // residual race is a directory created in the instant between the target check and the rename;
    // its contents are never merged (only an empty directory could be replaced).
    let stand = StandIn::start().await;
    let dir = test_dir("restore-appears");
    let mut cfg = seeded(&dir.0);
    let identity_file = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity_file).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    // A blob big enough that unpacking takes long enough to create the target inside that window.
    let size = 24u64 * 1024 * 1024;
    let hash = {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        let staging = dir.0.join("staging.bin");
        let mut file = std::fs::File::create(&staging).unwrap();
        let chunk: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
        for _ in 0..24 {
            std::io::Write::write_all(&mut file, &chunk).unwrap();
            hasher.update(&chunk);
        }
        drop(file);
        let hash: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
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
    assert_eq!(hash.len(), 64);
    let snapshot = backup::create(&cfg, None).unwrap();
    offsite::upload(&cfg, &snapshot).await.unwrap();

    let into = dir.0.join("appeared");
    let watcher = {
        let into = into.clone();
        let parent = dir.0.clone();
        std::thread::spawn(move || -> bool {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
            while std::time::Instant::now() < deadline {
                // the restore unpacks into `<scratch>/tree`; its appearance is the signal
                let unpacking = std::fs::read_dir(&parent).is_ok_and(|entries| {
                    entries.flatten().any(|entry| {
                        let name = entry.file_name().to_string_lossy().to_string();
                        name.starts_with("chorus-offsite-") && entry.path().join("tree").is_dir()
                    })
                });
                if unpacking {
                    std::fs::create_dir_all(&into).unwrap();
                    std::fs::write(into.join("keep.txt"), b"keep").unwrap();
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            false
        })
    };
    let verdict = offsite::restore(&cfg, &identity_file, &into, None).await.unwrap();
    assert!(watcher.join().unwrap(), "the test could not create the target while the restore unpacked");
    assert!(!verdict.ok, "{}", verdict.paragraph());
    assert!(
        verdict.lines.iter().any(|line| line.contains("appeared while restoring")),
        "the refusal names the reason: {:?}",
        verdict.lines
    );
    assert_eq!(
        std::fs::read(into.join("keep.txt")).unwrap(),
        b"keep",
        "the destination this restore did not create is left exactly as it was"
    );
    let leftovers = std::fs::read_dir(&dir.0)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("chorus-offsite-"))
        .count();
    assert_eq!(leftovers, 0, "its own staging and temporary download are removed");

    // The publication itself is no-replace: an *empty* directory created while the unpacking runs is
    // refused too and survives (the rename may not quietly replace it).
    let empty = dir.0.join("empty-appeared");
    let watcher = {
        let empty = empty.clone();
        let parent = dir.0.clone();
        std::thread::spawn(move || -> bool {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
            while std::time::Instant::now() < deadline {
                let unpacking = std::fs::read_dir(&parent).is_ok_and(|entries| {
                    entries.flatten().any(|entry| {
                        let name = entry.file_name().to_string_lossy().to_string();
                        name.starts_with("chorus-offsite-") && entry.path().join("tree").is_dir()
                    })
                });
                if unpacking {
                    std::fs::create_dir(&empty).unwrap();
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            false
        })
    };
    let verdict = offsite::restore(&cfg, &identity_file, &empty, None).await.unwrap();
    assert!(watcher.join().unwrap(), "the test could not create the empty target while the restore unpacked");
    assert!(!verdict.ok, "{}", verdict.paragraph());
    assert!(empty.is_dir(), "an empty destination created mid-restore survives the publication");
    assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0, "and is not filled by the restore");
}

#[tokio::test]
async fn an_oversized_object_stops_at_the_advertised_size() {
    // The sidecar advertises 1000 bytes; the object holds 2000. The download must stop at the
    // boundary instead of writing the whole body first (a hostile or broken bucket can otherwise
    // fill the restore volume before the hash is ever compared), and nothing is published.
    let stand = StandIn::start().await;
    let dir = test_dir("oversized");
    let mut cfg = seeded(&dir.0);
    let identity_file = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity_file).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let ciphertext = vec![0u8; 2000];
    let key = "chorus/server/2026-11-20-0badf00d.age";
    let mut manifest = crafted_manifest(key, &public, &ciphertext);
    manifest.ciphertext_bytes = 1000;
    put_crafted(&stand, &public, &ciphertext, key, &manifest);
    let into = dir.0.join("restored");
    let verdict = offsite::restore(&cfg, &identity_file, &into, Some(key)).await.unwrap();
    assert!(!verdict.ok, "{}", verdict.paragraph());
    assert!(!into.exists(), "an oversized object publishes nothing");
    assert!(
        verdict.lines.iter().any(|line| line.contains("larger than")),
        "the refusal names the boundary: {:?}",
        verdict.lines
    );
}

#[tokio::test]
async fn a_restore_refuses_a_snapshot_whose_blob_or_manifest_does_not_verify() {
    // A same-length change to a blob in the pool passes the writer's size check and every offsite
    // ciphertext comparison; only hashing the blob catches it. A snapshot with no inner manifest is
    // refused too: a verified restore must contain a snapshot the ordinary restore can use.
    let stand = StandIn::start().await;
    let dir = test_dir("inner-verify");
    let mut cfg = seeded(&dir.0);
    let identity_file = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity_file).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let pool = cfg.backup_dir().join("blobs");
    let snapshot = cfg.backup_dir().join("chorus-20261120-000000-0badf00d");
    std::fs::create_dir_all(&snapshot).unwrap();
    std::fs::copy(cfg.db_path(), snapshot.join("chorus.db")).unwrap();
    let hash = {
        use sha2::{Digest, Sha256};
        Sha256::digest(b"the true blob!!").iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    let blob_path = pool.join(&hash[..2]).join(&hash[2..4]).join(&hash);
    std::fs::create_dir_all(blob_path.parent().unwrap()).unwrap();
    std::fs::write(&blob_path, b"a false blob!!!").unwrap(); // same 14 bytes, different digest
    std::fs::write(
        snapshot.join("manifest.json"),
        format!(
            "{{\"format\":1,\"created_at_ms\":0,\"database_sha256\":\"{}\",\"blobs\":[{{\"hash\":\"{hash}\",\"size\":15}}]}}",
            chorus_server::offsite::s3::sha256_hex(&std::fs::read(snapshot.join("chorus.db")).unwrap())
        ),
    )
    .unwrap();
    let uploaded = offsite::upload(&cfg, &snapshot).await.unwrap();
    let into = dir.0.join("restored");
    let verdict = offsite::restore(&cfg, &identity_file, &into, None).await.unwrap();
    assert!(!verdict.ok, "{}", verdict.paragraph());
    assert!(!into.exists(), "nothing is published");
    assert!(
        verdict.lines.iter().any(|line| line.contains("does not match the snapshot manifest")),
        "{:?}",
        verdict.lines
    );

    // The same ciphertext with the inner manifest left out must be refused as well.
    let tar = hostile_tar_for(&[("snapshot/chorus.db", std::fs::read(snapshot.join("chorus.db")).unwrap())]);
    let recipient = crypto::recipient(&public).unwrap();
    let mut ciphertext = Vec::new();
    crypto::encrypt(&recipient, &mut ciphertext, |out| {
        out.write_all(&tar)?;
        Ok(())
    })
    .unwrap();
    let key = "chorus/server/2026-11-20-0badf00d.age";
    let manifest = crafted_manifest(key, &public, &ciphertext);
    put_crafted(&stand, &public, &ciphertext, key, &manifest);
    let into = dir.0.join("restored-no-manifest");
    let verdict = offsite::restore(&cfg, &identity_file, &into, Some(key)).await.unwrap();
    assert!(!verdict.ok, "{}", verdict.paragraph());
    assert!(!into.exists());
    assert!(verdict.lines.iter().any(|line| line.contains("no manifest.json")), "{:?}", verdict.lines);
    let _ = uploaded;
}

#[cfg(unix)]
#[tokio::test]
async fn a_restore_publishes_an_owner_only_directory() {
    use std::os::unix::fs::PermissionsExt;
    // The staging tree is created 0700 and published by rename, so the restored snapshot is
    // readable only by its owner: the plaintext database and blobs are never world-readable.
    let stand = StandIn::start().await;
    let dir = test_dir("restore-mode");
    let mut cfg = seeded(&dir.0);
    let identity_file = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity_file).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    offsite::upload(&cfg, &snapshot).await.unwrap();
    let into = dir.0.join("restored");
    let verdict = offsite::restore(&cfg, &identity_file, &into, None).await.unwrap();
    assert!(verdict.ok, "{}", verdict.paragraph());
    let mode = std::fs::metadata(&into).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700, "the published snapshot is owner-only");
}

#[tokio::test]
async fn restore_refuses_a_parent_component_and_an_existing_destination() {
    let stand = StandIn::start().await;
    let dir = test_dir("restore-guards");
    let mut cfg = seeded(&dir.0);
    let identity_file = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity_file).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);

    let into = dir.0.join("missing").join("..");
    let error = offsite::restore(&cfg, &identity_file, &into, None).await.unwrap_err();
    assert!(format!("{error:#}").contains("must not contain"), "{error:#}");
    assert!(!dir.0.join("missing").exists());

    // an existing destination is refused and left exactly as it was
    let existing = dir.0.join("existing");
    std::fs::create_dir_all(&existing).unwrap();
    std::fs::write(existing.join("keep.txt"), b"keep").unwrap();
    let error = offsite::restore(&cfg, &identity_file, &existing, None).await.unwrap_err();
    assert!(format!("{error:#}").contains("already exists"), "{error:#}");
    assert_eq!(std::fs::read(existing.join("keep.txt")).unwrap(), b"keep");
}

#[tokio::test]
async fn restore_validates_the_object_key_and_its_manifest() {
    let stand = StandIn::start().await;
    let dir = test_dir("restore-key");
    let mut cfg = seeded(&dir.0);
    let identity_file = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity_file).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);

    // not an .age key: a clean error, no panic, on a short, a non-ASCII and a .json value
    for key in ["short", "ééa", "backup.json", "backup.age.bak"] {
        let into = dir.0.join(format!("into-{:08x}", rand::random::<u32>()));
        let error = offsite::restore(&cfg, &identity_file, &into, Some(key)).await.unwrap_err();
        assert!(format!("{error:#}").contains("offsite backup object"), "{key}: {error:#}");
        assert!(!into.exists());
    }

    // a manifest that names another object is refused before the download is believed
    let key = "chorus/server/2026-11-17-0badf00d.age";
    let ciphertext = b"age-encryption.org/v1\nnot really an age file\n";
    let mut manifest = crafted_manifest("chorus/server/other.age", &public, ciphertext);
    manifest.object = "chorus/server/other.age".into();
    stand.put_raw(key, ciphertext);
    stand.put_raw(&format!("{}.json", &key[..key.len() - 4]), &manifest.to_json().unwrap());
    let into = dir.0.join("into-mismatch");
    let error = offsite::restore(&cfg, &identity_file, &into, Some(key)).await.unwrap_err();
    assert!(format!("{error:#}").contains("the manifest describes"), "{error:#}");
    assert!(!into.exists());
}

#[tokio::test]
async fn an_echoed_secret_and_session_token_reach_no_error_state_or_health() {
    let stand = StandIn::start().await;
    let dir = test_dir("echo");
    let mut cfg = seeded(&dir.0);
    let (_, public) = crypto::keygen();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    // temporary credentials whose secret and token the service will echo back
    let secret = "echoed-secret-91b3";
    let token = "echoed-token-4f2c";
    let file = dir.0.join("bad-credentials");
    write_credentials(&file, &format!("{ACCESS_KEY}\n{secret}\n{token}\n"));
    cfg.offsite.credentials_file = file.to_string_lossy().into_owned();
    cfg.offsite.access_key_env = "CHORUS_TEST_OFFSITE_NONE_A".into();
    cfg.offsite.secret_key_env = "CHORUS_TEST_OFFSITE_NONE_B".into();
    let snapshot = backup::create(&cfg, None).unwrap();

    stand.echo_next_error(&format!("the secret {secret} and the token {token} are wrong"));
    offsite::run_nightly(&cfg, &snapshot).await;

    let state_text = std::fs::read_to_string(offsite::State::path(&cfg)).unwrap();
    let health_text = health::snapshot_disk(&cfg).await.unwrap().to_string();
    let failure = offsite::State::read(&cfg).unwrap().last_failure.expect("a failure is recorded");
    let reason = failure.reason.clone().unwrap_or_default();
    let all = format!("{reason}\n{state_text}\n{health_text}");
    assert!(!all.contains(secret), "the secret leaked: {all}");
    assert!(!all.contains(token), "the session token leaked: {all}");
    assert!(reason.contains("<redacted>"), "{reason}");
}

// ─── completion is checked, a failure aborts, the manifest exists first ─────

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
async fn the_manifest_is_written_before_the_object_is_completed() {
    let stand = StandIn::start().await;
    let (_, public) = crypto::keygen();
    let dir = test_dir("manifest-first");
    let mut cfg = seeded(&dir.0);
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    stand.fail_complete_times(3, "InternalError");
    let error = offsite::upload(&cfg, &snapshot).await.unwrap_err();
    assert!(format!("{error}").contains("InternalError"), "{error}");
    assert_eq!(stand.open_uploads(), 0, "the failed completion is aborted");
    let manifests = stand.keys().into_iter().filter(|key| key.ends_with(".json")).count();
    let objects = stand.keys().into_iter().filter(|key| key.ends_with(".age")).count();
    assert_eq!(manifests, 1, "the manifest was written before the completion was attempted");
    assert_eq!(objects, 0, "no object was completed");
    let client = chorus_server::offsite::s3::S3::new(
        &cfg.offsite,
        chorus_server::offsite::s3::S3::credentials(&cfg.offsite).unwrap(),
    )
    .unwrap();
    assert!(client.newest("chorus").await.unwrap().is_none(), "a manifest without an object is not newest");
}

#[tokio::test]
async fn listing_follows_every_page_and_newest_stays_newest() {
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
    assert_eq!(
        s3.newest("chorus/").await.unwrap().unwrap().key,
        "chorus/server-1/2026-11-05-aaaaaaaa.age",
        "the newest comes from the last page"
    );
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
    let error = s3.newest("chorus/").await.unwrap_err();
    assert!(format!("{error}").contains("truncated"), "{error}");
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
    let outcome = tokio::time::timeout(Duration::from_secs(10), s3.newest("chorus/")).await;
    let error = outcome.expect("newest must stop, not loop").unwrap_err();
    assert!(format!("{error}").contains("repeated"), "{error}");

    // A fresh token on every page: the traversal is bounded.
    stand.listing(Listing::EndlessTokens);
    let outcome = tokio::time::timeout(Duration::from_secs(30), s3.list("chorus/")).await;
    let error = outcome.expect("the listing must stop, not never end").unwrap_err();
    assert!(format!("{error}").contains("pages"), "{error}");
    // newest follows the same pages through the same guard
    let outcome = tokio::time::timeout(Duration::from_secs(30), s3.newest("chorus/")).await;
    let error = outcome.expect("newest must stop, not never end").unwrap_err();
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
    assert_eq!(s3.newest("chorus/").await.unwrap().unwrap().key, "chorus/v.age");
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
    assert_eq!(s3.newest("chorus&test/").await.unwrap().unwrap().key, key);
    assert_eq!(s3.get_bytes(key).await.unwrap(), b"object", "and the key is usable as it is");

    // end to end: upload under a prefix with an ampersand, then restore by newest
    let dir = test_dir("xml-prefix");
    let mut cfg = seeded(&dir.0);
    let identity_file = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity_file).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    cfg.offsite.prefix = "chorus&backups".into();
    let snapshot = backup::create(&cfg, None).unwrap();
    offsite::upload(&cfg, &snapshot).await.unwrap();
    let into = dir.0.join("restored");
    let verdict = offsite::restore(&cfg, &identity_file, &into, None).await.unwrap();
    assert!(verdict.ok, "{}", verdict.paragraph());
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

#[tokio::test]
async fn parts_are_hashed_and_the_state_file_saved_on_blocking_threads() {
    let stand = StandIn::start().await;
    let (_, public) = crypto::keygen();
    let dir = test_dir("off-worker");
    let mut cfg = seeded(&dir.0);
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();

    // The counters are process-wide and other offsite tests run beside this one, so count the
    // delta: it can only grow, and a rise of at least one per part is the claim.
    let hashes_before = offsite::hash_jobs();
    let uploaded = offsite::upload(&cfg, &snapshot).await.unwrap();
    assert!(
        offsite::hash_jobs() - hashes_before >= uploaded.manifest.parts,
        "each of the {} parts is hashed off the async worker",
        uploaded.manifest.parts
    );

    let jobs_before = offsite::state_jobs();
    let hashes_before = offsite::hash_jobs();
    offsite::run_nightly(&cfg, &snapshot).await;
    assert!(offsite::hash_jobs() > hashes_before, "the run hashed its parts");
    // A dedicated counter: another test's part hash or health read cannot make this pass, and the
    // run reads the state and writes it back.
    assert!(
        offsite::state_jobs() >= jobs_before + 2,
        "the state read and the state write ran off the worker ({} state jobs)",
        offsite::state_jobs() - jobs_before
    );
    assert!(offsite::State::read(&cfg).unwrap().last_success.is_some());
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

/// A listener that serves `*.json` immediately (the sidecar) and `*.age` from `object` in `chunk`
/// bytes every `gap_ms`, so a test can drive the production read path slowly.
async fn slow_object_listener(sidecar: Vec<u8>, object: Vec<u8>, chunk: usize, gap_ms: u64) -> String {
    use std::sync::Arc;
    let sidecar = Arc::new(sidecar);
    let object = Arc::new(object);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let (sidecar, object) = (sidecar.clone(), object.clone());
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
                let request = String::from_utf8_lossy(&seen);
                if request.contains(".json") {
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", sidecar.len());
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&sidecar).await;
                    return;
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

/// A record and config for a `check` against a raw listener serving `sidecar`/`object`.
fn check_fixture(dir: &TestPath, base: &str, public: &str, key: &str, sidecar: &[u8], object: &[u8]) -> Config {
    let mut cfg = seeded(dir);
    cfg.offsite = storage_config(base, public, dir);
    let mut state = offsite::State::read(&cfg).unwrap();
    state.success(
        chorus_server::now_ms(),
        offsite::UploadRecord {
            object: key.into(),
            bytes: object.len() as u64,
            sha256: chorus_server::offsite::s3::sha256_hex(object),
            manifest_sha256: chorus_server::offsite::s3::sha256_hex(sidecar),
        },
    );
    state.write(&cfg).unwrap();
    cfg
}

#[tokio::test]
async fn a_progressing_read_succeeds_and_a_trickling_one_is_cut() {
    // Through the production check path: the sidecar is fast, the object arrives in small pieces with
    // pauses. A short progress window (the seam) stands in for the production minute.
    use std::time::Duration;
    let (_, public) = crypto::keygen();
    let recipient = crypto::recipient(&public).unwrap();
    let mut object = Vec::new();
    crypto::encrypt(&recipient, &mut object, |out| out.write_all(b"a small backup set").map_err(Into::into)).unwrap();
    let key = "chorus/server/2026-11-20-0badf00d.age";
    let sidecar = crafted_manifest(key, &public, &object).to_json().unwrap();
    let policy = offsite::ProgressPolicy { window: Duration::from_millis(120), min_bytes: 8 };

    // slow but progressing (a few bytes every 20 ms) passes
    let dir_a = test_dir("progress-slow");
    let base = slow_object_listener(sidecar.clone(), object.clone(), 4, 20).await;
    let cfg = check_fixture(&dir_a.0, &base, &public, key, &sidecar, &object);
    let found = offsite::check_with_policy(&cfg, None, policy).await.unwrap();
    assert_eq!(found.object, key);

    // one byte every 60 ms is under 8 bytes per 120 ms window: cut off with a progress error
    let dir_b = test_dir("progress-trickle");
    let base = slow_object_listener(sidecar.clone(), object.clone(), 1, 60).await;
    let cfg = check_fixture(&dir_b.0, &base, &public, key, &sidecar, &object);
    let error = offsite::check_with_policy(&cfg, None, policy).await.unwrap_err();
    assert!(format!("{error:#}").contains("making progress"), "{error:#}");
}

#[tokio::test]
async fn a_small_object_read_keeps_the_control_deadline() {
    // get_bytes is what reads the manifest; a trickling peer must not hold it - and the nightly
    // loop that awaits the check - without a bound. 40 bytes at one every 50 ms takes 2 s, far past
    // the 300 ms control deadline.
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

// ─── the monthly check against what this server uploaded ────────────────────

#[tokio::test]
async fn the_check_catches_a_consistent_replacement_of_object_and_manifest() {
    let stand = StandIn::start().await;
    let dir = test_dir("replace");
    let mut cfg = seeded(&dir.0);
    let (_, public) = crypto::keygen();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    offsite::run_nightly(&cfg, &snapshot).await;
    let record = offsite::State::read(&cfg).unwrap().last_upload.unwrap();
    assert_eq!(offsite::check(&cfg, None).await.unwrap().object, record.object);

    // Someone with bucket access replaces the object and writes a manifest that matches it honestly
    // (both need only the public recipient). The state file remembers what this server uploaded.
    let recipient = crypto::recipient(&public).unwrap();
    let mut ciphertext = Vec::new();
    crypto::encrypt(&recipient, &mut ciphertext, |out| out.write_all(b"not the backup").map_err(Into::into)).unwrap();
    let manifest = crafted_manifest(&record.object, &public, &ciphertext);
    let manifest_key = format!("{}.json", &record.object[..record.object.len() - 4]);
    let original_sidecar = stand.object(&manifest_key).unwrap();
    stand.put_raw(&record.object, &ciphertext);
    stand.put_raw(&manifest_key, &manifest.to_json().unwrap());
    // The sidecar digest is checked before the sidecar is parsed, so a replacement is caught even
    // when the two documents agree with each other.
    let error = offsite::check(&cfg, None).await.unwrap_err();
    assert!(format!("{error:#}").contains("sidecar"), "{error:#}");

    // With the server's own sidecar back, the replaced object no longer matches the manifest it
    // claims to be, and is refused on that comparison.
    stand.put_raw(&manifest_key, &original_sidecar);
    let error = offsite::check(&cfg, None).await.unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("the manifest says") || text.contains("SHA-256"), "{text}");
}

#[tokio::test]
async fn no_check_before_an_upload_and_a_failed_check_is_retried_next_night() {
    let stand = StandIn::start().await;
    let dir = test_dir("check-schedule");
    let mut cfg = seeded(&dir.0);
    let (_, public) = crypto::keygen();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();

    // nothing uploaded yet: the check does not run and does not record a check time
    offsite::run_check(&cfg).await;
    assert!(offsite::State::read(&cfg).unwrap().last_check_at.is_none());
    assert!(!offsite::check_due(&cfg, chorus_server::now_ms()).await);
    // and the public check refuses without listing the bucket
    let error = offsite::check(&cfg, None).await.unwrap_err();
    assert!(format!("{error:#}").contains("has not uploaded"), "{error:#}");

    offsite::run_nightly(&cfg, &snapshot).await;
    assert!(offsite::check_due(&cfg, chorus_server::now_ms()).await, "uploaded, never checked");

    // a failed check is marked, but leaves last_check_at unset so the next night tries again
    let object = offsite::State::read(&cfg).unwrap().last_upload.unwrap().object;
    stand.put_raw(&object, b"tampered");
    offsite::run_check(&cfg).await;
    let state = offsite::State::read(&cfg).unwrap();
    assert_eq!(state.last_check_ok, Some(false));
    assert!(state.last_check_at.is_none(), "a failed check does not silence the next night");
    assert!(offsite::check_due(&cfg, chorus_server::now_ms()).await);
}

#[tokio::test]
async fn the_check_verifies_the_recorded_object_not_a_newer_one() {
    let stand = StandIn::start().await;
    let dir = test_dir("check-newer");
    let mut cfg = seeded(&dir.0);
    let (_, public) = crypto::keygen();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    offsite::run_nightly(&cfg, &snapshot).await;
    let record = offsite::State::read(&cfg).unwrap().last_upload.unwrap();

    // A newer object appears beside the recorded one, and it is not a backup at all (its name sorts
    // after the recorded object, so "newest" would pick it).
    let newer = "chorus/server/2999-12-31-0badf00d.age";
    stand.put_raw(newer, b"not an age file");
    stand.put_raw("chorus/server/2999-12-31-0badf00d.json", b"{}");

    offsite::run_check(&cfg).await;
    let state = offsite::State::read(&cfg).unwrap();
    assert_eq!(state.last_check_ok, Some(true), "{:?}", state.last_check_note);
    let note = state.last_check_note.clone().unwrap();
    assert!(note.contains("the recorded backup is intact"), "{note}");

    // An object this server never recorded is never reported as verified, even by an explicit ask.
    let error = offsite::check(&cfg, Some(newer)).await.unwrap_err();
    assert!(format!("{error:#}").contains("not the object this server uploaded"), "{error:#}");

    // Without a key, the public API checks the record too: it must not consult "newest" and then
    // fail on the object it found there.
    assert_eq!(
        offsite::check(&cfg, None).await.unwrap().object,
        record.object,
        "check(cfg, None) verifies the recorded object, not the bucket's newest"
    );
}

#[tokio::test]
async fn a_removed_recorded_object_fails_the_check_rather_than_verifying_an_older_one() {
    let stand = StandIn::start().await;
    let dir = test_dir("check-removed");
    let mut cfg = seeded(&dir.0);
    let (_, public) = crypto::keygen();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    offsite::run_nightly(&cfg, &snapshot).await;
    let record = offsite::State::read(&cfg).unwrap().last_upload.unwrap();

    // An older, honest copy of the same bytes sits in the bucket; the recorded object goes away.
    let manifest_key = format!("{}.json", &record.object[..record.object.len() - 4]);
    let manifest = Manifest::from_json(&stand.object(&manifest_key).unwrap()).unwrap();
    let older = "chorus/server/2001-01-01-0badf00d.age";
    let mut older_manifest = manifest.clone();
    older_manifest.object = older.to_string();
    stand.put_raw(older, &stand.object(&record.object).unwrap());
    stand.put_raw("chorus/server/2001-01-01-0badf00d.json", &older_manifest.to_json().unwrap());
    assert!(stand.remove(&record.object));

    offsite::run_check(&cfg).await;
    let state = offsite::State::read(&cfg).unwrap();
    assert_eq!(
        state.last_check_ok,
        Some(false),
        "an unrecorded object is not a verified backup: {:?}",
        state.last_check_note
    );
    assert!(state.last_check_at.is_none(), "a failed check does not silence the next night");
    assert!(
        state.last_check_note.as_deref().unwrap_or_default().contains("reading the recorded backup object"),
        "{state:?}"
    );
}

#[derive(Clone, Default)]
struct CheckLog(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for CheckLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn storage_values_do_not_escape_a_failed_monthly_check() {
    let stand = StandIn::start().await;
    let dir = test_dir("check-stanza");
    let mut cfg = seeded(&dir.0);
    let (_, public) = crypto::keygen();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    offsite::run_nightly(&cfg, &snapshot).await;
    let record = offsite::State::read(&cfg).unwrap().last_upload.unwrap();
    assert!(offsite::check(&cfg, None).await.is_ok());

    // Change only the stanza of the stored ciphertext, preserving its byte count and sidecar.
    let mut ciphertext = stand.object(&record.object).unwrap();
    let pos = ciphertext.windows(6).position(|chunk| chunk == b"X25519").unwrap();
    let marker = "M4RK42";
    ciphertext[pos..pos + 6].copy_from_slice(marker.as_bytes());
    stand.put_raw(&record.object, &ciphertext);

    let direct = offsite::check(&cfg, None).await.unwrap_err();
    let log = CheckLog::default();
    let writer = log.clone();
    let subscriber =
        tracing_subscriber::fmt().with_ansi(false).without_time().with_writer(move || writer.clone()).finish();
    let subscriber_guard = tracing::subscriber::set_default(subscriber);
    offsite::run_check(&cfg).await;
    drop(subscriber_guard);
    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("offsite check failed"), "the failure was logged");
    let state = std::fs::read_to_string(offsite::State::path(&cfg)).unwrap();
    let health = offsite::health(&cfg).await.to_string();
    assert_eq!(offsite::State::read(&cfg).unwrap().last_check_ok, Some(false));
    for (output, text) in [("direct error", format!("{direct:#}")), ("log", log), ("state", state), ("health", health)]
    {
        assert!(!text.contains(marker), "{output} included an untrusted stanza");
    }
}

#[tokio::test]
async fn storage_values_do_not_escape_a_restore_sidecar() {
    let stand = StandIn::start().await;
    let dir = test_dir("restore-sidecar");
    let mut cfg = seeded(&dir.0);
    let identity_path = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity_path).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    let uploaded = offsite::upload(&cfg, &snapshot).await.unwrap();
    let mut manifest = uploaded.manifest;
    let key = uploaded.object;
    let sidecar_key = format!("{}.json", key.strip_suffix(".age").unwrap());
    let marker = "synthetic-restore-sidecar-marker";
    manifest.backup_id = marker.into();
    stand.put_raw(&sidecar_key, &manifest.to_json().unwrap());

    let into = dir.0.join("verified");
    let verdict = offsite::restore(&cfg, &identity_path, &into, Some(&key)).await.unwrap();
    assert!(verdict.ok, "the snapshot should verify");
    assert!(!verdict.paragraph().contains(marker));
    assert!(!verdict.lines.iter().any(|line| line.contains(marker)));

    manifest.object = marker.into();
    stand.put_raw(&sidecar_key, &manifest.to_json().unwrap());
    let error = offsite::restore(&cfg, &identity_path, &dir.0.join("mismatch"), Some(&key)).await.unwrap_err();
    assert!(!format!("{error:#}").contains(marker));
}

#[tokio::test]
async fn monthly_check_rejects_only_a_changed_op_count() {
    let stand = StandIn::start().await;
    let dir = test_dir("sidecar-op-count");
    let mut cfg = seeded(&dir.0);
    let (_, public) = crypto::keygen();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    offsite::run_nightly(&cfg, &snapshot).await;
    let record = offsite::State::read(&cfg).unwrap().last_upload.unwrap();
    assert!(offsite::check(&cfg, None).await.is_ok());

    let sidecar_key = format!("{}.json", record.object.strip_suffix(".age").unwrap());
    let mut manifest = Manifest::from_json(&stand.object(&sidecar_key).unwrap()).unwrap();
    assert_eq!(manifest.object, record.object);
    manifest.op_count += 1;
    stand.put_raw(&sidecar_key, &manifest.to_json().unwrap());

    offsite::run_check(&cfg).await;
    let state = offsite::State::read(&cfg).unwrap();
    assert_eq!(state.last_check_ok, Some(false), "the changed op count must invalidate the sidecar");
    assert!(state.last_check_note.as_deref().is_some_and(|note| note.contains("sidecar")));
}

#[tokio::test]
async fn monthly_check_rejects_changed_restore_facts() {
    // The ciphertext is intact; only the sidecar's op count is changed. Every monthly comparison
    // used to pass, and the owner would then restore exactly that ciphertext and have the restore
    // reject the database. The digest of the sidecar recorded at upload is what catches this.
    let stand = StandIn::start().await;
    let dir = test_dir("sidecar-digest");
    let mut cfg = seeded(&dir.0);
    let (_, public) = crypto::keygen();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    offsite::run_nightly(&cfg, &snapshot).await;
    let record = offsite::State::read(&cfg).unwrap().last_upload.expect("the upload is recorded");
    let manifest_key = format!("{}.json", &record.object[..record.object.len() - ".age".len()]);

    let mut facts: serde_json::Value = serde_json::from_slice(&stand.object(&manifest_key).unwrap()).unwrap();
    facts["op_count"] = serde_json::json!(facts["op_count"].as_i64().unwrap() + 1);
    // and a credential-shaped value in the fields the check used to quote
    let token = "synth-token-7c31";
    facts["backup_id"] = serde_json::json!(token);
    facts["object"] = serde_json::json!(token);
    stand.put_raw(&manifest_key, &serde_json::to_vec(&facts).unwrap());

    offsite::run_check(&cfg).await;
    let state = offsite::State::read(&cfg).unwrap();
    assert_eq!(state.last_check_ok, Some(false), "a changed sidecar is not a verified backup");
    let note = state.last_check_note.unwrap_or_default();
    assert!(note.contains("sidecar"), "the refusal names the sidecar: {note}");
    assert!(!note.contains(token), "the check quoted an untrusted sidecar value: {note}");
    let health = health::snapshot_disk(&cfg).await.unwrap().to_string();
    assert!(!health.contains(token), "the health answer carried it: {health}");
    assert!(state.last_check_at.is_none(), "the next night tries again");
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

#[tokio::test]
async fn a_preexisting_staging_or_temp_name_is_never_reused_or_removed() {
    // The random name is fixed for this test so a collision can be forced (the module reads this
    // only when a test sets it). Everything a restore writes now lives in one scratch directory, so
    // that directory is the name that must be refused, and a pre-existing one is left exactly as it
    // was, contents included.
    let stand = StandIn::start().await;
    let dir = test_dir("collide");
    let mut cfg = seeded(&dir.0);
    let identity = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    offsite::run_nightly(&cfg, &snapshot).await;
    let suffix = "c0111de0";
    let into = dir.0.join("restored");
    let parent = dir.0.clone();

    let scratch = parent.join(format!("chorus-offsite-{suffix}"));
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::write(scratch.join("keep.txt"), b"keep").unwrap();
    let error = offsite::restore_named(&cfg, &identity, &into, None, Some(suffix)).await.unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("scratch directory is not free"), "{text}");
    assert_eq!(
        std::fs::read(scratch.join("keep.txt")).unwrap(),
        b"keep",
        "a directory this restore did not make is left alone"
    );
    assert!(!into.exists());

    // With the name free, a normal restore runs and leaves no scratch behind of its own.
    std::fs::remove_dir_all(&scratch).unwrap();
    let verdict = offsite::restore_named(&cfg, &identity, &into, None, Some(suffix)).await.unwrap();
    assert!(verdict.ok, "{}", verdict.paragraph());
    let leftovers = std::fs::read_dir(&parent)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("chorus-offsite-"))
        .count();
    assert_eq!(leftovers, 0, "the restore removed its own scratch directory");
}

// ─── the health answer reads the state file off the async worker ─────────────

#[tokio::test]
async fn the_admin_health_answer_reads_the_offsite_state_off_the_async_worker() {
    let dir = test_dir("health-off-worker");
    let cfg = seeded(&dir.0);
    // /admin/health is admin-only, so the test needs an admin session
    let conn = db::open(&cfg.db_path()).unwrap();
    let account: String = conn.query_row("SELECT id FROM account LIMIT 1", [], |r| r.get(0)).unwrap();
    conn.execute("UPDATE account SET is_admin = 1 WHERE id = ?1", params![account]).unwrap();
    conn.execute(
        "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
         VALUES (?1,?1,?1,?1,'cli','test',0)",
        [&account],
    )
    .unwrap();
    let token = "offsite-health-session";
    conn.execute(
        "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,?2,?3,?4)",
        params![
            chorus_server::auth::hash(token),
            account,
            chorus_server::now_ms(),
            chorus_server::now_ms() + 86_400_000
        ],
    )
    .unwrap();
    drop(conn);

    // The state file the answer must reflect; reading it is filesystem work for the async worker.
    let state = offsite::State { last_check_ok: Some(true), last_check_at: Some(42), ..offsite::State::default() };
    state.write(&cfg).unwrap();

    let shared = chorus_server::app::Shared::new(db::open(&cfg.db_path()).unwrap(), cfg.clone()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/v1/admin/health", listener.local_addr().unwrap());
    let running = shared.clone();
    let server = tokio::spawn(async move { axum::serve(listener, chorus_server::app::router(running)).await.unwrap() });
    let before = offsite::health_jobs();
    let response = reqwest::Client::new().get(&url).bearer_auth(token).send().await.unwrap();
    let status = response.status();
    let body: serde_json::Value = response.json().await.unwrap();
    server.abort();
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["offsite"]["last_check_at"], 42, "the answer read the state: {body}");
    assert_eq!(body["offsite"]["last_check_note"], "the recorded offsite backup verified");
    // A dedicated counter: only an offsite health answer bumps it, so a concurrent nightly run
    // cannot make this pass.
    assert!(
        offsite::health_jobs() > before,
        "the offsite state read ran off the async worker ({} health jobs)",
        offsite::health_jobs() - before
    );
}

#[tokio::test]
async fn an_oversized_manifest_cannot_upload_or_become_the_last_successful_backup() {
    let stand = StandIn::start().await;
    let dir = test_dir("oversized-manifest-upload");
    let mut cfg = seeded(&dir.0);
    let (_, public) = crypto::keygen();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();

    // Pad the valid manifest with trailing spaces just past the 64 MiB restore limit.
    let manifest_path = snapshot.join("manifest.json");
    let mut file = std::fs::OpenOptions::new().append(true).open(&manifest_path).unwrap();
    let current = file.metadata().unwrap().len();
    let pad_bytes = (64 * 1024 * 1024 + 1) - current;
    let chunk = vec![b' '; 64 * 1024];
    let mut left = pad_bytes;
    while left > 0 {
        let n = (left as usize).min(chunk.len());
        std::io::Write::write_all(&mut file, &chunk[..n]).unwrap();
        left -= n as u64;
    }
    file.sync_all().unwrap();
    drop(file);

    assert!(offsite::upload(&cfg, &snapshot).await.is_err(), "upload must reject an over-limit manifest");
    offsite::run_nightly(&cfg, &snapshot).await;
    assert!(stand.keys().is_empty(), "nothing should be uploaded: {:?}", stand.keys());
    let state = offsite::State::read(&cfg).unwrap();
    assert!(state.last_upload.is_none(), "over-limit snapshot must not become last_upload");
    assert!(state.last_success.is_none(), "over-limit snapshot must not become last_success");
    assert!(state.last_failure.is_some(), "the nightly failure should be recorded");
    assert!(offsite::check(&cfg, None).await.is_err(), "monthly check must not succeed");
}

#[tokio::test]
async fn both_restore_steps_keep_plaintext_private_under_a_readable_parent() {
    let stand = StandIn::start().await;
    let dir = test_dir("two-step-private");
    let mut cfg = seeded(&dir.0);
    let identity = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();
    offsite::run_nightly(&cfg, &snapshot).await;

    let parent = test_dir("two-step-readable-parent");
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
        let acl = format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FR;;;AU)")
            .parse::<LocalBox<SecurityDescriptor>>()
            .unwrap();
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

    let step1 = parent.0.join("step1-recovered");
    let verdict = offsite::restore(&cfg, &identity, &step1, None).await.unwrap();
    assert!(verdict.ok, "{}", verdict.paragraph());

    let step2 = parent.0.join("step2-applied");
    backup::restore(&step1.join("snapshot"), &step2).unwrap();

    #[cfg(windows)]
    {
        use windows_permissions::constants::{AccessRights, SeObjectType, SecurityInformation};
        use windows_permissions::wrappers::GetNamedSecurityInfo;
        use windows_permissions::{LocalBox, Sid, Trustee};
        let readable_by_au = |path: &std::path::Path| {
            let sid: LocalBox<Sid> = "AU".parse().unwrap();
            let trustees: Trustee = sid.as_ref().into();
            let sd =
                GetNamedSecurityInfo(path.as_os_str(), SeObjectType::SE_FILE_OBJECT, SecurityInformation::Dacl)
                    .unwrap();
            sd.dacl().unwrap().effective_rights(&trustees).unwrap().contains(AccessRights::Bit0)
        };
        assert!(readable_by_au(&parent.0));
        assert!(!readable_by_au(&step1));
        assert!(!readable_by_au(&step1.join("snapshot/chorus.db")));
        assert!(!readable_by_au(&step2));
        assert!(!readable_by_au(&step2.join("chorus.db")));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(std::fs::symlink_metadata(&step1).unwrap().mode() & 0o777, 0o700);
        assert_eq!(std::fs::symlink_metadata(&step2).unwrap().mode() & 0o777, 0o700);
        assert_eq!(std::fs::symlink_metadata(step2.join("chorus.db")).unwrap().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn corrupted_state_file_is_preserved_by_nightly_check_and_health() {
    let stand = StandIn::start().await;
    let dir = test_dir("corrupted-state");
    let mut cfg = seeded(&dir.0);
    let (_, public) = crypto::keygen();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();

    let damaged = b"{\"last_upload\":{\"object\":\"evidence\"";
    std::fs::write(offsite::State::path(&cfg), damaged).unwrap();

    assert!(offsite::State::read(&cfg).is_err(), "corrupted state must not be silently treated as empty");
    let check_err = format!("{:#}", offsite::check(&cfg, None).await.unwrap_err());
    assert!(check_err.contains("unreadable or unrecognized"), "{check_err}");
    assert!(!offsite::check_due(&cfg, chorus_server::now_ms()).await);

    offsite::run_nightly(&cfg, &snapshot).await;
    assert_eq!(
        std::fs::read(offsite::State::path(&cfg)).unwrap(),
        damaged,
        "nightly run must preserve recovery evidence when state is damaged"
    );
    assert!(stand.keys().is_empty(), "nightly run must not proceed past an unreadable state file");

    offsite::run_check(&cfg).await;
    assert_eq!(std::fs::read(offsite::State::path(&cfg)).unwrap(), damaged);

    let health = offsite::health(&cfg).await;
    assert_eq!(health["last_check_ok"], false);
    assert_eq!(health["last_check_note"], "the offsite state file is unreadable or unrecognized");
}

#[tokio::test]
async fn restore_rejects_a_corrupted_final_age_chunk_after_intact_tar_terminator() {
    let stand = StandIn::start().await;
    let dir = test_dir("age-tail-auth");
    let mut cfg = seeded(&dir.0);
    let identity = dir.0.join("offsite.key");
    let public = offsite::keygen(&identity).unwrap();
    cfg.offsite = storage_config(&stand.base, &public, &dir.0);
    let snapshot = backup::create(&cfg, None).unwrap();

    // Do a normal upload first so we have a valid sidecar template and object key.
    let uploaded = offsite::upload(&cfg, &snapshot).await.unwrap();

    // Build an archive with intact files + tar terminator followed by another full 64 KiB age chunk
    // of zero padding, encrypt it, then corrupt the final age chunk's authentication tag.
    let set = offsite::set::Set::open(&snapshot).unwrap();
    let recipient = crypto::recipient(&public).unwrap();
    let mut ciphertext = Vec::new();
    let mut tar_bytes = 0u64;
    crypto::encrypt(&recipient, &mut ciphertext, |out| {
        tar_bytes = offsite::set::write_tar(&set, out)?;
        out.write_all(&vec![0u8; 64 * 1024])?;
        Ok(())
    })
    .unwrap();
    let last = ciphertext.len() - 1;
    ciphertext[last] ^= 0xff;

    let mut forged_manifest = uploaded.manifest.clone();
    forged_manifest.tar_bytes = tar_bytes + 64 * 1024;
    forged_manifest.ciphertext_bytes = ciphertext.len() as u64;
    forged_manifest.ciphertext_sha256 = offsite::s3::sha256_hex(&ciphertext);
    stand.put_raw(&uploaded.object, &ciphertext);
    stand.put_raw(&uploaded.manifest_object, &forged_manifest.to_json().unwrap());

    let into = dir.0.join("restored");
    let verdict = offsite::restore(&cfg, &identity, &into, Some(&uploaded.object)).await.unwrap();
    assert!(!verdict.ok, "corrupted final age chunk must fail restore: {}", verdict.paragraph());
    assert!(!into.exists(), "target must stay absent when age authentication fails on the final chunk");
}
