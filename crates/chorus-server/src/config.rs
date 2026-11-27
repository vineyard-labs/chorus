//! `chorus.toml` (docs/OPS.md §3). Every option has a default; the file may be missing or empty.

use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: Server,
    pub push: Push,
    pub backup: Backup,
    /// Offsite encrypted backups (D-165, docs/OPS.md): empty by default, which turns them off.
    pub offsite: Offsite,
    pub limits: Limits,
    pub security: Security,
    /// The file this was read from (Chorus Home's settings page writes it back; D-071).
    #[serde(skip)]
    pub source: Option<PathBuf>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    pub listen: String,
    /// Chorus Home (D-071): also listen here with TLS for phones on the home wifi, e.g.
    /// `0.0.0.0:5251`, using a self-signed certificate that invites pin (`tls.rs`).
    pub lan_listen: Option<String>,
    /// A Chorus Home install (D-071, docs/HOME.md): enables the setup and settings routes for
    /// requests from this PC itself. Never set behind a reverse proxy (every request looks local).
    pub home: bool,
    pub public_url: String,
    pub data_dir: PathBuf,
    /// Serve the built web app from this directory (the PWA), if set.
    pub web_dir: Option<PathBuf>,
    /// Released APK + `chorus.json` for in-app updates (M12.3). Default: `android/` next to
    /// `web_dir`.
    pub android_dir: Option<PathBuf>,
    /// Serve `GET /api/v1/metrics` (Prometheus text, aggregate numbers only) to an admin
    /// account's session (OPS.md §7). Off by default: the route answers 404.
    pub metrics: bool,
    /// Read-only WAL connections beside the single writer (D-164), 1..=16.
    pub db_readers: usize,
    /// Async worker count; omitted uses Tokio's one worker per available CPU default.
    pub worker_threads: Option<usize>,
    /// Free space (gibibytes, 1024^3) below which `/metrics` and the health check raise the disk
    /// alarm for the data and backups volumes (D-167). Default 5. 0 turns the alarm off.
    pub disk_alarm_gb: u64,
    /// Bound on one device's queued outgoing data, in accounted bytes (default 131 072 = 128 KiB;
    /// OPS.md §9, SYNC.md §6.6). 0 turns the byte bound off.
    pub sync_queue_bytes: usize,
    /// Bound on one device's queued outgoing ops (default 512). 0 turns the op bound off.
    pub sync_queue_ops: usize,
    /// Pages one catch-up segment may stage before the lane is given back (default 64; a test sets
    /// it small to force many segments). One segment is what a device holds spooled at a time.
    pub sync_catchup_pages: usize,
    /// Catch-up segments spooled across the whole server at once (default 16). A segment past
    /// 64 KiB goes to an unlinked file and holds one of these until it is delivered or dropped, so
    /// a fleet of slow devices cannot fill the disk and the descriptor table (N3 S2/H-2). 0 turns
    /// the bound off.
    pub sync_catchup_spools: usize,
    /// After a socket is closed for not keeping up, its device waits this long before its next
    /// hello, pull or push is admitted; each further slow close doubles it, up to 60 s (default
    /// 5 000). 0 turns the cooldown off. The queue bound closes the socket (SYNC.md 6.3a); this is
    /// what stops a persistently slow device from looping close/reconnect/catch-up through the one
    /// Catch-up lane (A5).
    pub sync_cooldown_ms: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Push {
    pub ntfy_url: Option<String>,
    pub ntfy_token: Option<String>,
    /// A Firebase service-account JSON: phones without a push app get instant push through FCM
    /// (fcm.rs, D-096). Readable by the service only.
    pub fcm_service_account: Option<PathBuf>,
    /// Pushes sent at once, one per device (SCALING §2), 1..=64. Default 4.
    pub concurrency: Option<usize>,
    /// Seconds one push may take before it counts as a failed push, 1..=300. Default 10.
    pub timeout_seconds: Option<u64>,
}

