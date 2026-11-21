//! The nightly upload, the monthly check and the CLI restore (D-165).
//!
//! [`upload`] streams a finished local snapshot (`set::Set`) through `age` into a multipart S3
//! upload: the tar and the encryption run on a blocking thread and hand ciphertext to the async
//! side through a one-slot channel. Nothing holds the backup: the async side keeps one part
//! (`offsite.part_bytes`, 8 MiB by default, at least 5 MiB and a multiple of 64 KiB; a larger value
//! is capped at [`MAX_BUFFERED`]) as `bytes::Bytes` plus at most one queued 64 KiB chunk; a chunk is
//! split at the part boundary, so the buffer never grows past a part, and each part is hashed once
//! on a blocking thread and handed to the signer as a prehashed payload, so a retry clones a handle
//! rather than the bytes. The manifest is held in memory at about 120 bytes per blob (100,000 blobs
//! is about 12 MB, and `set::entries` builds one path at a time). Each memory test runs its upload
//! in a process of its own and samples that process from an upload-start marker until an
//! upload-done marker (the child waits for the sampler to confirm it stopped, so fixture setup and
//! the post-upload hash checks are never charged): 39.1 MiB with an 8 MiB part on the 200 MB set,
//! about 8 MiB of which is the in-process stand-in's buffered request body; the 100,000-blob set
//! (about 51 MB of tar) reads about 50 MiB and allows 70 MiB (two parts, the manifest, its text and
//! 32 MiB of harness). The manifest object beside the `.age` object records what the check and a
//! restore need.
//!
//! [`check`] is what the server can do without the private key: it downloads the object it recorded
//! uploading (never merely the newest one), hashes the ciphertext as it streams, compares it with the
//! manifest and with that record, and checks the `age` header's stanza tag. It proves the bucket
//! holds an intact copy of the backup this server made; only the owner's identity can prove that it
//! decrypts. (D-165 asks the server to "restore and check"; the server holds only the public half, so
//! the second half is [`restore`], the CLI the owner runs where the key is.)
//!
//! Remote response text is excluded from diagnostics, including notes persisted to state.

use std::fs::File;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, ensure};
use bytes::{Bytes, BytesMut};
use rusqlite::OpenFlags;
use sha2::{Digest, Sha256};

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::config::Config;
use crate::offsite::s3::{S3, S3Error, hex};
use crate::offsite::{LoadedState, Manifest, State, UploadRecord, Uploaded, crypto, object_keys, set};

/// How many jobs have been moved off the async worker (a credential file read, a state read or
/// write, a part hash, a health state read). Tests assert they rise; production only pays the
/// atomic.
static BLOCKING_JOBS: AtomicUsize = AtomicUsize::new(0);
/// The part hashes computed off the async worker.
static HASH_JOBS: AtomicUsize = AtomicUsize::new(0);
/// The state-file reads and writes that ran off the async worker (the nightly hook's own: a test
/// that only checks these is not satisfied by another test's part hash).
static STATE_JOBS: AtomicUsize = AtomicUsize::new(0);
/// The health answers whose state read ran off the async worker.
static HEALTH_JOBS: AtomicUsize = AtomicUsize::new(0);

/// For tests: how many blocking jobs have run, and reset the counters.
pub fn blocking_jobs() -> usize {
    BLOCKING_JOBS.load(Ordering::Relaxed)
}

pub fn hash_jobs() -> usize {
    HASH_JOBS.load(Ordering::Relaxed)
}

pub fn state_jobs() -> usize {
    STATE_JOBS.load(Ordering::Relaxed)
}

pub fn health_jobs() -> usize {
    HEALTH_JOBS.load(Ordering::Relaxed)
}

pub fn reset_blocking_jobs() {
    BLOCKING_JOBS.store(0, Ordering::Relaxed);
    HASH_JOBS.store(0, Ordering::Relaxed);
    STATE_JOBS.store(0, Ordering::Relaxed);
    HEALTH_JOBS.store(0, Ordering::Relaxed);
}

/// Note one job moved off the async worker that is not a state read/write or a health read.
pub(crate) fn note_blocking_job() {
    BLOCKING_JOBS.fetch_add(1, Ordering::Relaxed);
}

/// Note a state-file read or write that ran off the async worker.
pub(crate) fn note_state_job() {
    STATE_JOBS.fetch_add(1, Ordering::Relaxed);
    BLOCKING_JOBS.fetch_add(1, Ordering::Relaxed);
}

/// Note a health answer whose state read ran off the async worker.
pub(crate) fn note_health_job() {
    HEALTH_JOBS.fetch_add(1, Ordering::Relaxed);
    BLOCKING_JOBS.fetch_add(1, Ordering::Relaxed);
}

/// The S3 credentials, read on a blocking thread: the file may be on a slow disk, and the nightly
/// job runs on the server's only async worker.
async fn credentials(offsite: &crate::config::Offsite) -> anyhow::Result<crate::offsite::sigv4::Credentials> {
    let offsite = offsite.clone();
    Ok(tokio::task::spawn_blocking(move || {
        note_blocking_job();
        S3::credentials(&offsite)
    })
    .await
    .context("the credential file could not be read")??)
}

/// The saved state, read on a blocking thread with its origin identity/version.
async fn load_state(cfg: &Config) -> anyhow::Result<LoadedState> {
    let cfg = cfg.clone();
    tokio::task::spawn_blocking(move || {
        note_state_job();
        State::load(&cfg)
    })
    .await
    .context("the offsite state file could not be read")?
}

/// The saved state, written (with its fsync) on a blocking thread.
async fn save_state(cfg: &Config, loaded: LoadedState) {
    let cfg = cfg.clone();
    match tokio::task::spawn_blocking(move || {
        note_state_job();
        loaded.save(&cfg)
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::error!(error = %error, "can't write the offsite state file"),
        Err(error) => tracing::error!(error = %error, "can't write the offsite state file"),
    }
}

/// The most bytes the uploader holds at once: one part. A configured `part_bytes` above this is
/// capped here, and the health answer reports the effective size; the memory tests assert it.
pub const MAX_BUFFERED: usize = 8 * 1024 * 1024;

/// What a check found.
#[derive(Clone, Debug)]
pub struct Check {
    pub object: String,
    pub ciphertext_bytes: u64,
    pub ciphertext_sha256: String,
    pub manifest: Manifest,
}

impl Check {
    /// One sentence for the log and state file, using the measured byte count and digest.
    pub fn summary(&self) -> String {
        format!("the recorded backup is intact: {} bytes, SHA-256 {}", self.ciphertext_bytes, self.ciphertext_sha256)
    }
}

/// The verdict of the owner's restore.
#[derive(Clone, Debug)]
pub struct Verdict {
    pub object: String,
    pub ok: bool,
    pub lines: Vec<String>,
}

impl Verdict {
    pub fn paragraph(&self) -> String {
        let state = if self.ok { "Restored and verified" } else { "RESTORE FAILED" };
        format!("{state}: {}", self.lines.join("; "))
    }
}

/// The database facts the manifest carries and a restore compares.
struct DatabaseFacts {
    instance_id: String,
    schema_version: u64,
    epoch: u64,
    max_seq: i64,
    op_count: i64,
}

fn database_facts(database: &Path) -> anyhow::Result<DatabaseFacts> {
    fn unreadable<E>(_: E) -> anyhow::Error {
        anyhow::anyhow!("could not read the snapshot database metadata")
    }
    let conn = rusqlite::Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(unreadable)?;
    let max_seq: i64 = conn.query_row("SELECT coalesce(max(seq),0) FROM op", [], |r| r.get(0)).map_err(unreadable)?;
    let op_count: i64 = conn.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).map_err(unreadable)?;
    let epoch = crate::db::meta(&conn, "epoch").map_err(unreadable)?.and_then(|v| v.parse().ok()).unwrap_or(1);
    Ok(DatabaseFacts {
        instance_id: crate::db::meta(&conn, "instance_id")
            .map_err(unreadable)?
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "server".into()),
        schema_version: crate::db::schema_version(&conn).map_err(unreadable)? as u64,
        epoch,
        max_seq,
        op_count,
    })
}

