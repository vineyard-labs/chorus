//! Offsite encrypted backups (D-165): the nightly snapshot set is encrypted with the owner's `age`
//! public key and sent to S3-compatible storage.
//!
//! Everything here is written against the protocol, not an SDK:
//!
//! - [`sigv4`] signs requests (AWS Signature Version 4, service `s3`, path- and virtual-host
//!   URLs, a hashed payload or `UNSIGNED-PAYLOAD`);
//! - [`s3`] is the small client (multipart upload, get, list, put) over the server's existing HTTP
//!   client;
//! - [`set`] reads the finished local backup set and writes/reads the byte stream (a ustar tar);
//! - [`crypto`] wraps `age` (streaming, X25519) and makes identities;
//! - this module schedules the daily upload and the (approximately) monthly check, keeps the last
//!   result for `/metrics` and the admin health answer, and holds the offsite manifest.
//!
//! **Memory bound.** The upload never holds a whole backup: the set is read, tarred and encrypted
//! on a blocking thread into one bounded channel, and the async side keeps one multipart part in
//! memory (`offsite.part_bytes`, 8 MiB by default) plus at most one queued 64 KiB chunk. What else
//! is held is the set's own manifest: about 120 bytes per blob (12 MB at 100,000 blobs), walked one
//! entry at a time. The peak is therefore the part size plus the manifest plus a few hundred KiB of
//! tar/age/HTTP buffers — never the backup's size. [`Uploaded::max_buffered`] reports the observed
//! maximum, and the memory tests assert it stays at or under the part size.
//!
//! **Secrets.** Credentials come from environment variables or a file named in config; they are
//! never logged, never in an error message and never in `/metrics` or the health answer (see
//! `Credentials`' redacted `Debug` and the tests in `s3`/`tests/offsite.rs`).

pub mod crypto;
pub mod nightly;
pub mod s3;
pub mod set;
pub mod sigv4;
#[cfg(windows)]
pub(crate) mod winfs;

pub use nightly::{
    Check, MAX_BUFFERED, ProgressPolicy, Verdict, blocking_jobs, check, check_due, check_with_policy, hash_jobs,
    health_jobs, keygen, reset_blocking_jobs, restore, restore_named, restore_named_with_policy, run_check,
    run_nightly, state_jobs, upload,
};

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

use crate::config::Config;

/// Where a failing step is reported from (`/metrics`, the health answer, the owner's log).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LastRun {
    pub at: i64,
    /// The object that run wrote or read, when it got that far.
    pub object: Option<String>,
    /// Why it failed; never contains a credential (see `s3::S3Error`).
    pub reason: Option<String>,
}

/// What the server remembers between runs, so a restart does not forget the last success, the last
/// failure or when the monthly check last ran. One small JSON file next to the database.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct State {
    pub last_success: Option<LastRun>,
    pub last_failure: Option<LastRun>,
    /// What this server uploaded last: the check compares an object with this, not only with the
    /// manifest stored beside it (a replaced object and a matching manifest would otherwise pass).
    pub last_upload: Option<UploadRecord>,
    /// The last completed monthly check: when, whether it passed, and the object it looked at.
    pub last_check_at: Option<i64>,
    pub last_check_ok: Option<bool>,
    pub last_check_note: Option<String>,
}

/// What this server uploaded last, recorded so a check can tell an object it wrote from one that
/// replaced it in the bucket.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UploadRecord {
    pub object: String,
    pub bytes: u64,
    pub sha256: String,
    /// The digest of the sidecar's exact bytes at upload. The monthly check verifies it before it
    /// parses the sidecar, so a changed restore fact (`op_count`, a size) can never make a broken
    /// backup look verified. Empty for records written before this field existed.
    #[serde(default)]
    pub manifest_sha256: String,
}

/// A version marker for diagnostic text. Older state can carry arbitrary service text. Retain
/// its routing record and timestamps, while dropping old free-form diagnostic fields on read.
const DIAGNOSTIC_FORMAT: u8 = 1;
const MAX_STATE_BYTES: u64 = 1024 * 1024;

const STATE_KEYS: &[&str] = &[
    "last_success",
    "last_failure",
    "last_upload",
    "last_check_at",
    "last_check_ok",
    "last_check_note",
    "diagnostic_format",
    "state_version",
];