/// How the notifier sends a batch (SCALING §2), with their defaults applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PushLimits {
    pub concurrency: usize,
    pub timeout: std::time::Duration,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Backup {
    pub dir: Option<PathBuf>,
    pub time: String,
    pub keep_daily: u32,
    pub keep_weekly: u32,
    pub keep_monthly: u32,
}

/// Offsite encrypted backups (D-165): the nightly snapshot set is aged to `recipient` and sent to
/// S3-compatible storage. All fields empty means off. The credentials never live in this file:
/// either the environment variables named here, or a file whose first line is the access key id and
/// second the secret (an optional third line is a session token), readable by the service only.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Offsite {
    /// The service endpoint, without the bucket: `https://s3.example`, `http://127.0.0.1:9000`.
    pub endpoint: String,
    pub bucket: String,
    pub region: String,
    /// The key prefix objects live under (`<prefix>/<server>/<date>-<backup id>-<attempt>.age`).
    pub prefix: String,
    /// Path-style URLs (`endpoint/bucket/key`), as MinIO and most self-hosted gateways prefer;
    /// false for virtual-host style (`bucket.endpoint/key`).
    pub path_style: bool,
    /// The owner's `age` public key (`age1…`). The private half never reaches the server.
    pub recipient: String,
    /// A file with the credentials, one per line: access key id, secret, optional session token.
    pub credentials_file: String,
    /// Environment variables to read the credentials from instead (both must be set).
    pub access_key_env: String,
    pub secret_key_env: String,
    pub session_token_env: String,
    /// Multipart part size in bytes (5 MiB minimum on real providers; the last part may be smaller).
    /// Config validation refuses a value below 5 MiB or not a multiple of 64 KiB; the uploader caps
    /// the part it holds at `offsite::MAX_BUFFERED` (8 MiB), and the health answer reports that
    /// effective size.
    pub part_bytes: u64,
}

impl Default for Offsite {
    fn default() -> Self {
        Offsite {
            endpoint: String::new(),
            bucket: String::new(),
            region: "us-east-1".into(),
            prefix: "chorus".into(),
            path_style: true,
            recipient: String::new(),
            credentials_file: String::new(),
            access_key_env: "CHORUS_S3_ACCESS_KEY_ID".into(),
            secret_key_env: "CHORUS_S3_SECRET_ACCESS_KEY".into(),
            session_token_env: "CHORUS_S3_SESSION_TOKEN".into(),
            part_bytes: 8 * 1024 * 1024,
        }
    }
}

/// D-464 (Astra R2-13): every request to storage carries a signed authorization and, with temporary
/// credentials, the session token in its headers; age protects the backup body, not those. Plain
/// `http://` is for a storage server on this machine (MinIO, the test stand-in): a loopback address
/// or `localhost`. Every other endpoint must be `https://`.
pub fn endpoint_transport_ok(url: &reqwest::Url) -> bool {
    match url.scheme() {
        "https" => true,
        "http" => url.host_str().is_some_and(|host| {
            let host = host.trim_start_matches('[').trim_end_matches(']');
            host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
        }),
        _ => false,
    }
}

/// The refusal for a plain-HTTP remote endpoint (D-464).
pub const PLAIN_HTTP_REMOTE: &str = "offsite.endpoint must be https:// (plain http:// is allowed only for a storage server on this machine: a \
     loopback address or localhost)";

/// The one refusal for a routing value that looks like a secret: fixed text, never the value.
pub const ROUTING_SECRET: &str = "offsite.prefix, offsite.bucket or offsite.endpoint looks like a secret (an age \
                                  private key or a credential); nothing is sent to storage with it";

/// Does one piece of a prefix or bucket look like a generated secret: an AWS access key id, or a
/// long run of letters and digits mixed (an API key, a token, a hash)? Endpoints are not judged by
/// shape: a provider account id in a hostname is not a secret.
fn secret_shaped(token: &str) -> bool {
    let key_id = token.len() == 20
        && (token.starts_with("AKIA") || token.starts_with("ASIA"))
        && token.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    let long_random = token.len() >= 32
        && token.bytes().any(|b| b.is_ascii_digit())
        && token.bytes().any(|b| b.is_ascii_alphabetic());
    key_id || long_random
}