/// Encrypt and upload one snapshot; the manifest object goes beside it. Returns what was written.
pub async fn upload(cfg: &Config, snapshot: &Path) -> anyhow::Result<Uploaded> {
    let offsite = &cfg.offsite;
    ensure!(offsite.configured(), "offsite backups are not configured");
    let recipient = crypto::recipient(&offsite.recipient)?;
    let client = S3::new(offsite, credentials(offsite).await?)?;
    let part_bytes = offsite.part_size().min(MAX_BUFFERED);
    ensure!(part_bytes > 0, "offsite.part_bytes must be positive");

    // Read the finished set and the database facts on a blocking thread: no file IO on the worker.
    let snapshot = snapshot.to_path_buf();
    let (backup_set, facts, database_bytes, blob_bytes) = tokio::task::spawn_blocking(move || {
        let set = set::Set::open(&snapshot)?;
        let facts = database_facts(&set.directory.join("chorus.db"))?;
        let (database_bytes, blob_bytes) = set.totals()?;
        Ok::<_, anyhow::Error>((set, facts, database_bytes, blob_bytes))
    })
    .await
    .context("the backup set could not be read")??;

    let backup_id = backup_set.backup_id();
    let created_at_ms = backup_set.manifest.created_at_ms;
    let (object, manifest_object) = object_keys(offsite, &facts.instance_id, created_at_ms, &backup_id);

    // Producer: tar → age → a bounded channel, all on a blocking thread.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(1);
    let hash_slot = Arc::new(Mutex::new((Sha256::new(), 0u64)));
    let producer_hash = hash_slot.clone();
    let producer = tokio::task::spawn_blocking(move || -> anyhow::Result<u64> {
        let mut sink = HashThenChannel::new(ChannelWriter::new(tx), producer_hash);
        let mut tar_bytes = 0u64;
        crypto::encrypt(&recipient, &mut sink, |out| {
            tar_bytes = set::write_tar(&backup_set, out)?;
            Ok(())
        })?;
        // age's `finish` may leave the last, short chunk in the writer: flush it, or the object
        // would be missing its tail.
        sink.flush().context("flushing the encrypted set")?;
        Ok(tar_bytes)
    });

    let upload = client.create_multipart(&object, "application/octet-stream").await;
    let upload_id = match upload {
        Ok(id) => id,
        Err(error) => {
            // Dropping the receiver is what lets the encrypting thread stop.
            drop(rx);
            let _ = producer.await;
            return Err(error.into());
        }
    };
    let result = stream_parts(&client, &object, &upload_id, part_bytes, &mut rx).await;
    let (etags, max_buffered, sent_bytes, sent_sha256) = match result {
        Ok(value) => value,
        Err(error) => {
            // Abandoning the upload says nothing about the local backup, which stays.
            drop(rx);
            let produced = producer.await;
            let _ = client.abort_multipart(&object, &upload_id).await;
            return match produced {
                Ok(Ok(_)) => Err(error),
                // A producer that stopped because the receiver went away says nothing new; the
                // upload's own error is the one worth reporting.
                Ok(Err(produce_error)) if format!("{produce_error:#}").contains("the upload stopped reading") => {
                    Err(error)
                }
                Ok(Err(produce_error)) => Err(produce_error.context("encrypting the backup set failed")),
                Err(join) => Err(join.into()),
            };
        }
    };
    let tar_bytes = match producer.await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(error)) => {
            // The stream ended early: never complete a truncated object.
            let _ = client.abort_multipart(&object, &upload_id).await;
            return Err(error.context("encrypting the backup set failed"));
        }
        Err(join) => {
            let _ = client.abort_multipart(&object, &upload_id).await;
            return Err(join.into());
        }
    };
    let (hasher, ciphertext_bytes) = {
        let slot = hash_slot.lock().expect("the hash slot is never poisoned");
        (slot.0.clone(), slot.1)
    };
    let ciphertext_sha256 = hex(&hasher.finalize());
    // The bytes that went on the wire are the bytes that were hashed and counted: a dropped or
    // duplicated chunk is caught here, before anything is completed, and the parts are forgotten
    // like every other failure (an incomplete upload is never left billing or half-restorable).
    if sent_bytes != ciphertext_bytes || sent_sha256 != ciphertext_sha256 {
        let _ = client.abort_multipart(&object, &upload_id).await;
        return Err(anyhow::anyhow!(
            "the upload sent {sent_bytes} bytes with SHA-256 {sent_sha256}, but produced {ciphertext_bytes} with {ciphertext_sha256}"
        ));
    }

    let manifest = Manifest {
        format: 1,
        backup_id,
        server_id: facts.instance_id,
        created_at_ms,
        recipient: offsite.recipient.trim().to_string(),
        database_bytes,
        blob_bytes,
        tar_bytes,
        ciphertext_bytes,
        ciphertext_sha256,
        schema_version: facts.schema_version,
        epoch: facts.epoch,
        max_seq: facts.max_seq,
        op_count: facts.op_count,
        server_version: env!("CARGO_PKG_VERSION").to_string(),
        parts: etags.len(),
        uploaded_at_ms: crate::now_ms(),
        object: object.clone(),
    };
    // The manifest goes first: an object is only "newest" once its manifest exists, so a failed
    // completion can never leave a backup that looks complete and is not.
    let manifest_bytes = manifest.to_json()?;
    let manifest_sha256 = crate::offsite::s3::sha256_hex(&manifest_bytes);
    if let Err(error) = client.put_object(&manifest_object, manifest_bytes, "application/json").await {
        let _ = client.abort_multipart(&object, &upload_id).await;
        return Err(error.into());
    }
    client.complete_multipart(&object, &upload_id, &etags).await?;
    Ok(Uploaded { object, manifest_object, manifest, manifest_sha256, max_buffered })
}

/// Split the ciphertext stream into parts and upload each as it fills.
async fn stream_parts(
    client: &S3,
    object: &str,
    upload_id: &str,
    part_bytes: usize,
    rx: &mut tokio::sync::mpsc::Receiver<Vec<u8>>,
) -> anyhow::Result<(Vec<(u32, String)>, usize, u64, String)> {
    // The buffer never holds more than one part: a chunk is split at the part boundary, and the
    // filled part is handed over as `bytes::Bytes` (so a retry clones a handle, not the bytes).
    let mut buf = BytesMut::with_capacity(part_bytes);
    let mut etags: Vec<(u32, String)> = Vec::new();
    let mut max_buffered = 0usize;
    let mut number = 0u32;
    // The running hash over what is sent is updated beside each part's own hash, both on blocking
    // threads: no SHA-256 of a part happens on the async worker.
    let sent_hasher = Arc::new(Mutex::new(Sha256::new()));
    let mut sent = 0u64;
    while let Some(chunk) = rx.recv().await {
        let mut chunk = Bytes::from(chunk);
        while !chunk.is_empty() {
            let take = (part_bytes - buf.len()).min(chunk.len());
            buf.extend_from_slice(&chunk.split_to(take));
            if buf.len() < part_bytes {
                continue;
            }
            number += 1;
            ensure!(number <= 10_000, "an S3 object can have at most 10 000 parts");
            let part = buf.split().freeze();
            max_buffered = max_buffered.max(part.len());
            sent += part.len() as u64;
            let (part, hash) = hash_part(part, sent_hasher.clone()).await?;
            let etag = client.upload_part_hashed(object, upload_id, number, part, &hash).await?;
            etags.push((number, etag));
            buf = BytesMut::with_capacity(part_bytes);
        }
    }
    if !buf.is_empty() {
        number += 1;
        ensure!(number <= 10_000, "an S3 object can have at most 10 000 parts");
        let part = buf.freeze();
        max_buffered = max_buffered.max(part.len());
        sent += part.len() as u64;
        let (part, hash) = hash_part(part, sent_hasher.clone()).await?;
        let etag = client.upload_part_hashed(object, upload_id, number, part, &hash).await?;
        etags.push((number, etag));
    }
    ensure!(!etags.is_empty(), "the backup set was empty");
    let sent_sha256 = {
        let hasher = sent_hasher.lock().expect("the sent hash is never poisoned");
        hex(&hasher.clone().finalize())
    };
    Ok((etags, max_buffered, sent, sent_sha256))
}

