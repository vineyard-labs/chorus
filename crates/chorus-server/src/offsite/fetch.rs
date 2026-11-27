//! The owner's side (D-425): `offsite check` (monthly) and `offsite restore`, run where the private
//! key is, against a [`Receipt`] the server recorded (`offsite receipts`).
//!
//! Both download the named object into an owner-only scratch directory beside the destination
//! (`chorus-offsite-<id>/`), reading at most the receipt's byte count and only while the download
//! keeps making progress, and compare its size and SHA-256 with the receipt **before** anything is
//! decrypted: the storage service chooses neither the object, nor its size, nor its digest (Astra
//! R8-1, R8-2). The ciphertext is then decrypted and unpacked into the scratch's `tree/` and removed,
//! and the unpacked `tree/snapshot` is an ordinary local snapshot: `restore` hands it to
//! `backup::restore`, which does all the verification and the publication, and `check` hands it to
//! `backup::check_restorable` (the same checks, nothing published). Cleanup removes only what this
//! run created (`private_fs::Scratch`).

use std::io::{Seek, Write};
use std::path::Path;

use anyhow::{Context, ensure};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::offsite::s3::{S3, hex};
use crate::offsite::{Receipt, crypto, set, upload::credentials};
use crate::private_fs::{Scratch, create_private_file};

/// How a whole-object read is kept honest without a total deadline: after each `window`, at least
/// `min_bytes` must have arrived. Production allows 32 KiB per minute, far more permissive than a
/// steady 16 KiB/s link needs, so any connection that makes real progress passes, while a peer that
/// trickles a few bytes cannot hold the command for ever. The 60 s idle-read timeout still catches a
/// dead socket sooner.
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

/// What the owner's check or restore found, as lines for the terminal.
#[derive(Clone, Debug)]
pub struct Verdict {
    pub object: String,
    pub ok: bool,
    pub lines: Vec<String>,
}

impl Verdict {
    pub fn paragraph(&self) -> String {
        let state = if self.ok { "Verified" } else { "FAILED" };
        format!("{state}: {}", self.object)
    }
}

/// The monthly check with the production progress policy: fetch, then the ordinary restore's
/// checks inside `work` (an existing directory), publishing nothing.
pub async fn check(cfg: &Config, identity_file: &Path, receipt: &Receipt, work: &Path) -> anyhow::Result<Verdict> {
    check_with_policy(cfg, identity_file, receipt, work, ProgressPolicy::default()).await
}

#[doc(hidden)]
pub async fn check_with_policy(
    cfg: &Config,
    identity_file: &Path,
    receipt: &Receipt,
    work: &Path,
    policy: ProgressPolicy,
) -> anyhow::Result<Verdict> {
    let parent = work.canonicalize().context("the work directory does not exist")?;
    run(cfg, identity_file, receipt, &parent, policy, |snapshot, scratch| {
        crate::backup::check_restorable(snapshot, scratch)?;
        Ok("the ordinary restore's checks pass; nothing was published".into())
    })
    .await
}

/// The owner's restore with the production progress policy: fetch, then the ordinary restore into
/// `into` (which must not exist).
pub async fn restore(cfg: &Config, identity_file: &Path, receipt: &Receipt, into: &Path) -> anyhow::Result<Verdict> {
    restore_with_policy(cfg, identity_file, receipt, into, ProgressPolicy::default()).await
}

#[doc(hidden)]
pub async fn restore_with_policy(
    cfg: &Config,
    identity_file: &Path,
    receipt: &Receipt,
    into: &Path,
    policy: ProgressPolicy,
) -> anyhow::Result<Verdict> {
    ensure!(
        !into.components().any(|part| matches!(part, std::path::Component::ParentDir)),
        "the restore destination must not contain \"..\""
    );
    ensure!(into.symlink_metadata().is_err(), "the restore destination already exists");
    let parent = into.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).context("creating the restore destination's parent")?;
    let parent = parent.canonicalize()?;
    let target = parent.join(into.file_name().context("the restore destination has no name")?);
    run(cfg, identity_file, receipt, &parent, policy, move |snapshot, _scratch| {
        crate::backup::restore(snapshot, &target)?;
        Ok("restored by the ordinary restore".into())
    })
    .await
}