impl Offsite {
    /// Do the routing values (prefix, bucket, endpoint) carry something secret: an age identity
    /// (`AGE-SECRET-KEY-1…`, any case), one of `credentials` (the active access key, secret and
    /// session token, when the caller has them), or, in the prefix or bucket, a secret-shaped piece?
    /// The one answer config validation and the storage client both ask (Astra R2-4).
    pub fn routing_carries_secret(&self, credentials: &[&str]) -> bool {
        [(&self.prefix, true), (&self.bucket, true), (&self.endpoint, false)].iter().any(|(field, by_shape)| {
            field.to_ascii_lowercase().contains("age-secret-key-")
                || credentials.iter().any(|secret| secret.len() >= 8 && field.contains(secret))
                || (*by_shape && field.split(|c: char| !c.is_ascii_alphanumeric()).any(secret_shaped))
        })
    }

    /// Offsite backups run only when all three of endpoint, bucket and recipient are set.
    pub fn configured(&self) -> bool {
        !self.endpoint.trim().is_empty() && !self.bucket.trim().is_empty() && !self.recipient.trim().is_empty()
    }

    pub fn part_size(&self) -> usize {
        self.part_bytes.clamp(64 * 1024, 512 * 1024 * 1024) as usize
    }

    /// A real S3 provider needs every part but the last to be at least 5 MiB, and the uploader's
    /// memory bound is one part plus one 64 KiB chunk, so a part is a whole number of chunks. The
    /// endpoint may not carry credentials or a query/fragment: this client signs the path it is
    /// given, and the health answer must never echo a URL's secrets.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.part_bytes >= 5 * 1024 * 1024, "offsite.part_bytes must be at least 5 MiB");
        anyhow::ensure!(self.part_bytes.is_multiple_of(64 * 1024), "offsite.part_bytes must be a multiple of 64 KiB");
        // N1: `offsite receipts` prints `--object <key>` for the owner to paste into a shell, so the
        // prefix (the only part of a key an operator writes) must not carry a space or a metacharacter.
        anyhow::ensure!(
            self.prefix.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/')),
            "offsite.prefix may contain only letters, digits, '.', '_', '-' and '/'"
        );
        // N1 continued and D-459 (a): the key is signed as written and printed for pasting. A `-`
        // at the start reads as a flag; `.`/`..`/empty segments are normalized by the HTTP client
        // but not by the signature (SignatureDoesNotMatch), or escape the bucket in a path-style
        // URL. An empty prefix (or only slashes) is valid: the objects sit at the bucket root.
        // Astra R2-4: the prefix and bucket go to storage in every key, into receipts and the CLI
        // output; a pasted private key or credential must never get there. Fixed text, no echo.
        anyhow::ensure!(!self.routing_carries_secret(&[]), "{ROUTING_SECRET}");
        let trimmed = self.prefix.trim_matches('/');
        if !trimmed.is_empty() {
            anyhow::ensure!(!trimmed.starts_with('-'), "offsite.prefix must not start with '-'");
            anyhow::ensure!(
                !trimmed.split('/').any(|segment| segment.is_empty() || segment == "." || segment == ".."),
                "offsite.prefix must not contain empty, '.' or '..' segments"
            );
        }
        if !self.endpoint.trim().is_empty() {
            let url = reqwest::Url::parse(self.endpoint.trim())
                .map_err(|_| anyhow::anyhow!("offsite.endpoint is not a valid URL"))?;
            anyhow::ensure!(
                url.username().is_empty() && url.password().is_none(),
                "offsite.endpoint must not carry a username or password"
            );
            anyhow::ensure!(
                url.query().is_none() && url.fragment().is_none(),
                "offsite.endpoint must not carry a query or fragment"
            );
            anyhow::ensure!(endpoint_transport_ok(&url), "{PLAIN_HTTP_REMOTE}");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub max_blob_mb: u64,
    pub snapshot_threshold: u64,
    pub session_days: u64,
    /// Per-account stored-file quota in MiB (D-167): what one account may upload or hold. 0 means
    /// no limit. A per-account override is set from the admin CLI (`account quota`).
    pub blob_quota_mb: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Security {
    pub tailscale_whois: bool,
    /// Legacy switch: `true` means `webhook_targets = "any"`.
    pub webhooks_allow_external: bool,
    /// Where webhooks may point (API.md §7). Default `internal` (a tailnet/LAN install); a public
    /// server (deploy/linux) uses `public`, so accounts can't reach the host's own services.
    pub webhook_targets: Option<WebhookTargets>,
    /// API requests per credential (token or session, else client address): burst size and
    /// sustained rate (API.md §1; default 50 and 10/s). `rate_per_second = 0` turns limits off.
    pub rate_burst: Option<u32>,
    pub rate_per_second: Option<f64>,
    /// Open sync sockets per account (default 20); a new one closes the oldest with
    /// `too_many_connections`. 0 = no limit.
    pub sync_sockets_per_account: Option<u32>,
    /// Sync sockets per client address that haven't signed in yet (default 30); more are refused
    /// with 429. 0 = no limit.
    pub sync_sockets_per_address: Option<u32>,
    /// Frames a sync socket may send: burst and sustained rate (default 200 and 50/s); over it,
    /// the socket is closed with `rate_limited`. `sync_frames_per_second = 0` turns it off.
    pub sync_frame_burst: Option<u32>,
    pub sync_frames_per_second: Option<f64>,
}

/// Sync socket limits (OPS.md §9), with their defaults applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyncLimits {
    pub per_account: usize,
    pub per_address: usize,
    pub frame_burst: f64,
    pub frames_per_second: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookTargets {
    /// Tailnet and LAN addresses only (never loopback: the host's own admin ports).
    #[default]
    Internal,
    /// Globally routable addresses only: for a server on the public internet.
    Public,
    /// Anything, including loopback (tests, or an owner who knows what's listening).
    Any,
}

impl Security {
    pub fn rate(&self) -> (u32, f64) {
        (self.rate_burst.unwrap_or(50), self.rate_per_second.unwrap_or(10.0))
    }

    pub fn sync_limits(&self) -> SyncLimits {
        SyncLimits {
            per_account: self.sync_sockets_per_account.unwrap_or(20) as usize,
            per_address: self.sync_sockets_per_address.unwrap_or(30) as usize,
            frame_burst: f64::from(self.sync_frame_burst.unwrap_or(200).max(1)),
            frames_per_second: self.sync_frames_per_second.unwrap_or(50.0),
        }
    }

    pub fn webhook_targets(&self) -> WebhookTargets {
        self.webhook_targets.unwrap_or(if self.webhooks_allow_external {
            WebhookTargets::Any
        } else {
            WebhookTargets::Internal
        })
    }
}

impl Default for Server {
    fn default() -> Self {
        Server {
            listen: "127.0.0.1:5250".into(),
            lan_listen: None,
            home: false,
            public_url: "http://127.0.0.1:5250".into(),
            data_dir: PathBuf::from("data"),
            web_dir: None,
            android_dir: None,
            metrics: false,
            db_readers: 2,
            worker_threads: None,
            disk_alarm_gb: 5,
            sync_queue_bytes: 128 * 1024,
            sync_queue_ops: 512,
            sync_catchup_pages: 64,
            sync_catchup_spools: 16,
            sync_cooldown_ms: 5_000,
        }
    }
}

impl Push {
    pub fn limits(&self) -> PushLimits {
        PushLimits {
            concurrency: self.concurrency.unwrap_or(4).clamp(1, 64),
            timeout: std::time::Duration::from_secs(self.timeout_seconds.unwrap_or(10).clamp(1, 300)),
        }
    }
}

impl Default for Backup {
    fn default() -> Self {
        Backup { dir: None, time: "04:00".into(), keep_daily: 14, keep_weekly: 8, keep_monthly: 12 }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_blob_mb: 100, snapshot_threshold: 20_000, session_days: 30, blob_quota_mb: 1024 }
    }
}

impl Config {
    pub fn android_dir(&self) -> Option<PathBuf> {
        self.server
            .android_dir
            .clone()
            .or_else(|| self.server.web_dir.as_ref().and_then(|w| w.parent()).map(|p| p.join("android")))
    }