/// Hash one part (and fold it into the running hash) on a blocking thread, so an 8 MiB SHA-256 does
/// not stall the server's only async worker.
async fn hash_part(part: Bytes, running: Arc<Mutex<Sha256>>) -> anyhow::Result<(Bytes, String)> {
    tokio::task::spawn_blocking(move || {
        HASH_JOBS.fetch_add(1, Ordering::Relaxed);
        let hash = hex(&Sha256::digest(&part));
        running.lock().expect("the sent hash is never poisoned").update(&part);
        (part, hash)
    })
    .await
    .context("hashing a part")
}

/// The monthly check with the production progress policy.
pub async fn check(cfg: &Config, object: Option<&str>) -> anyhow::Result<Check> {
    check_with_policy(cfg, object, ProgressPolicy::default()).await
}

/// Read the recorded object (or the one named) and prove it is the object its manifest and this
/// server's own upload record describe. An object this server never uploaded is never verified.
/// How a whole-object read is kept honest without a total deadline: after each `window`, at least
/// `min_bytes` must have arrived. Production allows 32 KiB per minute - far more permissive than a
/// steady 16 KiB/s link needs, so any connection that makes real progress passes - while a peer that
/// trickles a few bytes cannot hold the nightly loop for ever. The 60 s idle-read timeout still
/// catches a dead socket sooner.
#[derive(Clone, Copy, Debug)]
pub struct ProgressPolicy {
    pub window: std::time::Duration,
    pub min_bytes: u64,
}

impl Default for ProgressPolicy {
    fn default() -> Self {
        ProgressPolicy { window: std::time::Duration::from_secs(60), min_bytes: 32 * 1024 }
    }
}

/// Read a whole object, calling `sink` per chunk, with two bounds: never past `expected` bytes
/// (the record's or sidecar's size) and never slower than the progress policy. Returns the byte
/// count.
fn chunk_fits(bytes: u64, chunk_len: usize, expected: u64) -> bool {
    bytes <= expected && (chunk_len as u64) <= expected - bytes
}

async fn stream_object(
    response: &mut reqwest::Response,
    expected: u64,
    policy: ProgressPolicy,
    mut sink: impl FnMut(&[u8]) -> anyhow::Result<()>,
) -> anyhow::Result<u64> {
    let mut bytes = 0u64;
    let mut window_start = std::time::Instant::now();
    let mut window_bytes = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(super::s3::transport_error)? {
        ensure!(chunk_fits(bytes, chunk.len(), expected), "the object is larger than the manifest says");
        sink(&chunk)?;
        bytes += chunk.len() as u64;
        window_bytes += chunk.len() as u64;
        if window_start.elapsed() >= policy.window {
            ensure!(
                window_bytes >= policy.min_bytes,
                "the download stopped making progress ({window_bytes} bytes in {:?}); giving up",
                policy.window
            );
            window_start = std::time::Instant::now();
            window_bytes = 0;
        }
    }
    Ok(bytes)
}

/// The monthly check with an explicit progress policy (tests use a short window).
#[doc(hidden)]
pub async fn check_with_policy(cfg: &Config, object: Option<&str>, policy: ProgressPolicy) -> anyhow::Result<Check> {
    let offsite = &cfg.offsite;
    ensure!(offsite.configured(), "offsite backups are not configured");
    let client = S3::new(offsite, credentials(offsite).await?)?;
    // The record of what this server uploaded is required, not optional: a newer object (or an
    // older copy of the same bytes) can be made with the public recipient alone, so only the key,
    // size and hash this server wrote prove the bucket still holds *its* backup. Without a key the
    // record decides which object to read - never the bucket's newest listing.
    let record = load_state(cfg).await?.state.last_upload.with_context(|| match object {
        Some(_) => "not the object this server uploaded: no upload is recorded".to_string(),
        None => "this server has not uploaded an offsite backup yet".to_string(),
    })?;
    let key = match object {
        Some(key) => key.to_string(),
        None => record.object.clone(),
    };
    ensure!(key.ends_with(".age"), "not an offsite backup object");
    ensure!(record.object == key, "not the object this server uploaded");
    let manifest_key = format!("{}.json", &key[..key.len() - ".age".len()]);
    let manifest_bytes = client.get_bytes(&manifest_key).await?;
    // Authenticate the sidecar before interpreting it: its exact bytes were hashed at upload, so a
    // changed restore fact (an op count, a size) is refused here rather than making a backup that
    // cannot be restored look verified. A record from before this digest existed cannot prove that,
    // and says so.
    ensure!(
        !record.manifest_sha256.is_empty(),
        "the upload record predates sidecar digests, so the monthly check cannot verify the recorded backup; \
         the next nightly upload records one"
    );
    let manifest_digest = crate::offsite::s3::sha256_hex(&manifest_bytes);
    ensure!(
        manifest_digest == record.manifest_sha256,
        "the sidecar changed since this server wrote it (its SHA-256 differs from the recorded upload)"
    );
    let manifest = Manifest::from_json(&manifest_bytes)?;
    ensure!(manifest.object == key, "the sidecar describes a different object than the one the record names");
    ensure!(manifest.recipient.trim() == offsite.recipient.trim(), "the sidecar names a different recipient");
    // The local record owns the size and the deadline: the remote sidecar may not enlarge either.
    ensure!(
        manifest.ciphertext_bytes == record.bytes,
        "the sidecar claims a size the upload record does not (it recorded {} bytes)",
        record.bytes
    );

    let mut response = client.get(&key).await.context("reading the recorded backup object")?;
    let mut hasher = Sha256::new();
    let mut head: Vec<u8> = Vec::with_capacity(4096);
    let bytes = stream_object(&mut response, record.bytes, policy, |chunk| {
        if head.len() < 4096 {
            head.extend_from_slice(&chunk[..chunk.len().min(4096 - head.len())]);
        }
        hasher.update(chunk);
        Ok(())
    })
    .await?;
    ensure!(bytes == manifest.ciphertext_bytes, "the object size does not match its manifest");
    let sha = hex(&hasher.finalize());
    ensure!(sha == manifest.ciphertext_sha256, "the object's SHA-256 does not match its manifest");
    // A replacement object and a matching manifest (both written by someone with bucket access)
    // would otherwise pass; the record this server wrote is the only thing they cannot forge.
    ensure!(
        bytes == record.bytes && sha == record.sha256,
        "the object is not the one this server uploaded (its size or SHA-256 differs from the recorded upload)"
    );
    ensure!(crypto::is_age(&head), "the object is not an age file");
    ensure!(crypto::stanza_tag(&head).as_deref() == Some("X25519"), "the age header has no X25519 recipient stanza");
    Ok(Check { object: key, ciphertext_bytes: bytes, ciphertext_sha256: sha, manifest })
}