#[derive(Default, Deserialize, Serialize)]
struct StoredState<T> {
    #[serde(flatten)]
    state: T,
    #[serde(default)]
    diagnostic_format: u8,
    #[serde(default)]
    state_version: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StateOrigin {
    id: nightly::EntryId,
    version: u64,
    sha256: String,
}

/// A state read together with the identity and version of the file it came from (or `None` when
/// no state file existed yet). Saving requires that the destination still matches what was read.
#[derive(Clone, Debug)]
pub struct LoadedState {
    pub state: State,
    origin: Option<StateOrigin>,
}

fn read_existing_state(path: &Path) -> anyhow::Result<Option<LoadedState>> {
    let metadata = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => anyhow::bail!("the offsite state file could not be inspected"),
    };
    ensure!(metadata.is_file(), "the offsite state destination is not a regular file");
    ensure!(metadata.len() <= MAX_STATE_BYTES, "the offsite state file is unreadable or unrecognized");

    let mut file =
        open_state_readonly(path).map_err(|_| anyhow::anyhow!("the offsite state file could not be read"))?;
    let id = nightly::EntryId::of_handle(&file)
        .ok_or_else(|| anyhow::anyhow!("the offsite state destination is not a regular file"))?;
    let mut bytes = Vec::new();
    let mut limited = (&mut file).take(MAX_STATE_BYTES + 1);
    limited.read_to_end(&mut bytes).map_err(|_| anyhow::anyhow!("the offsite state file could not be read"))?;
    ensure!((bytes.len() as u64) <= MAX_STATE_BYTES, "the offsite state file is unreadable or unrecognized");

    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("the offsite state file is unreadable or unrecognized"))?;
    let Some(map) = value.as_object() else {
        anyhow::bail!("the offsite state file is unreadable or unrecognized");
    };
    ensure!(
        !map.is_empty() && map.keys().all(|key| STATE_KEYS.contains(&key.as_str())),
        "the offsite state file is unreadable or unrecognized"
    );
    let mut stored: StoredState<State> = serde_json::from_value(value)
        .map_err(|_| anyhow::anyhow!("the offsite state file is unreadable or unrecognized"))?;
    if stored.diagnostic_format != DIAGNOSTIC_FORMAT {
        for run in [&mut stored.state.last_success, &mut stored.state.last_failure].into_iter().flatten() {
            run.object = None;
            run.reason = None;
        }
        stored.state.last_check_note = None;
    }
    let sha256 = s3::sha256_hex(&bytes);
    Ok(Some(LoadedState {
        state: stored.state,
        origin: Some(StateOrigin { id, version: stored.state_version, sha256 }),
    }))
}

fn open_state_readonly(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, open};
        Ok(open(path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?.into())
    }
    #[cfg(not(unix))]
    {
        std::fs::File::open(path)
    }
}

fn publish_state_no_replace(temporary: &Path, destination: &Path) -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        let parent = destination.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        let parent_dir = rustix::fs::open(
            parent,
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )?;
        let src = temporary.file_name().ok_or_else(|| std::io::Error::other("missing temp name"))?;
        let dst = destination.file_name().ok_or_else(|| std::io::Error::other("missing state name"))?;
        rustix::fs::renameat_with(&parent_dir, src, &parent_dir, dst, rustix::fs::RenameFlags::NOREPLACE)
            .map_err(std::io::Error::from)
    }
    #[cfg(windows)]
    {
        let src = winfs::path_text(temporary)?;
        let dst = winfs::path_text(destination)?;
        winsafe::MoveFileEx(src, Some(dst), winsafe::co::MOVEFILE::default())
            .map_err(|error| std::io::Error::from_raw_os_error(error.raw() as i32))
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "android", target_vendor = "apple")))]
    {
        std::fs::hard_link(temporary, destination)?;
        let _ = std::fs::remove_file(temporary);
        Ok(())
    }
}