    /// Load from a file if it exists; otherwise defaults.
    pub fn load(path: Option<&Path>) -> anyhow::Result<Config> {
        let Some(path) = path else { return Ok(Config::default()) };
        if !path.exists() {
            return Ok(Config::default());
        }
        let text =
            std::fs::read_to_string(path).map_err(|_| anyhow::anyhow!("could not read the configuration file"))?;
        let mut cfg: Config = toml::from_str(&text).map_err(|error| match error.span() {
            Some(span) => {
                let (line, column) = toml_line_col(&text, span.start);
                anyhow::anyhow!("invalid configuration TOML at line {line}, column {column}")
            }
            None => anyhow::anyhow!("invalid configuration TOML"),
        })?;
        cfg.offsite.validate()?;
        cfg.source = Some(path.to_path_buf());
        Ok(cfg)
    }

    /// Development profile (docs/OPS.md §8): port 5251, data in ./data-dev.
    pub fn dev() -> Config {
        let mut c = Config::default();
        c.server.listen = "127.0.0.1:5251".into();
        c.server.public_url = "http://127.0.0.1:5252".into();
        c.server.data_dir = PathBuf::from("data-dev");
        c
    }

    pub fn db_path(&self) -> PathBuf {
        self.server.data_dir.join("chorus.db")
    }