/// The owner's restore: download, verify, decrypt, unpack into a fresh staging tree, and only then
/// publish it as `into`. Everything this run writes lives in one owner-private scratch directory
/// created exclusively (0700, the ciphertext 0600 where the platform has modes), whose handle — and
/// its parent's — are kept open for the whole run: the staged tree is published out of that handle,
/// never out of a re-resolved name. Cleanup is the same rule as publication: only an entry whose
/// identity is the one this run recorded is removed, so a directory or a tree that was replaced
/// while the restore ran is left exactly as it is. A failure leaves `into` (which must not exist)
/// alone.
pub async fn restore(cfg: &Config, identity_file: &Path, into: &Path, object: Option<&str>) -> anyhow::Result<Verdict> {
    restore_named(cfg, identity_file, into, object, None).await
}

/// [`restore`], with the staging and temporary names fixed by `suffix` when a test needs to force a
/// collision. Production always passes `None` and gets a random suffix.
#[doc(hidden)]
pub async fn restore_named(
    cfg: &Config,
    identity_file: &Path,
    into: &Path,
    object: Option<&str>,
    suffix: Option<&str>,
) -> anyhow::Result<Verdict> {
    restore_named_with_policy(cfg, identity_file, into, object, suffix, ProgressPolicy::default()).await
}

/// [`restore_named`] with an explicit progress policy (tests use a short window).
#[doc(hidden)]
pub async fn restore_named_with_policy(
    cfg: &Config,
    identity_file: &Path,
    into: &Path,
    object: Option<&str>,
    suffix: Option<&str>,
    policy: ProgressPolicy,
) -> anyhow::Result<Verdict> {
    let offsite = &cfg.offsite;
    ensure!(offsite.configured(), "offsite backups are not configured");
    let identity = crypto::identity(&std::fs::read_to_string(identity_file).context("reading the identity file")?)?;
    ensure!(
        !into.components().any(|part| matches!(part, std::path::Component::ParentDir)),
        "the restore destination must not contain \"..\""
    );
    ensure!(!into.exists(), "the restore destination already exists");
    let target = resolve(into);
    // Compare canonical paths: the deepest existing ancestor of the target against the data
    // directory, folded to one case on Windows, so `..` and a differently-cased path cannot slip
    // into the server's live data.
    let data = compare_path(&cfg.server.data_dir);
    ensure!(!compare_path(&target).starts_with(&data), "never restore into the server's own data directory");

    let client = S3::new(offsite, credentials(offsite).await?)?;
    let key = match object {
        Some(key) => key.to_string(),
        None => {
            client
                .newest(offsite.prefix.trim_matches('/'))
                .await?
                .context("there is no offsite backup to restore yet")?
                .key
        }
    };
    let stem = key.strip_suffix(".age").context("not an offsite backup object")?;
    let manifest = Manifest::from_json(&client.get_bytes(&format!("{stem}.json")).await?)?;
    ensure!(manifest.object == key, "the manifest describes a different object");
    let mut lines = Vec::new();

    // Everything this run writes lives in one owner-private scratch directory: the ciphertext is an
    // exclusively created file whose handle stays open through the download and the decryption (so a
    // replacement at the name is never rewritten by us), and the staging tree is unpacked into a
    // `tree` directory beside it. On Unix both are 0700/0600: another user can neither read the
    // plaintext nor add or swap entries inside the scratch. The directory and its parent are held
    // open, and every entry this run makes is recorded by identity, so cleanup can tell what is its
    // own (see [`Scratch`]).
    let parent = target.parent().context("the restore destination has no parent")?;
    std::fs::create_dir_all(parent)?;
    let parent = parent.canonicalize()?;
    refuse_unsafe_parent(&parent)?;
    let target = parent.join(target.file_name().context("the restore destination has no name")?);
    ensure!(!compare_path(&target).starts_with(&data), "never restore into the server's own data directory");
    let suffix = suffix.map(str::to_string).unwrap_or_else(|| format!("{:016x}", rand::random::<u64>()));
    ensure!(
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric()),
        "invalid restore scratch suffix"
    );
    let name = std::ffi::OsString::from(format!("chorus-offsite-{suffix}"));
    let mut scratch = Scratch::acquire(&parent, &name)
        .map_err(|_| anyhow::anyhow!("the restore scratch directory is not free"))?;
    ensure!(scratch.unchanged(), "the restore scratch directory was replaced");
    let ciphertext_path = scratch.path.join(CIPHERTEXT);
    let mut ciphertext = create_private_file(&ciphertext_path)
        .map_err(|_| anyhow::anyhow!("creating the restore ciphertext file failed"))?;
    scratch.ciphertext_created(&ciphertext);
    let download = download_to(&client, &key, &mut ciphertext, manifest.ciphertext_bytes, policy).await;
    let outcome = match download {
        Ok((bytes, sha)) => {
            let hash_ok = bytes == manifest.ciphertext_bytes && sha == manifest.ciphertext_sha256;
            lines.push(format!("downloaded {bytes} bytes, SHA-256 {sha}"));
            if !hash_ok {
                lines.push("its SHA-256 or size does not match the manifest".into());
                Err(anyhow::anyhow!("the object's hash does not match its manifest"))
            } else if ciphertext.seek(std::io::SeekFrom::Start(0)).is_err() {
                Err(anyhow::anyhow!("rewinding the ciphertext failed"))
            } else {
                let staging =
                    scratch.create_tree().map_err(|_| anyhow::anyhow!("the staging directory is not free"))?;
                restore_file(&identity, ciphertext, &staging, &manifest, &mut lines, &mut scratch)
                    .and_then(|()| scratch.publish(&target))
            }
        }
        Err(error) => Err(error),
    };
    // Removes the ciphertext this run wrote and, on a failure, the tree it staged: each only while
    // the entry at that name is still the one this run created.
    drop(scratch);
    let ok = outcome.is_ok();
    if let Err(error) = outcome {
        lines.push(format!("failed: {error}"));
    }
    Ok(Verdict { object: key, ok, lines })
}

/// The ciphertext's name inside the scratch directory, and the staged tree's.
const CIPHERTEXT: &str = "ciphertext.age";
const STAGING: &str = "tree";

/// File identity from the OS. Reparse points and symbolic links are never accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EntryId(u64, u64);

impl EntryId {
    pub(crate) fn at(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = std::fs::symlink_metadata(path).ok()?;
            (!metadata.is_symlink()).then(|| Self(metadata.dev(), metadata.ino()))
        }
        #[cfg(not(unix))]
        Self::of_handle(&open_entry(path).ok()?)
    }

    pub(crate) fn of_handle(file: &File) -> Option<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = file.metadata().ok()?;
            Some(Self(metadata.dev(), metadata.ino()))
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if file.metadata().ok()?.file_attributes() & 0x0400 != 0 {
                return None; // FILE_ATTRIBUTE_REPARSE_POINT
            }
            let info = winapi_util::file::information(winapi_util::HandleRef::from_file(file)).ok()?;
            Some(Self(info.volume_serial_number(), info.file_index()))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = file;
            None
        }
    }
}

struct StagedEntry {
    path: PathBuf,
    id: EntryId,
    directory: bool,
}

/// The scratch and parent handles pin their identities while restore runs. Cleanup checks directory
/// identities from the outside in, and unlinks only recorded entries, from leaves to root.
pub(crate) struct Scratch {
    path: PathBuf,
    parent: PathBuf,
    dir: File,
    parent_dir: File,
    #[cfg(windows)]
    _ancestors: Vec<File>,
    ciphertext: Option<EntryId>,
    tree: Option<File>,
    entries: Vec<StagedEntry>,
}

