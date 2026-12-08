//! `chorus.toml` (docs/OPS.md §3). Every option has a default; the file may be missing or empty.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// The one warning an older `[offsite]` section gets (D-466): the uploads are parked and the
/// section configures nothing. Fixed text: it never repeats a value from the file.
pub const PARKED_OFFSITE: &str = "the [offsite] section is ignored: offsite backups are parked (D-466) and this build makes \
                                 local backups only; copy the backup directory off the machine yourself until then (OPS §5)";

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: Server,
    pub push: Push,
    pub backup: Backup,
    /// Offsite backups are parked (D-466): this field only recognises an older config's `[offsite]`
    /// section so the server starts with a warning instead of refusing an unknown key. Nothing here
    /// is read as a setting; see [`Config::load`].
    pub offsite: Option<toml::Value>,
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
        cfg.source = Some(path.to_path_buf());
        if cfg.has_parked_offsite_section() {
            // D-466: offsite uploads are parked. An older config must still start, and its local
            // backups must run exactly as before; say plainly that the section is doing nothing.
            // The service units set RUST_LOG=info, so the trace reaches the log there; a CLI run
            // with no filter would drop it, so say it on stderr in that case too.
            if tracing::enabled!(tracing::Level::WARN) {
                tracing::warn!("{PARKED_OFFSITE}");
            } else {
                eprintln!("warning: {PARKED_OFFSITE}");
            }
        }
        Ok(cfg)
    }

    /// Does this config still carry an `[offsite]` section an older build wrote? It is ignored
    /// (D-466); the warning above is the only effect.
    pub fn has_parked_offsite_section(&self) -> bool {
        self.offsite.as_ref().is_some_and(|section| !section.as_table().is_some_and(toml::Table::is_empty))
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
        std::fs::write(&bad_type, format!("[server]\ndb_readers = \"{value_marker}\"\n")).unwrap();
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

    /// D-466: offsite uploads are parked, but an older config that still has an `[offsite]` section
    /// must load, be ignored and let the local backups run unchanged.
    #[test]
    fn a_parked_offsite_section_is_recognised_and_ignored() {
        let section: Config =
            toml::from_str("[offsite]\nendpoint = \"https://s3.example.net\"\npart_bytes = 8388608\nregion = 1")
                .unwrap();
        assert!(section.has_parked_offsite_section());
        assert!(section.offsite.is_some());
        let empty: Config = toml::from_str("[offsite]").unwrap();
        assert!(!empty.has_parked_offsite_section(), "an empty section has nothing to warn about");
        let none: Config = toml::from_str("").unwrap();
        assert!(!none.has_parked_offsite_section());
        assert!(!Config::default().has_parked_offsite_section());
        assert!(PARKED_OFFSITE.contains("parked") && PARKED_OFFSITE.contains("ignored"), "{PARKED_OFFSITE}");
    }
}