    pub fn blob_dir(&self) -> PathBuf {
        self.server.data_dir.join("blobs")
    }

    pub fn backup_dir(&self) -> PathBuf {
        self.backup.dir.clone().unwrap_or_else(|| self.server.data_dir.join("backups"))
    }
}

fn toml_line_col(text: &str, byte_offset: usize) -> (usize, usize) {
    let mut line = 1usize;
    let mut column = 1usize;
    for (index, ch) in text.char_indices() {
        if index >= byte_offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    (line, column)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ops_example_and_defaults() {
        let c: Config = toml::from_str(
            r#"
            [server]
            listen = "127.0.0.1:5250"
            public_url = "https://chorus.vayne.garden"
            data_dir = "C:/Users/pcuser/selfhost/chorus/data"
            [push]
            ntfy_url = "https://ntfy.vayne.garden"
            [backup]
            keep_daily = 7
            "#,
        )
        .unwrap();
        assert_eq!(c.backup.keep_daily, 7);
        assert_eq!(c.backup.keep_weekly, 8);
        assert_eq!(c.limits.max_blob_mb, 100);
        assert!(toml::from_str::<Config>("[server]\nlisten_on = 1").is_err(), "typos are errors");
        let limits = c.security.sync_limits();
        assert_eq!((limits.per_account, limits.per_address), (20, 30));
        assert_eq!((limits.frame_burst, limits.frames_per_second), (200.0, 50.0));
    }

    #[test]
    fn config_load_errors_omit_source_lines_values_and_paths() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let path_marker = "synthetic-cfg-path-marker";
        let value_marker = "synthetic-cfg-secret-value";
        let root = crate::private_fs::Tree(target.join(format!("cfg-{path_marker}-{:016x}", rand::random::<u64>())));
        std::fs::create_dir(&root.0).unwrap();

        let bad_type = root.0.join("bad-type.toml");
        std::fs::write(&bad_type, format!("[offsite]\npart_bytes = \"{value_marker}\"\n")).unwrap();
        let error = format!("{:#}", Config::load(Some(&bad_type)).unwrap_err());
        assert!(!error.contains(value_marker), "config parse error echoed raw value: {error}");
        assert!(!error.contains(path_marker), "config parse error echoed path: {error}");
        assert!(error.contains("line 2"), "config parse error should report location: {error}");

        let bad_syntax = root.0.join("bad-syntax.toml");
        std::fs::write(&bad_syntax, format!("[offsite]\nrecipient = \"{value_marker}\n")).unwrap();
        let error = format!("{:#}", Config::load(Some(&bad_syntax)).unwrap_err());
        assert!(!error.contains(value_marker), "config syntax error echoed raw source line: {error}");
        assert!(!error.contains(path_marker), "config syntax error echoed path: {error}");
    }

    /// SCALING §2: the notifier's push batch has bounds that suit one core, and values outside the
    /// documented ranges are clamped rather than refused (a config typo must not stop the server).
    #[test]
    fn push_limits_default_for_one_core_and_clamp() {
        let limits = Push::default().limits();
        assert_eq!(limits.concurrency, 4);
        assert_eq!(limits.timeout, std::time::Duration::from_secs(10));
        let c: Config = toml::from_str(
            r#"
            [push]
            concurrency = 9
            timeout_seconds = 2
            "#,
        )
        .unwrap();
        assert_eq!(c.push.limits(), PushLimits { concurrency: 9, timeout: std::time::Duration::from_secs(2) });
        let c: Config = toml::from_str("[push]\nconcurrency = 0\ntimeout_seconds = 0").unwrap();
        assert_eq!(c.push.limits(), PushLimits { concurrency: 1, timeout: std::time::Duration::from_secs(1) });
        let c: Config = toml::from_str("[push]\nconcurrency = 400\ntimeout_seconds = 9000").unwrap();
        assert_eq!(c.push.limits(), PushLimits { concurrency: 64, timeout: std::time::Duration::from_secs(300) });
    }
}

impl Server {
    pub fn runtime(&self) -> anyhow::Result<tokio::runtime::Runtime> {
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        if let Some(n) = self.worker_threads {
            anyhow::ensure!(n > 0, "server.worker_threads must be positive");
            builder.worker_threads(n);
        }
        Ok(builder.enable_all().build()?)
    }
}

#[cfg(test)]
mod runtime_tests {
    use super::*;
    #[test]
    fn worker_count_is_optional_and_zero_is_rejected() {
        let mut server = Server::default();
        assert!(server.worker_threads.is_none());
        server.worker_threads = Some(0);
        assert!(server.runtime().is_err());
        server.worker_threads = Some(1);
        assert_eq!(server.runtime().unwrap().metrics().num_workers(), 1);
    }