impl Scratch {
    pub(crate) fn acquire(parent: &Path, name: &std::ffi::OsStr) -> std::io::Result<Self> {
        #[cfg(windows)]
        let (parent_dir, ancestors) = super::winfs::pin_restore_parent(parent)?;
        #[cfg(not(windows))]
        let parent_dir = open_entry(parent)?;
        let path = parent.join(name);
        #[cfg(unix)]
        rustix::fs::mkdirat(&parent_dir, name, rustix::fs::Mode::RWXU)?;
        #[cfg(not(unix))]
        create_private_dir(&path)?;
        let dir = open_child_dir(&parent_dir, &path)?;
        Ok(Self {
            path,
            parent: parent.to_path_buf(),
            dir,
            parent_dir,
            #[cfg(windows)]
            _ancestors: ancestors,
            ciphertext: None,
            tree: None,
            entries: Vec::new(),
        })
    }

    pub(crate) fn unchanged(&self) -> bool {
        matches_handle(&self.parent, &self.parent_dir) && matches_handle(&self.path, &self.dir)
    }

    fn ciphertext_created(&mut self, file: &File) {
        self.ciphertext = EntryId::of_handle(file);
    }

    pub(crate) fn create_tree(&mut self) -> anyhow::Result<PathBuf> {
        ensure!(self.unchanged(), "the restore scratch directory was replaced");
        let path = self.path.join(STAGING);
        #[cfg(unix)]
        rustix::fs::mkdirat(&self.dir, STAGING, rustix::fs::Mode::RWXU)?;
        #[cfg(not(unix))]
        create_private_dir(&path)?;
        self.tree = Some(open_child_dir(&self.dir, &path)?);
        Ok(path)
    }

    pub(crate) fn record_entry(&mut self, path: &Path, file: Option<&File>) -> anyhow::Result<()> {
        let id = match file {
            Some(file) => EntryId::of_handle(file),
            None => EntryId::at(path),
        }
        .context("could not identify a newly extracted entry")?;
        self.entries.push(StagedEntry { path: path.to_path_buf(), id, directory: file.is_none() });
        Ok(())
    }

    pub(crate) fn publish(&self, target: &Path) -> anyhow::Result<()> {
        self.publish_with(target, native_move_no_replace)
    }

    fn publish_with(
        &self,
        target: &Path,
        native_move: impl FnOnce(&File, &File, &Path, &std::ffi::OsStr, &Path) -> std::io::Result<()>,
    ) -> anyhow::Result<()> {
        let staging = self.path.join(STAGING);
        ensure!(
            self.unchanged() && self.tree.as_ref().is_some_and(|tree| matches_handle(&staging, tree)),
            "the restore scratch directory or staged tree was replaced"
        );
        let count = |directory: &Path| -> std::io::Result<usize> {
            std::fs::read_dir(directory)?.try_fold(0, |count, entry| entry.map(|_| count + 1))
        };
        let mut entry_count = count(&staging)?;
        for entry in &self.entries {
            ensure!(EntryId::at(&entry.path) == Some(entry.id), "an extracted entry was replaced");
            if entry.directory {
                entry_count += count(&entry.path)?;
            }
        }
        ensure!(entry_count == self.entries.len(), "unexpected entries are present in the staged restore");
        let name = target.file_name().context("the restore destination has no name")?;
        publish_no_replace_with(&self.dir, &self.parent_dir, &staging, name, target, native_move)
    }

    fn cleanup(&mut self) {
        if !self.unchanged() {
            return;
        }
        let ciphertext = self.path.join(CIPHERTEXT);
        if self.ciphertext.is_some_and(|id| EntryId::at(&ciphertext) == Some(id)) {
            let _ = std::fs::remove_file(&ciphertext);
        }
        let tree_path = self.path.join(STAGING);
        if self.tree.as_ref().is_some_and(|tree| matches_handle(&tree_path, tree)) {
            // Parents are recorded before their descendants. If a directory was swapped, skip
            // everything below it as well as that directory.
            let mut changed = std::collections::HashSet::new();
            for entry in &self.entries {
                if entry.path.parent().is_some_and(|parent| changed.contains(parent))
                    || EntryId::at(&entry.path) != Some(entry.id)
                {
                    changed.insert(entry.path.as_path());
                }
            }
            for entry in self.entries.iter().rev().filter(|entry| !changed.contains(entry.path.as_path())) {
                if entry.directory {
                    let _ = std::fs::remove_dir(&entry.path);
                } else {
                    let _ = std::fs::remove_file(&entry.path);
                }
            }
            // remove_dir refuses a nonempty directory, including any entry not recorded above.
            let _ = std::fs::remove_dir(&tree_path);
        }
        let _ = std::fs::remove_dir(&self.path);
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn matches_handle(path: &Path, handle: &File) -> bool {
    EntryId::of_handle(handle).is_some_and(|id| EntryId::at(path) == Some(id))
}

/// A writable immediate parent or replaceable ancestor would invalidate path-based IO inside the
/// scratch. Sticky root-owned ancestors such as /tmp protect entries owned by the operating user.
#[cfg(unix)]
pub(crate) fn refuse_unsafe_parent(parent: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let uid = rustix::process::geteuid().as_raw();
    for (depth, ancestor) in parent.ancestors().enumerate() {
        let info = std::fs::symlink_metadata(ancestor)?;
        let trusted_owner = info.uid() == uid || info.uid() == 0;
        let trusted_mode = info.mode() & 0o022 == 0 || (depth > 0 && info.mode() & 0o1000 != 0);
        ensure!(
            info.is_dir() && trusted_owner && trusted_mode,
            "the restore destination must have a trusted parent directory"
        );
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn refuse_unsafe_parent(_parent: &Path) -> anyhow::Result<()> {
    Ok(())
}

fn open_entry(path: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, open};
        Ok(open(path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?.into())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Zero desired access can obtain identity without opening files for reading or writing.
        std::fs::OpenOptions::new().access_mode(0).custom_flags(0x0220_0000).open(path)
    }
    #[cfg(not(any(unix, windows)))]
    File::open(path)
}

fn open_child_dir(parent: &File, path: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, openat};
        let name = path.file_name().ok_or_else(|| std::io::Error::other("directory has no name"))?;
        Ok(openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?
        .into())
    }
    #[cfg(not(unix))]
    {
        let _ = parent;
        open_entry(path)
    }
}

#[cfg(windows)]
pub(crate) use super::winfs::create_private_dir;

#[cfg(unix)]
pub(crate) fn create_private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn create_private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir(path)
}

/// Create a file exclusively with owner-only mode where the platform has modes, and keep it open:
/// the caller writes and reads through this handle (read+write, so decryption can rewind it), never
/// through the path again.
pub(crate) fn create_private_file(path: &Path) -> std::io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Publish a staged directory using an exclusive native move. A filesystem that cannot provide
/// that guarantee leaves the staging tree untouched.
#[cfg_attr(not(test), allow(dead_code))]
fn publish_no_replace(
    dir: &File,
    parent_dir: &File,
    staging: &Path,
    name: &std::ffi::OsStr,
    target: &Path,
) -> anyhow::Result<()> {
    publish_no_replace_with(dir, parent_dir, staging, name, target, native_move_no_replace)
}

fn publish_no_replace_with(
    dir: &File,
    parent_dir: &File,
    staging: &Path,
    name: &std::ffi::OsStr,
    target: &Path,
    native_move: impl FnOnce(&File, &File, &Path, &std::ffi::OsStr, &Path) -> std::io::Result<()>,
) -> anyhow::Result<()> {
    let outcome = native_move(dir, parent_dir, staging, name, target);
    finish_publication(outcome, target)
}

