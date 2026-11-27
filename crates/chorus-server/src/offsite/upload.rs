//! The nightly upload (D-165, D-425): one finished local snapshot, tarred and encrypted, as one
//! multipart object, and its receipt in the server's database.
//!
//! [`upload`] streams the snapshot (`set::Set`) through `age` into a multipart S3 upload: the tar and
//! the encryption run on a blocking thread and hand ciphertext to the async side through a one-slot
//! channel. Nothing holds the backup: the async side keeps one part (`offsite.part_bytes`, 8 MiB by
//! default, at least 5 MiB and a multiple of 64 KiB; a larger value is capped at [`MAX_BUFFERED`])
//! as `bytes::Bytes` plus at most one queued 64 KiB chunk; a chunk is split at the part boundary, so
//! the buffer never grows past a part, and each part is hashed once on a blocking thread and handed
//! to the signer as a prehashed payload, so a retry clones a handle rather than the bytes. The
//! manifest is held in memory at about 120 bytes per blob (100,000 blobs is about 12 MB, and
//! `set::entries` builds one path at a time). Each memory test runs its upload in a process of its
//! own and samples that process from an upload-start marker until an upload-done marker.
//!
//! Remote response text is excluded from diagnostics.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, ensure};
use bytes::{Bytes, BytesMut};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::offsite::s3::{S3, S3Error, hex};
use crate::offsite::{Receipt, crypto, object_key, set};

/// How many jobs have been moved off the async worker (a credential file read, a part hash, the
/// receipt write). Tests assert they rise; production only pays the atomic.
static BLOCKING_JOBS: AtomicUsize = AtomicUsize::new(0);
/// The part hashes computed off the async worker.
static HASH_JOBS: AtomicUsize = AtomicUsize::new(0);

/// For tests: how many blocking jobs have run, and reset the counters.
pub fn blocking_jobs() -> usize {
    BLOCKING_JOBS.load(Ordering::Relaxed)
}

pub fn hash_jobs() -> usize {
    HASH_JOBS.load(Ordering::Relaxed)
}

pub fn reset_blocking_jobs() {
    BLOCKING_JOBS.store(0, Ordering::Relaxed);
    HASH_JOBS.store(0, Ordering::Relaxed);
}

fn note_blocking_job() {
    BLOCKING_JOBS.fetch_add(1, Ordering::Relaxed);
}

/// The S3 credentials, read on a blocking thread: the file may be on a slow disk, and the nightly
/// job runs on the server's async worker.
pub(crate) async fn credentials(
    offsite: &crate::config::Offsite,
) -> anyhow::Result<crate::offsite::sigv4::Credentials> {
    let offsite = offsite.clone();
    Ok(tokio::task::spawn_blocking(move || {
        note_blocking_job();
        S3::credentials(&offsite)
    })
    .await
    .context("the credential file could not be read")??)
}

/// The most bytes the uploader holds at once: one part. A configured `part_bytes` above this is
/// capped here, and the health answer reports the effective size; the memory tests assert it.
pub const MAX_BUFFERED: usize = 8 * 1024 * 1024;

/// What one upload produced: the receipt to record, and what the tests and the log look at.
#[derive(Clone, Debug)]
pub struct Uploaded {
    pub receipt: Receipt,
    pub parts: usize,
    /// Bytes of the tar stream before encryption.
    pub tar_bytes: u64,
    /// The most bytes the uploader held at once (one part; the assertion in the memory test).
    pub max_buffered: usize,
}

/// The server's instance id from the snapshot's own database, as a key segment: the characters a
/// generated id uses, else `server`.
fn server_id(database: &Path) -> String {
    let id = crate::backup::open_immutable_readonly(database)
        .ok()
        .and_then(|conn| crate::db::meta(&conn, "instance_id").ok().flatten())
        .unwrap_or_default();
    let usable = !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !id.starts_with('.')
        && !id.starts_with('-');
    if usable { id } else { "server".into() }
}