    #[test]
    fn offsite_part_size_is_at_least_five_mib_and_a_whole_number_of_chunks() {
        let mut offsite = Offsite::default();
        assert!(offsite.validate().is_ok(), "the default 8 MiB is valid");
        for (bytes, ok) in [
            (5 * 1024 * 1024, true),
            (8 * 1024 * 1024, true),
            (9 * 1024 * 1024 + 64 * 1024, true),
            (5 * 1024 * 1024 + 1, false),
            (1024 * 1024, false),
        ] {
            offsite.part_bytes = bytes;
            assert_eq!(offsite.validate().is_ok(), ok, "{bytes}");
        }
    }

    /// N1: the receipts print `--object <key>` for the owner to paste, so the prefix cannot carry a
    /// space or a shell metacharacter.
    #[test]
    fn an_offsite_prefix_must_be_safe_to_paste() {
        let mut offsite = Offsite::default();
        assert!(offsite.validate().is_ok(), "the default prefix is valid");
        for good in ["", "chorus", "a/b.c_d-e", "backups/chorus-2"] {
            offsite.prefix = good.into();
            assert!(offsite.validate().is_ok(), "{good}");
        }
        for bad in ["a b", "x;rm -rf /", "$(id)", "quote'", "back\\slash", "tab\there", "tilde~"] {
            offsite.prefix = bad.into();
            assert!(offsite.validate().is_err(), "{bad}");
        }
    }