impl LoadedState {
    /// Persist this state only if the destination is still absent (when loaded as missing) or
    /// still holds the exact owned state file identity, content, and version that were read.
    pub fn save(&self, cfg: &Config) -> anyhow::Result<()> {
        let path = State::path(cfg);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let next_version = match &self.origin {
            Some(expected) => {
                let current = read_existing_state(&path)?
                    .ok_or_else(|| anyhow::anyhow!("the offsite state file was removed or replaced"))?;
                ensure!(
                    current.origin.as_ref() == Some(expected),
                    "the offsite state file changed before it could be updated"
                );
                expected.version.checked_add(1).context("offsite state version overflow")?
            }
            None => {
                match path.symlink_metadata() {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Ok(_) => anyhow::bail!("the offsite state destination already exists"),
                    Err(_) => anyhow::bail!("the offsite state file could not be inspected"),
                }
                1
            }
        };

        let temporary = path.with_extension(format!("json.{:016x}.tmp", rand::random::<u64>()));
        let mut file = nightly::create_private_file(&temporary)?;
        let id =
            nightly::EntryId::of_handle(&file).ok_or_else(|| anyhow::anyhow!("cannot identify the new state file"))?;
        let result = (|| -> anyhow::Result<()> {
            let stored =
                StoredState { state: &self.state, diagnostic_format: DIAGNOSTIC_FORMAT, state_version: next_version };
            file.write_all(&serde_json::to_vec_pretty(&stored)?)?;
            file.sync_all()?;
            drop(file);
            ensure!(nightly::EntryId::at(&temporary) == Some(id), "the state temporary file was replaced");
            match &self.origin {
                Some(expected) => {
                    let current = read_existing_state(&path)?
                        .ok_or_else(|| anyhow::anyhow!("the offsite state file was removed or replaced"))?;
                    ensure!(
                        current.origin.as_ref() == Some(expected),
                        "the offsite state file changed before it could be updated"
                    );
                    std::fs::rename(&temporary, &path)?;
                }
                None => {
                    publish_state_no_replace(&temporary, &path)
                        .map_err(|_| anyhow::anyhow!("the offsite state destination appeared before publication"))?;
                }
            }
            Ok(())
        })();
        if result.is_err() && nightly::EntryId::at(&temporary) == Some(id) {
            let _ = std::fs::remove_file(&temporary);
        }
        result
    }
}

impl State {
    pub fn path(cfg: &Config) -> PathBuf {
        cfg.server.data_dir.join("offsite-state.json")
    }

    /// Load the state file together with its identity/version token. A missing file returns an
    /// empty state with no prior origin; an unreadable, non-regular, corrupted, or unrecognized
    /// file returns an error rather than being silently treated as empty.
    pub fn load(cfg: &Config) -> anyhow::Result<LoadedState> {
        Ok(read_existing_state(&Self::path(cfg))?
            .unwrap_or_else(|| LoadedState { state: State::default(), origin: None }))
    }

    pub fn read(cfg: &Config) -> anyhow::Result<State> {
        Ok(Self::load(cfg)?.state)
    }

    /// Write through a temporary file and rename: refuses to overwrite an unreadable, damaged, or
    /// unrelated file at the destination.
    pub fn write(&self, cfg: &Config) -> anyhow::Result<()> {
        let loaded = Self::load(cfg)?;
        LoadedState { state: self.clone(), origin: loaded.origin }.save(cfg)
    }

    /// Note a success, keeping the failure history (a run after a failure clears nothing but the
    /// "last success" pointer).
    pub fn success(&mut self, at: i64, record: UploadRecord) {
        self.last_success = Some(LastRun { at, object: None, reason: None });
        self.last_upload = Some(record);
    }

    pub fn failure(&mut self, at: i64, object: Option<String>, reason: String) {
        self.last_failure = Some(LastRun { at, object, reason: Some(reason) });
    }
}

/// The public half of the configuration, for the health answer: never a credential. The state file
/// is read (and parsed) on a blocking thread: `/admin/health` runs on the server's only async
/// worker, where a slow disk must not pause every other request.
pub async fn health(cfg: &Config) -> serde_json::Value {
    let for_read = cfg.clone();
    let loaded = tokio::task::spawn_blocking(move || {
        nightly::note_health_job();
        State::load(&for_read)
    })
    .await;
    match loaded {
        Ok(Ok(loaded)) => health_from(cfg, &loaded.state),
        _ => {
            let mut value = health_from(cfg, &State::default());
            value["last_check_ok"] = serde_json::json!(false);
            value["last_check_note"] = serde_json::json!("the offsite state file is unreadable or unrecognized");
            value
        }
    }
}