/// Encrypt and upload one snapshot as one object under a key of its own. Returns its receipt.
pub async fn upload(cfg: &Config, snapshot: &Path) -> anyhow::Result<Uploaded> {
    let offsite = &cfg.offsite;
    ensure!(offsite.configured(), "offsite backups are not configured");
    let recipient = crypto::recipient(&offsite.recipient)?;
    let client = S3::new(offsite, credentials(offsite).await?)?;
    let part_bytes = offsite.part_size().min(MAX_BUFFERED);
    ensure!(part_bytes > 0, "offsite.part_bytes must be positive");

    // Read the finished set on a blocking thread: no file IO on the worker.
    let snapshot = snapshot.to_path_buf();
    let (backup_set, server, generation) = tokio::task::spawn_blocking(move || {
        let set = set::Set::open(&snapshot)?;
        let server = server_id(&set.snapshot().database_path());
        let generation = crate::backup::snapshot_generation(&set.snapshot().database_path())?;
        Ok::<_, anyhow::Error>((set, server, generation))
    })
    .await
    .context("the backup set could not be read")??;

    // Astra R2-10: an object has at most 10,000 parts. A snapshot that cannot fit fails here, before
    // anything is sent, and is recorded like any failed upload, so the local backups and the offsite
    // ones never diverge without the alarm.
    ensure!(
        set::ciphertext_bound(&backup_set)? <= 10_000 * part_bytes as u64,
        "the snapshot is larger than one offsite object can hold (10,000 parts of offsite.part_bytes)"
    );
    // Every attempt has a key of its own: a retry of the same snapshot never replaces an object an
    // earlier attempt completed (whose receipt the owner may already hold).
    let attempt = format!("{:08x}", rand::random::<u32>());
    let created_at_ms = backup_set.snapshot().manifest().created_at_ms;
    let object = object_key(offsite, &server, created_at_ms, &backup_set.backup_id(), &attempt);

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

    let upload_id = match client.create_multipart(&object, "application/octet-stream").await {
        Ok(id) => id,
        Err(error) => {
            // Dropping the receiver is what lets the encrypting thread stop.
            drop(rx);
            let _ = producer.await;
            return Err(error.into());
        }
    };
    let (etags, max_buffered, sent_bytes, sent_sha256) =
        match stream_parts(&client, &object, &upload_id, part_bytes, &mut rx).await {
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
            // The stream ended early, or a file did not match its manifest: never complete it.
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
    // duplicated chunk is caught here, before anything is completed.
    if sent_bytes != ciphertext_bytes || sent_sha256 != ciphertext_sha256 {
        let _ = client.abort_multipart(&object, &upload_id).await;
        anyhow::bail!("the upload sent different bytes than it encrypted");
    }
    // Astra R2-2: the completion is what makes the object visible. A purge that committed since the
    // snapshot was taken abandons it here; otherwise the publication is recorded so a purge waits
    // for it, and the object can only appear before the purge commits (then it is one of the objects
    // older than the purge that OPS §5 says to delete), never after.
    if let Err(error) = record(cfg, move |conn| crate::offsite::begin_publish(conn, generation, crate::now_ms())).await
    {
        let _ = client.abort_multipart(&object, &upload_id).await;
        return Err(error);
    }
    match tokio::time::timeout(crate::offsite::PUBLISH_DEADLINE, client.complete_multipart(&object, &upload_id, &etags))
        .await
    {
        Ok(Ok(())) => {
            // Best effort: a marker left behind ages out and only delays a purge a few minutes.
            let _ = record(cfg, |conn| crate::offsite::end_publish(conn)).await;
        }
        // An unanswered completion may still land: the marker stays and ages out, holding purges
        // off until then.
        Ok(Err(error)) => return Err(error.into()),
        Err(_) => {
            let _ = client.abort_multipart(&object, &upload_id).await;
            return Err(S3Error::Refused("the completion did not answer in time".into()).into());
        }
    }
    // D-459 (a): the completion answer is the provider's word; one listing of the exact key is the
    // object. Confirm it is there at the size that was sent before the night can count as a success:
    // a provider that acknowledged a completion it did not store, or stored short, fails here with no
    // receipt instead of hiding behind a month of green nights.
    match client.listed_size(&object).await? {
        Some(size) if size == ciphertext_bytes => {}
        // D-459 (a): this is storage's answer, not a local failure, so it must be an `S3Error` for
        // `run_nightly` to log it as one (M2).
        Some(_) => {
            return Err(S3Error::Refused(
                "storage lists the completed object at a different size than was sent".into(),
            )
            .into());
        }
        None => {
            return Err(
                S3Error::Refused("storage acknowledged the completion but does not list the object".into()).into()
            );
        }
    }
    Ok(Uploaded {
        receipt: Receipt {
            object,
            bytes: ciphertext_bytes,
            sha256: ciphertext_sha256,
            uploaded_at_ms: crate::now_ms(),
        },
        parts: etags.len(),
        tar_bytes,
        max_buffered,
    })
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
/// not stall the server's async worker.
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

/// Generate an identity for the owner's PC and write it out; returns the public half to print.
pub fn keygen(out: &Path) -> anyhow::Result<String> {
    let (identity, recipient) = crypto::keygen();
    crypto::write_identity_file(out, &identity)?;
    Ok(recipient)
}

/// Write to the server's database on a blocking thread, synchronously durable: the receipt is on
/// disk before the upload counts as a success (Astra R8-9).
async fn record(
    cfg: &Config,
    write: impl FnOnce(&mut rusqlite::Connection) -> anyhow::Result<()> + Send + 'static,
) -> anyhow::Result<()> {
    let path = cfg.db_path();
    tokio::task::spawn_blocking(move || {
        note_blocking_job();
        let mut conn =
            crate::db::open(&path).map_err(|_| anyhow::anyhow!("the server database could not be opened"))?;
        conn.execute_batch("PRAGMA synchronous = FULL")?;
        write(&mut conn)
    })
    .await
    .context("recording the offsite result")?
}

/// The nightly hook: upload one finished snapshot and record its receipt, then one old receipt is
/// probed (D-459); a failure leaves the local backup alone and the next night tries again.
pub async fn run_nightly(cfg: &Config, snapshot: &Path) {
    if !cfg.offsite.configured() {
        return;
    }
    let started = crate::now_ms();
    let outcome = match upload(cfg, snapshot).await {
        Ok(uploaded) => {
            let receipt = uploaded.receipt.clone();
            match record(cfg, move |conn| crate::offsite::record_upload(conn, &receipt)).await {
                Ok(()) => {
                    tracing::info!(
                        bytes = uploaded.receipt.bytes,
                        sha256 = %uploaded.receipt.sha256,
                        parts = uploaded.parts,
                        "offsite backup uploaded and its receipt recorded"
                    );
                    Ok(())
                }
                // The object exists, but without a receipt the owner cannot verify it: not a success.
                Err(_) => Err("the upload finished but its receipt could not be recorded".to_string()),
            }
        }
        Err(error) if error.downcast_ref::<crate::offsite::PurgeOvertook>().is_some() => {
            Err(crate::offsite::PurgeOvertook.to_string())
        }
        Err(error) => Err(error
            .downcast_ref::<S3Error>()
            .map_or_else(|| "preparing or streaming the local snapshot failed".into(), ToString::to_string)),
    };
    if let Err(reason) = outcome {
        tracing::error!(error = %reason, "offsite backup failed; the local backup is kept");
        if record(cfg, move |conn| crate::offsite::record_failure(conn, started)).await.is_err() {
            tracing::error!("the offsite failure could not be recorded");
        }
        return;
    }
    // D-459 (b): after a good night, ask storage for the newest receipt about 35 days old - a
    // listing, so no download and no key. A lifecycle rule set too short, or a leaked key deleting
    // the older objects, is otherwise invisible: last night's object is always still there. A
    // failed upload already recorded its own reason, so this only runs after a success.
    match probe_old_copy(cfg, crate::now_ms()).await {
        ProbeOutcome::NoneOldEnough => {}
        ProbeOutcome::Intact => tracing::info!("the old offsite copy is still in storage at its recorded size"),
        ProbeOutcome::MissingOrWrongSize => {
            tracing::error!("an older offsite copy is missing or short");
            if record(cfg, move |conn| crate::offsite::record_old_copy_failure(conn, crate::now_ms())).await.is_err() {
                tracing::error!("the offsite failure could not be recorded");
            }
        }
        // D-459 (b)/M2: a listing that could not be completed (a network blip, a 5xx, SQLite busy)
        // says nothing about the object. It is a distinct, redacted failure, never a claim that the
        // copy is gone - that alarm is for a provider answer, not a transport error.
        ProbeOutcome::Unreachable(category) => {
            tracing::error!(error = %category, "checking an older offsite copy failed");
            if record(cfg, move |conn| crate::offsite::record_old_copy_check_failure(conn, crate::now_ms()))
                .await
                .is_err()
            {
                tracing::error!("the offsite failure could not be recorded");
            }
        }
    }
}

/// How old the receipt a nightly probe looks at is: about five weeks, so the object is past the
/// shortest sane lifecycle rule and the probe sees what the owner's monthly check would not (D-459).
const PROBE_AFTER_MS: i64 = 35 * 86_400_000;

/// What the old-copy probe found. `MissingOrWrongSize` is the alarm D-459 defines; `Unreachable`
/// means the probe could not get an answer at all (M2).
enum ProbeOutcome {
    /// No receipt old enough to probe.
    NoneOldEnough,
    /// The object named by a receipt is still listed at its recorded size.
    Intact,
    /// Storage answered: the object is absent or listed short.
    MissingOrWrongSize,
    /// No answer: a transport error, a refused listing, or the local receipts could not be read.
    /// The string is the redacted error category for the log.
    Unreachable(String),
}

/// The redacted reason for an `Unreachable` probe: an `S3Error`'s own display (never remote text,
/// never a secret) when one is the cause, else a fixed phrase for the local read.
fn probe_error(error: &anyhow::Error) -> String {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<S3Error>())
        .map_or_else(|| "the offsite receipts could not be read".to_string(), ToString::to_string)
}

/// Check the newest receipt at least [`PROBE_AFTER_MS`] old by listing its exact key, and return its
/// object when there was one to check. A missing or short object is `MissingOrWrongSize`; anything
/// that prevented an answer is `Unreachable` - it must not masquerade as a missing copy.
async fn probe_old_copy(cfg: &Config, now: i64) -> ProbeOutcome {
    let path = cfg.db_path();
    let candidate = tokio::task::spawn_blocking(move || {
        note_blocking_job();
        let conn = crate::db::open(&path).map_err(|_| anyhow::anyhow!("the server database could not be opened"))?;
        let receipts = crate::offsite::receipts(&conn)?;
        Ok::<_, anyhow::Error>(receipts.into_iter().find(|receipt| now - receipt.uploaded_at_ms >= PROBE_AFTER_MS))
    })
    .await;
    let candidate = match candidate {
        Ok(Ok(candidate)) => candidate,
        Ok(Err(error)) => return ProbeOutcome::Unreachable(probe_error(&error)),
        Err(error) => {
            return ProbeOutcome::Unreachable(if error.is_panic() {
                "reading the offsite receipts panicked".to_string()
            } else {
                "reading the offsite receipts was cancelled".to_string()
            });
        }
    };
    let Some(receipt) = candidate else { return ProbeOutcome::NoneOldEnough };
    let client = match credentials(&cfg.offsite)
        .await
        .and_then(|credentials| S3::new(&cfg.offsite, credentials).map_err(anyhow::Error::from))
    {
        Ok(client) => client,
        Err(error) => return ProbeOutcome::Unreachable(probe_error(&error)),
    };
    match client.listed_size(&receipt.object).await {
        Ok(Some(size)) if size == receipt.bytes => ProbeOutcome::Intact,
        Ok(_) => ProbeOutcome::MissingOrWrongSize,
        Err(error) => ProbeOutcome::Unreachable(error.to_string()),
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
    fn a_server_id_that_is_not_a_plain_key_segment_becomes_server() {
        let root =
            std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(root.join(format!("offsite-server-id-{:016x}", rand::random::<u64>())));
        std::fs::create_dir(&root.0).unwrap();
        for (index, (stored, expected)) in [
            (Some("a1b2-c3_d4.e5"), "a1b2-c3_d4.e5"),
            (Some("-prod"), "server"),
            (Some("../../escape"), "server"),
            (Some("line\nbreak"), "server"),
            (Some(""), "server"),
            (None, "server"),
        ]
        .into_iter()
        .enumerate()
        {
            let database = root.0.join(format!("{index}.db"));
            let mut conn = crate::db::open(&database).unwrap();
            crate::db::migrate(&mut conn).unwrap();
            if let Some(stored) = stored {
                crate::db::set_meta(&conn, "instance_id", stored).unwrap();
            } else {
                conn.execute("DELETE FROM server_meta WHERE key = 'instance_id'", []).unwrap();
            }
            drop(conn);
            assert_eq!(server_id(&database), expected, "{stored:?}");
        }
        assert_eq!(server_id(&root.0.join("absent.db")), "server");
    }
}