    /// D-464 (Astra R2-13): a remote endpoint must be HTTPS; plain HTTP only on loopback.
    #[test]
    fn a_remote_plain_http_endpoint_is_refused() {
        let mut offsite = Offsite::default();
        for bad in
            ["http://s3.example.net", "http://10.0.0.5:9000", "http://[::2]:9000", "http://127.0.0.1.example.net"]
        {
            offsite.endpoint = bad.into();
            assert_eq!(offsite.validate().unwrap_err().to_string(), PLAIN_HTTP_REMOTE, "{bad}");
        }
        for good in [
            "https://s3.example.net",
            "http://127.0.0.1:9000",
            "http://127.9.9.9:9000",
            "http://localhost:9000",
            "http://LOCALHOST",
            "http://[::1]:9000",
        ] {
            offsite.endpoint = good.into();
            assert!(offsite.validate().is_ok(), "{good}");
        }
    }

    /// Astra R2-4: a private age identity (any case), an access key id, a long token or one of the
    /// active credentials in a routing value is refused with fixed text that does not echo it.
    #[test]
    fn a_secret_in_a_routing_value_is_refused_without_echoing_it() {
        let (identity, _) = crate::offsite::crypto::keygen();
        let identity = identity.to_string();
        let mut offsite = Offsite::default();
        for bad in [
            identity.clone(),
            identity.to_ascii_lowercase(),
            format!("backups/{}", identity.to_ascii_lowercase()),
            "AKIAABCDEFGHIJKLMNOP".to_string(),
            "chorus/9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".to_string(),
        ] {
            offsite.prefix = bad.clone();
            let error = offsite.validate().unwrap_err().to_string();
            assert_eq!(error, ROUTING_SECRET);
            assert!(!error.contains(&bad[bad.len() - 12..]), "{error}");
            offsite.prefix = "chorus".into();
            offsite.bucket = bad.clone();
            assert!(offsite.validate().is_err(), "a bucket is a routing value too");
            offsite.bucket = String::new();
        }
        offsite.endpoint = format!("https://s3.example.net/{}", identity.to_ascii_lowercase());
        assert!(offsite.validate().is_err(), "and so is an endpoint");
        // a provider account id in a hostname is not a secret by its shape alone
        offsite.endpoint = "https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com".into();
        assert!(offsite.validate().is_ok());
        // an active credential anywhere in a routing value
        offsite.prefix = "backups/SyntheticToken1".into();
        assert!(offsite.validate().is_ok(), "not secret-shaped by itself");
        assert!(offsite.routing_carries_secret(&["SyntheticToken1"]));
        for good in ["chorus", "backups/chorus-2", "a/b.c_d-e", ""] {
            offsite.prefix = good.into();
            assert!(!offsite.routing_carries_secret(&["SyntheticToken1"]), "{good}");
        }
    }

    /// D-459 (a): a key is signed as written and printed for pasting, so the prefix cannot contain
    /// segments the HTTP client normalizes (`SignatureDoesNotMatch`, or an escape from the bucket)
    /// or begin with `-` (clap reads the printed `--object` value as a flag).
    #[test]
    fn offsite_prefix_rejects_dot_segments_empty_segments_and_leading_dash() {
        let mut offsite = Offsite::default();
        for bad in [".", "..", "a/../b", "./chorus", "a//b", "-chorus", "--help", "/-chorus"] {
            offsite.prefix = bad.into();
            assert!(offsite.validate().is_err(), "{bad}");
        }
        // An empty or slash-only prefix is still valid: the objects sit at the bucket root, and
        // `object_key` omits the leading separator for it.
        for good in ["", "/", "//", "chorus", "a/b.c_d-e", "/backups/chorus-2/"] {
            offsite.prefix = good.into();
            assert!(offsite.validate().is_ok(), "{good}");
        }
    }
}