/// The health answer from state already read, for a caller on a blocking thread or a test.
pub fn health_from(cfg: &Config, state: &State) -> serde_json::Value {
    let o = &cfg.offsite;
    // Routing settings can contain accidentally pasted secrets. The recipient is exposed only
    // after decoding it as an age public key. Synthesize notes from status, including for older
    // state files whose free-form diagnostics may still carry sensitive text.
    let recipient = crypto::recipient(&o.recipient).ok().map(|recipient| recipient.to_string());
    serde_json::json!({
        "configured": o.configured(),
        "recipient": if o.configured() { recipient } else { None },
        "path_style": o.path_style,
        "part_bytes": o.part_size().min(nightly::MAX_BUFFERED),
        "last_success_at": state.last_success.as_ref().map(|r| r.at),
        "last_failure_at": state.last_failure.as_ref().map(|r| r.at),
        "last_failure": state.last_failure.as_ref().map(|_| "an offsite upload failed"),
        "last_check_at": state.last_check_at,
        "last_check_ok": state.last_check_ok,
        "last_check_note": state.last_check_ok.map(|ok| if ok {
            "the recorded offsite backup verified"
        } else {
            "the recorded offsite backup did not verify"
        }),
    })
}

/// The offsite manifest, stored as a small JSON object beside the encrypted set
/// (`<prefix>/<server>/<date>-<id>.json`). Everything the monthly check and a restore need to judge
/// the object without decrypting it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    /// 1.
    pub format: u32,
    /// The local snapshot's own id (the random suffix of its directory name).
    pub backup_id: String,
    /// The server instance id, from the snapshot's database (`server_meta.instance_id`).
    pub server_id: String,
    /// When the local snapshot was made (ms since the epoch, from its own manifest).
    pub created_at_ms: i64,
    /// The `age` recipient the set was encrypted to (`age1…`), copied from config at upload time.
    pub recipient: String,
    /// Bytes of `chorus.db` and of the blobs the local manifest lists.
    pub database_bytes: u64,
    pub blob_bytes: u64,
    /// Bytes of the tar stream before encryption, and of the ciphertext (the object's size).
    pub tar_bytes: u64,
    pub ciphertext_bytes: u64,
    /// SHA-256 of the ciphertext, lowercase hex: the monthly check re-reads the object and compares.
    pub ciphertext_sha256: String,
    /// The schema version, `server_meta.epoch`, `max(seq)` and the row count of the backed-up
    /// database, so a restore can compare what it opened with what was sent.
    pub schema_version: u64,
    pub epoch: u64,
    pub max_seq: i64,
    pub op_count: i64,
    /// This build's version (`CARGO_PKG_VERSION`).
    pub server_version: String,
    /// How many multipart parts the object was written in.
    pub parts: usize,
    pub uploaded_at_ms: i64,
    /// The object this describes, relative to the endpoint (`bucket` is implicit).
    pub object: String,
}

impl Manifest {
    pub fn to_json(&self) -> anyhow::Result<Vec<u8>> {
        Ok(serde_json::to_vec_pretty(self)?)
    }

    pub fn from_json(bytes: &[u8]) -> anyhow::Result<Manifest> {
        // A generic message: the sidecar is untrusted on the restore path, and serde's own error can
        // quote the offending value (which may be a credential a service echoed back).
        let manifest: Manifest = serde_json::from_slice(bytes)
            .map_err(|_| anyhow::anyhow!("the offsite manifest is not the expected JSON"))?;
        ensure!(manifest.format == 1, "unsupported offsite manifest format");
        Ok(manifest)
    }
}

/// What one upload produced, for the caller's log and the state file.
#[derive(Clone, Debug)]
pub struct Uploaded {
    pub object: String,
    pub manifest_object: String,
    pub manifest: Manifest,
    /// The digest of the sidecar's exact bytes, recorded so the check can authenticate it before
    /// parsing (a changed `op_count` would otherwise pass every ciphertext comparison).
    pub manifest_sha256: String,
    /// The most bytes the uploader held at once (one part; the assertion in the memory test).
    pub max_buffered: usize,
}