fn native_move_no_replace(
    dir: &File,
    parent_dir: &File,
    staging: &Path,
    name: &std::ffi::OsStr,
    target: &Path,
) -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        let _ = (staging, target);
        rustix::fs::renameat_with(dir, STAGING, parent_dir, name, rustix::fs::RenameFlags::NOREPLACE)
            .map_err(std::io::Error::from)
    }

    #[cfg(windows)]
    {
        let _ = (dir, parent_dir, name);
        use super::winfs::path_text;
        winsafe::MoveFileEx(path_text(staging)?, Some(path_text(target)?), winsafe::co::MOVEFILE::default())
            .map_err(|error| std::io::Error::from_raw_os_error(error.raw() as i32))
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "android", target_vendor = "apple")))]
    {
        let _ = (dir, parent_dir, name, staging, target);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

fn finish_publication(outcome: std::io::Result<()>, target: &Path) -> anyhow::Result<()> {
    if outcome.is_err() && target.symlink_metadata().is_ok() {
        anyhow::bail!("the restore destination appeared while restoring");
    }
    outcome.context("publishing the restore with an exclusive move")
}

fn restore_file(
    identity: &age::x25519::Identity,
    ciphertext: File,
    into: &Path,
    manifest: &Manifest,
    lines: &mut Vec<String>,
    scratch: &mut Scratch,
) -> anyhow::Result<()> {
    let mut reader = crypto::decrypt_reader(identity, Box::new(ciphertext))?;
    let names = set::read_tar_recording(&mut reader, into, |path, file| scratch.record_entry(path, file))?;
    lines.push(format!("decrypted and unpacked {} files", names.len()));
    // The inner snapshot must itself be usable: its own manifest, the database's digest and every
    // blob it lists are checked before anything is published (a same-length change to a blob would
    // otherwise pass the writer's size check and every offsite comparison).
    let snapshot = into.join("snapshot");
    let blobs = crate::backup::verify_snapshot(&snapshot)?;
    lines.push(format!("the snapshot's manifest and database verify, and its {blobs} blobs match their digests"));
    let database = snapshot.join("chorus.db");
    ensure!(database.is_file(), "the archive has no snapshot/chorus.db");
    let conn = crate::backup::open_immutable_readonly(&database).context("opening the restored database read-only")?;
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(|_| anyhow::anyhow!("could not check restored database integrity"))?;
    ensure!(integrity == "ok", "the restored database failed its integrity check");
    let (max_seq, op_count): (i64, i64) = conn
        .query_row("SELECT coalesce(max(seq),0), count(*) FROM op", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|_| anyhow::anyhow!("could not read the restored database's operation counts"))?;
    lines.push(format!("integrity_check ok, {op_count} ops (max seq {max_seq})"));
    ensure!(
        max_seq == manifest.max_seq && op_count == manifest.op_count,
        "the database operation counts differ from its offsite manifest"
    );
    lines.push("matches the manifest; the snapshot at snapshot/ can be restored with `chorus-server restore`".into());
    Ok(())
}

/// Stream an object into `file` (an exclusively created handle this run keeps open), returning
/// (bytes, lowercase hex SHA-256). The read stops at the advertised size and gives up if it stops
/// making progress ([`ProgressPolicy`]), so neither an oversized body nor a trickling peer can hold
/// the caller.
async fn download_to(
    client: &S3,
    key: &str,
    file: &mut File,
    expected_bytes: u64,
    policy: ProgressPolicy,
) -> anyhow::Result<(u64, String)> {
    let mut response = client.get(key).await?;
    let mut hasher = Sha256::new();
    let bytes = stream_object(&mut response, expected_bytes, policy, |chunk| {
        file.write_all(chunk)?;
        hasher.update(chunk);
        Ok(())
    })
    .await?;
    file.sync_all()?;
    Ok((bytes, hex(&hasher.finalize())))
}

/// Generate an identity for the owner's PC and write it out; returns the public half to print.
pub fn keygen(out: &Path) -> anyhow::Result<String> {
    let (identity, recipient) = crypto::keygen();
    crypto::write_identity_file(out, &identity)?;
    Ok(recipient)
}

/// The nightly hook: upload one finished snapshot and record the result for `/metrics` and the
/// health answer. A failure leaves the local backup alone; the next night tries again.
pub async fn run_nightly(cfg: &Config, snapshot: &Path) {
    if !cfg.offsite.configured() {
        return;
    }
    let started = crate::now_ms();
    let mut loaded = match load_state(cfg).await {
        Ok(loaded) => loaded,
        Err(error) => {
            tracing::error!(error = %error, "offsite state file could not be read; preserving it");
            crate::metrics::get().note_offsite_failure(started);
            return;
        }
    };
    match upload(cfg, snapshot).await {
        Ok(uploaded) => {
            tracing::info!(
                bytes = uploaded.manifest.ciphertext_bytes,
                parts = uploaded.manifest.parts,
                "offsite backup uploaded"
            );
            loaded.state.success(
                started,
                UploadRecord {
                    object: uploaded.object.clone(),
                    bytes: uploaded.manifest.ciphertext_bytes,
                    sha256: uploaded.manifest.ciphertext_sha256.clone(),
                    manifest_sha256: uploaded.manifest_sha256.clone(),
                },
            );
            crate::metrics::get().note_offsite_success(started);
        }
        Err(error) => {
            let reason = error
                .downcast_ref::<S3Error>()
                .map_or_else(|| "preparing or streaming the local snapshot failed".into(), ToString::to_string);
            tracing::error!(error = %reason, "offsite backup failed; the local backup is kept");
            loaded.state.failure(started, None, reason);
            crate::metrics::get().note_offsite_failure(started);
        }
    }
    save_state(cfg, loaded).await;
}

/// The monthly hook: check the object this server recorded uploading and record the result. Nothing
/// is checked until this server has uploaded once, and a failed check does not move `last_check_at`,
/// so the next night tries again. It never falls back to "newest": a newer object in the bucket may
/// be someone else's.
pub async fn run_check(cfg: &Config) {
    if !cfg.offsite.configured() {
        return;
    }
    let at = crate::now_ms();
    let mut loaded = match load_state(cfg).await {
        Ok(loaded) => loaded,
        Err(error) => {
            tracing::error!(error = %error, "offsite state file could not be read; preserving it");
            crate::metrics::get().note_offsite_check(at, false);
            return;
        }
    };
    let Some(record) = loaded.state.last_upload.clone() else {
        return;
    };
    match check(cfg, Some(&record.object)).await {
        Ok(found) => {
            tracing::info!("offsite check passed: {}", found.summary());
            loaded.state.last_check_at = Some(at);
            loaded.state.last_check_ok = Some(true);
            loaded.state.last_check_note = Some(found.summary());
            crate::metrics::get().note_offsite_check(at, true);
        }
        Err(error) => {
            let reason = format!("{error:#}");
            tracing::error!(error = %reason, "offsite check failed; the next night tries again");
            loaded.state.last_check_ok = Some(false);
            loaded.state.last_check_note = Some(reason);
            crate::metrics::get().note_offsite_check(at, false);
        }
    }
    save_state(cfg, loaded).await;
}

/// Whether the monthly check is due, from the state file: never before a successful upload, and
/// `check_days` after the last *completed* check (a failed one is retried the next night).
pub async fn check_due(cfg: &Config, now: i64) -> bool {
    let Ok(loaded) = load_state(cfg).await else {
        return false;
    };
    let state = loaded.state;
    let days = cfg.offsite.check_days.max(1);
    match state.last_check_at {
        Some(at) => i128::from(now) - i128::from(at) >= i128::from(days) * 86_400_000,
        None => state.last_upload.is_some(),
    }
}

// ─── the streaming writers ───────────────────────────────────────────────────

/// A `Write` that sends 64 KiB chunks to the async uploader, blocking while it is full: the
/// back-pressure that keeps memory bounded.
struct ChannelWriter {
    tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    chunk: Vec<u8>,
}

impl ChannelWriter {
    fn new(tx: tokio::sync::mpsc::Sender<Vec<u8>>) -> ChannelWriter {
        ChannelWriter { tx, chunk: Vec::with_capacity(64 * 1024) }
    }

    fn flush_chunk(&mut self) -> std::io::Result<()> {
        if self.chunk.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.chunk, Vec::with_capacity(64 * 1024));
        self.tx.blocking_send(chunk).map_err(|_| std::io::Error::other("the upload stopped reading"))
    }
}