/// Fetch the receipt's object into a scratch inside `parent`, then hand the unpacked snapshot (and
/// the scratch directory, for a check's own staging) to `finish` on a blocking thread. Setup errors
/// are errors; anything that goes wrong once the scratch exists is a failed [`Verdict`].
async fn run(
    cfg: &Config,
    identity_file: &Path,
    receipt: &Receipt,
    parent: &Path,
    policy: ProgressPolicy,
    finish: impl FnOnce(&Path, &Path) -> anyhow::Result<String> + Send + 'static,
) -> anyhow::Result<Verdict> {
    receipt.validate()?;
    let offsite = &cfg.offsite;
    ensure!(offsite.configured(), "offsite backups are not configured");
    let identity = crypto::identity(&std::fs::read_to_string(identity_file).context("reading the identity file")?)?;
    let pinned = crate::private_fs::pin_trusted_dir(parent)?;
    let parent = pinned.path();
    let client = S3::new(offsite, credentials(offsite).await?)?;
    // what an interrupted check or restore left here (Astra R2-7)
    for prefix in [crate::private_fs::OFFSITE_SCRATCH, crate::private_fs::RESTORE_SCRATCH] {
        crate::private_fs::sweep_abandoned(parent, prefix, crate::private_fs::ABANDONED_AFTER);
    }
    let name = crate::private_fs::scratch_name(crate::private_fs::OFFSITE_SCRATCH);
    let scratch =
        Scratch::acquire(parent, &name).map_err(|_| anyhow::anyhow!("the restore scratch directory is not free"))?;
    let mut lines = Vec::new();
    let outcome = fetch_and_finish(&client, identity, receipt, scratch, policy, finish, &mut lines).await;
    let ok = outcome.is_ok();
    if let Err(error) = outcome {
        lines.push(format!("failed: {error:#}"));
    }
    Ok(Verdict { object: receipt.object.clone(), ok, lines })
}

async fn fetch_and_finish(
    client: &S3,
    identity: age::x25519::Identity,
    receipt: &Receipt,
    mut scratch: Scratch,
    policy: ProgressPolicy,
    finish: impl FnOnce(&Path, &Path) -> anyhow::Result<String> + Send + 'static,
    lines: &mut Vec<String>,
) -> anyhow::Result<()> {
    let ciphertext_path = scratch.path.join("ciphertext.age");
    let mut ciphertext = create_private_file(&ciphertext_path)
        .map_err(|_| anyhow::anyhow!("creating the restore ciphertext file failed"))?;
    scratch.record_entry(&ciphertext_path, Some(&ciphertext))?;

    let mut response = client.get(&receipt.object).await.context("reading the object the receipt names")?;
    let mut hasher = Sha256::new();
    let bytes = stream_object(&mut response, receipt.bytes, policy, |chunk| {
        ciphertext.write_all(chunk)?;
        hasher.update(chunk);
        Ok(())
    })
    .await?;
    let sha256 = hex(&hasher.finalize());
    ensure!(
        bytes == receipt.bytes && sha256 == receipt.sha256,
        "the object is not the one the receipt names (its size or SHA-256 differs); nothing was decrypted"
    );
    lines.push(format!("downloaded {bytes} bytes; the SHA-256 matches the receipt"));
    ciphertext.seek(std::io::SeekFrom::Start(0)).context("rewinding the ciphertext failed")?;

    let tree = scratch.create_tree().map_err(|_| anyhow::anyhow!("the staging directory is not free"))?;
    let (scratch, unpacked, message) = tokio::task::spawn_blocking(move || {
        let unpacked = (|| -> anyhow::Result<usize> {
            let mut reader = crypto::decrypt_reader(&identity, Box::new(ciphertext))?;
            let names = set::read_tar_recording(&mut reader, &tree, |path, file| scratch.record_entry(path, file))?;
            // The unpacked blobs are exactly the ones the snapshot lists: names are unique, and the
            // ordinary restore then checks each listed one, so an equal count means an equal set.
            let blobs = names.iter().filter(|name| crate::backup::is_blob_member(name)).count();
            let snapshot = crate::backup::Snapshot::open(&tree.join(crate::backup::ARCHIVE_ROOT))?;
            ensure!(blobs == snapshot.blob_count(), "the archive's blobs differ from its snapshot manifest");
            Ok(names.len())
        })();
        // The ciphertext is not needed once it is unpacked: free its space before the restore copies.
        let _ = std::fs::remove_file(&ciphertext_path);
        let message = match &unpacked {
            Ok(_) => Some(finish(&tree.join(crate::backup::ARCHIVE_ROOT), &scratch.path)),
            Err(_) => None,
        };
        (scratch, unpacked, message)
    })
    .await
    .context("the restore stopped unexpectedly")?;
    let files = unpacked?;
    lines.push(format!("decrypted and unpacked {files} files"));
    let message = message.context("the restore stopped unexpectedly")??;
    lines.push(message);
    // Removes what this run made (the unpacked tree), only while it is still what this run made.
    drop(scratch);
    Ok(())
}

fn chunk_fits(bytes: u64, chunk_len: usize, expected: u64) -> bool {
    bytes <= expected && (chunk_len as u64) <= expected - bytes
}

/// Read a whole object, calling `sink` per chunk, with two bounds: never past `expected` bytes (the
/// receipt's size) and never slower than the progress policy. Returns the byte count.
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
        ensure!(chunk_fits(bytes, chunk.len(), expected), "the object is larger than the receipt says");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_size_guard_rejects_chunks_past_u64_max() {
        assert!(!chunk_fits(u64::MAX, 1, u64::MAX));
        assert!(chunk_fits(u64::MAX - 1, 1, u64::MAX));
        assert!(!chunk_fits(u64::MAX - 1, 2, u64::MAX));
    }
}