/// Object keys: `<prefix>/<server>/<UTC date>-<backup id>.age`, with the manifest beside it.
pub fn object_keys(o: &crate::config::Offsite, server: &str, created_at_ms: i64, backup_id: &str) -> (String, String) {
    let prefix = o.prefix.trim_matches('/');
    let day = chorus_core::front::civil_date(created_at_ms.div_euclid(86_400_000));
    let stem = format!("{prefix}/{server}/{day}-{backup_id}");
    (format!("{stem}.age"), format!("{stem}.json"))
}

/// The `<UTC date>-<backup id>` stem of a listed object key, for "newest first" and for finding
/// the manifest of an object.
pub fn object_stem(key: &str) -> Option<&str> {
    key.strip_suffix(".age")?.rsplit('/').next()
}

/// A guard that deletes a directory tree when dropped, pass or fail (the brief's rule for tests that
/// make files). It only ever removes what it was given, and only when it looks like a directory.
pub struct Tree(pub PathBuf);

impl Drop for Tree {
    fn drop(&mut self) {
        if self.0.is_dir() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// Escape Unicode control characters in an S3 object key before printing it to a terminal, so a
/// hostile listing cannot inject extra lines or terminal escape sequences.
pub fn format_listed_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for ch in key.chars() {
        if ch.is_control() {
            for escaped in ch.escape_default() {
                out.push(escaped);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// The filesystem directory holding the backup set (for the CLI and tests).
pub fn snapshot_dir(path: &Path) -> anyhow::Result<PathBuf> {
    ensure!(path.is_dir(), "backup snapshot is not a directory");
    Ok(path.to_path_buf())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_omits_raw_routing_values_and_legacy_diagnostics() {
        let marker = "synthetic-health-routing-marker";
        let mut cfg = Config::default();
        cfg.offsite.endpoint = format!("https://storage.example/{marker}");
        cfg.offsite.bucket = marker.into();
        cfg.offsite.prefix = marker.into();
        cfg.offsite.recipient = crypto::keygen().1;
        let state = State {
            last_check_ok: Some(false),
            last_check_note: Some(marker.into()),
            last_failure: Some(LastRun { at: 1, object: None, reason: Some(marker.into()) }),
            last_success: Some(LastRun { at: 2, object: Some(marker.into()), reason: None }),
            ..State::default()
        };
        let health = health_from(&cfg, &state);
        assert_eq!(health["last_check_ok"], false);
        assert_eq!(health["last_success_at"], 2);
        assert!(!health.to_string().contains(marker));

        let root = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = Tree(root.join(format!("offsite-legacy-state-{:016x}", rand::random::<u64>())));
        std::fs::create_dir(&root.0).unwrap();
        cfg.server.data_dir = root.0.clone();
        std::fs::write(State::path(&cfg), serde_json::to_vec(&state).unwrap()).unwrap();
        let legacy = State::read(&cfg).unwrap();
        assert_eq!(legacy.last_check_ok, Some(false));
        assert_eq!(legacy.last_success.as_ref().unwrap().at, 2);
        legacy.write(&cfg).unwrap();
        assert!(!std::fs::read_to_string(State::path(&cfg)).unwrap().contains(marker));
    }

    #[test]
    fn updating_state_never_uses_a_preexisting_temporary_file() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = Tree(target.join(format!("offsite-state-temp-{:016x}", rand::random::<u64>())));
        std::fs::create_dir(&root.0).unwrap();
        let mut cfg = Config::default();
        cfg.server.data_dir = root.0.clone();
        let previous_temporary = State::path(&cfg).with_extension("json.tmp");
        std::fs::write(&previous_temporary, b"someone else's file").unwrap();
        let first = State { last_check_ok: Some(true), ..State::default() };
        first.write(&cfg).unwrap();
        let second = State { last_check_ok: Some(false), ..State::default() };
        second.write(&cfg).unwrap();
        assert_eq!(State::read(&cfg).unwrap().last_check_ok, Some(false));
        assert_eq!(std::fs::read(&previous_temporary).unwrap(), b"someone else's file");
    }

    #[test]
    fn state_writer_preserves_preexisting_unrelated_and_corrupted_files_at_final_name() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = Tree(target.join(format!("offsite-state-foreign-{:016x}", rand::random::<u64>())));
        std::fs::create_dir(&root.0).unwrap();
        let mut cfg = Config::default();
        cfg.server.data_dir = root.0.clone();

        for (label, contents) in [
            ("plain text", b"important operator notes".as_slice()),
            ("corrupted json", b"{\"last_upload\":"),
            ("unrelated json", br#"{"other_tool":"keep me"}"#),
            ("empty object", b"{}"),
        ] {
            std::fs::write(State::path(&cfg), contents).unwrap();
            assert!(State::read(&cfg).is_err(), "{label}: invalid state must not be silently treated as empty");
            let err = State { last_check_ok: Some(true), ..State::default() }.write(&cfg);
            assert!(err.is_err(), "{label}: writer must refuse to overwrite unrecognized/damaged state");
            assert_eq!(
                std::fs::read(State::path(&cfg)).unwrap(),
                contents,
                "{label}: preexisting file at final state path must survive untouched"
            );
        }
    }

    #[test]
    fn state_save_refuses_concurrent_replacement() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = Tree(target.join(format!("offsite-state-concurrent-{:016x}", rand::random::<u64>())));
        std::fs::create_dir(&root.0).unwrap();
        let mut cfg = Config::default();
        cfg.server.data_dir = root.0.clone();

        // Case 1: loaded when missing, then another file appears before save.
        let mut from_missing = State::load(&cfg).unwrap();
        std::fs::write(State::path(&cfg), b"concurrent foreign file").unwrap();
        from_missing.state.last_check_ok = Some(true);
        assert!(from_missing.save(&cfg).is_err(), "must not overwrite a file that appeared after missing load");
        assert_eq!(std::fs::read(State::path(&cfg)).unwrap(), b"concurrent foreign file");

        // Case 2: two readers load v1; writer A updates to v2; writer B's stale save must fail.
        std::fs::remove_file(State::path(&cfg)).unwrap();
        State { last_check_at: Some(1), ..State::default() }.write(&cfg).unwrap();
        let mut reader_a = State::load(&cfg).unwrap();
        let mut reader_b = State::load(&cfg).unwrap();
        reader_a.state.last_check_at = Some(2);
        reader_a.save(&cfg).unwrap();

        reader_b.state.last_check_at = Some(999);
        assert!(reader_b.save(&cfg).is_err(), "stale reader must not overwrite a concurrent update");
        assert_eq!(State::read(&cfg).unwrap().last_check_at, Some(2));
    }

    #[test]
    fn a_manifest_parse_error_never_echoes_a_value() {
        // The sidecar is untrusted in restore (there is no upload record there): a serde error can
        // quote the offending value, so the parse error is generic and no value reaches a diagnostic.
        let token = "synth-token-5f2c";
        let body = format!("{{\"format\":1,\"op_count\":\"{token}\"}}");
        let error = Manifest::from_json(body.as_bytes()).unwrap_err();
        let text = format!("{error:#}");
        assert!(!text.contains(token), "a parse error echoed a value: {text}");
        assert!(text.contains("manifest"), "{text}");

        let bad_format = serde_json::json!({
            "format": 987654,
            "backup_id": "b",
            "server_id": "s",
            "created_at_ms": 0,
            "recipient": "age1x",
            "database_bytes": 0,
            "blob_bytes": 0,
            "tar_bytes": 0,
            "ciphertext_bytes": 0,
            "ciphertext_sha256": "",
            "schema_version": 1,
            "epoch": 1,
            "max_seq": 0,
            "op_count": 0,
            "server_version": "0",
            "parts": 1,
            "uploaded_at_ms": 0,
            "object": "a.age"
        });
        let format_err = format!("{:#}", Manifest::from_json(&serde_json::to_vec(&bad_format).unwrap()).unwrap_err());
        assert!(!format_err.contains("987654"), "unsupported format error echoed untrusted value: {format_err}");
    }

    #[test]
    fn format_listed_key_escapes_control_characters() {
        let hostile = "chorus/srv/2026-11-22-a\nfake-line\r\x1b[31m\u{0085}\t.age";
        let formatted = format_listed_key(hostile);
        assert!(!formatted.chars().any(char::is_control), "{formatted:?}");
        assert!(formatted.contains("\\n"));
        assert!(formatted.contains("\\r"));
        assert!(formatted.contains("\\u{1b}"));
        assert!(formatted.contains("\\t"));
        assert_eq!(format_listed_key("chorus/srv/2026-11-22-abc.age"), "chorus/srv/2026-11-22-abc.age");
    }
}