impl Write for ChannelWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut written = 0;
        while written < bytes.len() {
            let room = 64 * 1024 - self.chunk.len();
            let take = room.min(bytes.len() - written);
            self.chunk.extend_from_slice(&bytes[written..written + take]);
            written += take;
            if self.chunk.len() == 64 * 1024 {
                self.flush_chunk()?;
            }
        }
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.flush_chunk()
    }
}

/// Hashes and counts the ciphertext on its way to the channel.
struct HashThenChannel {
    inner: ChannelWriter,
    slot: Arc<Mutex<(Sha256, u64)>>,
}

impl HashThenChannel {
    fn new(inner: ChannelWriter, slot: Arc<Mutex<(Sha256, u64)>>) -> HashThenChannel {
        HashThenChannel { inner, slot }
    }
}

impl Write for HashThenChannel {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(bytes)?;
        let mut slot = self.slot.lock().expect("the hash slot is never poisoned");
        slot.0.update(&bytes[..n]);
        slot.1 += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// The absolute, lexically normalised form of a path (which need not exist yet): `.` dropped and
/// `..` resolved, so a destination cannot sneak into the data directory through `..`.
fn resolve(path: &Path) -> std::path::PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|dir| dir.join(path)).unwrap_or_else(|_| path.to_path_buf())
    };
    let mut out = std::path::PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `path` with its deepest existing ancestor canonicalised and the rest appended, folded to one
/// case on Windows: what a path comparison should mean when the tail does not exist yet.
fn compare_path(path: &Path) -> PathBuf {
    let absolute = resolve(path);
    let mut existing = absolute.as_path();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(canonical) = existing.canonicalize() {
            let mut out = canonical;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return fold(out);
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                existing = parent;
            }
            _ => return fold(absolute),
        }
    }
}

#[cfg(windows)]
fn fold(path: PathBuf) -> PathBuf {
    PathBuf::from(path.to_string_lossy().to_lowercase())
}

#[cfg(not(windows))]
fn fold(path: PathBuf) -> PathBuf {
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_channel_writer_chunks_exactly_and_never_grows_without_bound() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(1);
        let reader = std::thread::spawn(move || {
            let mut total = 0usize;
            while let Some(chunk) = rx.blocking_recv() {
                assert!(chunk.len() <= 64 * 1024);
                total += chunk.len();
            }
            total
        });
        let mut writer = ChannelWriter::new(tx);
        let payload = vec![7u8; 200_000];
        writer.write_all(&payload).unwrap();
        writer.flush().unwrap();
        drop(writer);
        assert_eq!(reader.join().unwrap(), payload.len());
    }

    #[test]
    fn a_relative_path_normalises_without_touching_the_disk() {
        let resolved = resolve(Path::new("a/b/../c/./d"));
        assert!(resolved.is_absolute());
        assert!(resolved.ends_with("a/c/d"), "{}", resolved.display());
    }

    #[tokio::test]
    async fn extreme_offsite_intervals_do_not_overflow() {
        let root = super::super::Tree(temp("interval"));
        let mut cfg = Config::default();
        cfg.server.data_dir = root.0.clone();
        cfg.offsite.check_days = i64::MAX;
        State { last_check_at: Some(0), ..State::default() }.write(&cfg).unwrap();
        assert!(!check_due(&cfg, i64::MAX).await);
        cfg.offsite.check_days = 30;
        State { last_check_at: Some(i64::MIN), ..State::default() }.write(&cfg).unwrap();
        assert!(check_due(&cfg, i64::MAX).await);
    }

    #[test]
    fn stream_size_guard_rejects_chunks_past_u64_max() {
        assert!(!chunk_fits(u64::MAX, 1, u64::MAX));
        assert!(chunk_fits(u64::MAX - 1, 1, u64::MAX));
        assert!(!chunk_fits(u64::MAX - 1, 2, u64::MAX));
    }

    /// A directory for these tests: the target dir when there is one (the owner's C: is nearly
    /// full), else the system temporary directory.
    fn temp(name: &str) -> PathBuf {
        let root = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let dir = root.join(format!("offsite-scratch-{name}-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The round-6 defect: the guard removed whatever directory was at its path when it dropped,
    /// because the scratch had been renamed away and a replacement had taken the name. A restore
    /// must leave that replacement (and its contents) exactly as it is.
    #[test]
    fn a_replaced_scratch_directory_is_never_removed() {
        let root = temp("replaced");
        let name = std::ffi::OsString::from("chorus-offsite-0badf00d");
        let mut scratch = Scratch::acquire(&root, &name).unwrap();
        let tree = scratch.create_tree().unwrap();
        std::fs::write(tree.join("ours.txt"), b"ours").unwrap();
        let ciphertext = create_private_file(&scratch.path.join(CIPHERTEXT)).unwrap();
        scratch.ciphertext_created(&ciphertext);

        drop(ciphertext);
        // Windows can block moving a directory while one of its descendants is open.
        drop(scratch.tree.take());
        // Someone with write access to the parent renames our scratch away and takes the name.
        let ours = root.join("ours-aside");
        std::fs::rename(&scratch.path, &ours).unwrap();
        let replacement = root.join(&name);
        std::fs::create_dir(&replacement).unwrap();
        std::fs::write(replacement.join("sentinel.txt"), b"sentinel").unwrap();

        drop(scratch);
        assert_eq!(
            std::fs::read(replacement.join("sentinel.txt")).unwrap(),
            b"sentinel",
            "a replacement directory and its contents survive the cleanup"
        );
        assert_eq!(
            std::fs::read(ours.join(STAGING).join("ours.txt")).unwrap(),
            b"ours",
            "the run's own tree is not chased to wherever its inode was moved"
        );
        assert!(ours.join(CIPHERTEXT).exists(), "nor is its own ciphertext");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A tree substituted inside the scratch is neither published nor recursively removed: the
    /// identity this run recorded is what may be published and what may be deleted.
    #[test]
    fn a_substituted_staging_tree_is_never_published_or_removed() {
        let root = temp("substituted");
        let name = std::ffi::OsString::from("chorus-offsite-0badf00d");
        let mut scratch = Scratch::acquire(&root, &name).unwrap();
        let tree = scratch.create_tree().unwrap();
        std::fs::write(tree.join("ours.txt"), b"ours").unwrap();
        let ciphertext = create_private_file(&scratch.path.join(CIPHERTEXT)).unwrap();
        scratch.ciphertext_created(&ciphertext);

        let ours = scratch.path.join("tree-aside");
        std::fs::rename(&tree, &ours).unwrap();
        std::fs::create_dir(&tree).unwrap();
        std::fs::write(tree.join("sentinel.txt"), b"sentinel").unwrap();

        let into = root.join("into");
        let error = scratch.publish(&into).unwrap_err();
        assert!(format!("{error:#}").contains("replaced"), "{error:#}");
        assert!(!into.exists(), "a substituted tree is never published");

        let ciphertext_path = scratch.path.join(CIPHERTEXT);
        drop(ciphertext);
        drop(scratch);
        assert_eq!(std::fs::read(tree.join("sentinel.txt")).unwrap(), b"sentinel", "the substitution survives");
        assert_eq!(std::fs::read(ours.join("ours.txt")).unwrap(), b"ours");
        assert!(!ciphertext_path.exists(), "the ciphertext this run wrote is removed");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_unrecorded_entry_inside_the_staging_tree_survives_cleanup() {
        let root = temp("unrecorded");
        let mut scratch = Scratch::acquire(&root, std::ffi::OsStr::new("scratch")).unwrap();
        let tree = scratch.create_tree().unwrap();
        std::fs::write(tree.join("sentinel.txt"), b"sentinel").unwrap();
        drop(scratch);
        assert_eq!(std::fs::read(tree.join("sentinel.txt")).unwrap(), b"sentinel");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn unsupported_exclusive_publication_leaves_the_staging_tree_in_place() {
        for kind in [std::io::ErrorKind::Unsupported, std::io::ErrorKind::InvalidInput] {
            let root = super::super::Tree(temp("unsupported"));
            let mut scratch = Scratch::acquire(&root.0, std::ffi::OsStr::new("scratch")).unwrap();
            let stage = scratch.create_tree().unwrap();
            let staged_file = stage.join("keep.txt");
            let mut file = File::create_new(&staged_file).unwrap();
            file.write_all(b"staged").unwrap();
            scratch.record_entry(&staged_file, Some(&file)).unwrap();
            drop(file);

            let destination = root.0.join("into");
            let mut invoked_with_stage = false;
            let result = scratch.publish_with(&destination, |_dir, _parent, seen_stage, _name, seen_target| {
                invoked_with_stage = seen_stage == stage && seen_target == destination;
                Err(std::io::Error::from(kind))
            });
            assert!(invoked_with_stage, "publication must invoke the native move with the real staging path");
            assert!(result.is_err(), "unsupported exclusive move must fail closed");
            assert!(stage.is_dir(), "staging tree must remain in place rather than falling back to rename");
            assert_eq!(std::fs::read(&staged_file).unwrap(), b"staged");
            assert!(!destination.exists(), "no ordinary rename fallback may populate the destination");
            drop(scratch);
            assert!(!destination.exists());
        }
    }

    #[test]
    #[cfg(any(windows, target_os = "linux", target_os = "android", target_vendor = "apple"))]
    fn exclusive_move_preserves_an_empty_destination() {
        let root = super::super::Tree(temp("exclusive"));
        let mut scratch = Scratch::acquire(&root.0, std::ffi::OsStr::new("scratch")).unwrap();
        let stage = scratch.create_tree().unwrap();
        let destination = root.0.join("into");
        std::fs::create_dir(&destination).unwrap();
        let original = EntryId::at(&destination).unwrap();
        let result =
            publish_no_replace(&scratch.dir, &scratch.parent_dir, &stage, std::ffi::OsStr::new("into"), &destination);
        assert!(result.is_err());
        assert_eq!(EntryId::at(&destination), Some(original));
        assert!(stage.is_dir());
    }

    #[test]
    fn restore_database_errors_omit_sqlite_and_integrity_details() {
        let root = super::super::Tree(temp("restore-db-err"));
        let source = root.0.join("source");
        std::fs::create_dir_all(&source).unwrap();
        let db_path = source.join("chorus.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch("CREATE TABLE blob (hash TEXT UNIQUE, size INTEGER, is_complete INTEGER)").unwrap();
        drop(conn);
        let db_bytes = std::fs::read(&db_path).unwrap();
        let db_sha = crate::offsite::s3::sha256_hex(&db_bytes);
        let inner = serde_json::json!({
            "format": 1,
            "created_at_ms": 0,
            "database_sha256": db_sha,
            "blobs": [],
        });
        std::fs::write(source.join("manifest.json"), serde_json::to_vec(&inner).unwrap()).unwrap();

        let (identity_text, public) = crypto::keygen();
        let identity = crypto::identity(&identity_text).unwrap();
        let recipient = crypto::recipient(&public).unwrap();
        let set = set::Set::open(&source).unwrap();
        let mut scratch = Scratch::acquire(&root.0, std::ffi::OsStr::new("scratch")).unwrap();
        let mut ciphertext = create_private_file(&scratch.path.join(CIPHERTEXT)).unwrap();
        scratch.ciphertext_created(&ciphertext);
        crypto::encrypt(&recipient, &mut ciphertext, |out| {
            set::write_tar(&set, out)?;
            Ok(())
        })
        .unwrap();
        ciphertext.seek(std::io::SeekFrom::Start(0)).unwrap();

        let stage = scratch.create_tree().unwrap();
        let manifest = Manifest {
            format: 1,
            backup_id: "test".into(),
            server_id: "server".into(),
            created_at_ms: 0,
            recipient: public,
            database_bytes: db_bytes.len() as u64,
            blob_bytes: 0,
            tar_bytes: 0,
            ciphertext_bytes: 0,
            ciphertext_sha256: String::new(),
            schema_version: 1,
            epoch: 1,
            max_seq: 0,
            op_count: 0,
            server_version: "0".into(),
            parts: 1,
            uploaded_at_ms: 0,
            object: "test.age".into(),
        };
        let mut lines = Vec::new();
        let error = format!(
            "{:#}",
            restore_file(&identity, ciphertext, &stage, &manifest, &mut lines, &mut scratch).unwrap_err()
        );
        assert!(!error.contains("no such table"), "{error}");
        assert_eq!(error, "could not read the restored database's operation counts");
    }

    #[test]
    fn an_unrecorded_entry_inside_the_staging_tree_prevents_publication() {
        let root = super::super::Tree(temp("unrecorded-publish"));
        let mut scratch = Scratch::acquire(&root.0, std::ffi::OsStr::new("scratch")).unwrap();
        let stage = scratch.create_tree().unwrap();
        let foreign = stage.join("sentinel");
        std::fs::write(&foreign, b"existing data").unwrap();
        let target = root.0.join("into");
        assert!(scratch.publish(&target).is_err());
        drop(scratch);
        assert!(!target.exists());
        assert_eq!(std::fs::read(&foreign).unwrap(), b"existing data");
    }

    /// The ordinary path is unchanged: the tree is published, and nothing of the run's own is left.
    #[test]
    fn a_published_tree_leaves_no_scratch_behind() {
        let root = temp("published");
        let name = std::ffi::OsString::from("chorus-offsite-0badf00d");
        let mut scratch = Scratch::acquire(&root, &name).unwrap();
        let tree = scratch.create_tree().unwrap();
        let kept = tree.join("keep.txt");
        let mut file = File::create_new(&kept).unwrap();
        file.write_all(b"keep").unwrap();
        scratch.record_entry(&kept, Some(&file)).unwrap();
        drop(file);
        let ciphertext = create_private_file(&scratch.path.join(CIPHERTEXT)).unwrap();
        scratch.ciphertext_created(&ciphertext);
        let into = root.join("into");
        scratch.publish(&into).unwrap();
        let scratch_path = scratch.path.clone();
        drop(ciphertext);
        drop(scratch);
        assert_eq!(std::fs::read(into.join("keep.txt")).unwrap(), b"keep");
        assert!(!scratch_path.exists(), "the scratch directory this run made is gone");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nightly_errors_omit_marked_paths_and_sqlite_details() {
        let marker = "synthetic-nightly-path-marker";
        let root = super::super::Tree(temp(&format!("err-{marker}")));
        let missing_db = root.0.join(format!("{marker}.db"));
        let open_err = format!("{:#}", database_facts(&missing_db).err().unwrap());
        assert!(!open_err.contains(marker), "database_facts leaked path: {open_err}");

        let empty_db = root.0.join("empty.db");
        drop(rusqlite::Connection::open(&empty_db).unwrap());
        let query_err = format!("{:#}", database_facts(&empty_db).err().unwrap());
        assert!(!query_err.contains("no such table"), "database_facts leaked sqlite detail: {query_err}");

        let appeared = root.0.join(format!("target-{marker}"));
        std::fs::create_dir(&appeared).unwrap();
        let pub_err = format!(
            "{:#}",
            finish_publication(Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists)), &appeared).unwrap_err()
        );
        assert!(!pub_err.contains(marker), "finish_publication leaked destination path: {pub_err}");
    }
}
