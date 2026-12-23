#![allow(dead_code)]
pub mod identity;
pub mod source_scan;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use p256::pkcs8::EncodePublicKey;

/// A fresh data directory for an HTTP test. Tests delete theirs with [`release`]; a run that
/// panicked leaves one behind, so sweep this test's old, randomly named folders when it starts.
pub fn http_test_dir(prefix: &str) -> PathBuf {
    // Cargo's scratch dir for integration tests: under the target dir, set on every platform
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Some(suffix) = name.strip_prefix(prefix).and_then(|s| s.strip_prefix('-')) else { continue };
            if suffix.len() != 16 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age > Duration::from_secs(300));
            if old {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    root.join(format!("{prefix}-{:016x}", rand::random::<u64>()))
}

/// A directory a test owns, removed however the test ends — pass or panic. Declare it **before**
/// whatever holds the database (`let (dir, db) = …`), so it is dropped last; `Drop` closes nothing
/// itself, and on Windows an open file cannot be deleted, so it retries briefly and then says so
/// rather than failing the test that is already unwinding.
pub struct TestDir {
    path: PathBuf,
}

impl TestDir {
    pub fn new(prefix: &str) -> Self {
        let path = http_test_dir(prefix);
        std::fs::create_dir_all(&path).expect("test data directory");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn join(&self, name: impl AsRef<Path>) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        for _ in 0..250 {
            match std::fs::remove_dir_all(&self.path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
                Ok(()) => return,
            }
        }
        eprintln!("test left {} behind: a file in it is still open", self.path.display());
    }
}

/// Let go of a test server's state so its database closes and the data directory can be deleted
/// (Windows won't delete an open file): stop its background tasks, then wait until this is the last
/// handle. Drop the HTTP client first; its keep-alive connections hold the router until they close.
/// Then delete `dir` (if the test made it), which must succeed.
pub async fn release(state: chorus_server::app::AppState, dir: &std::path::Path) {
    state.shutdown();
    for _ in 0..500 {
        if std::sync::Arc::strong_count(&state) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let held = std::sync::Arc::strong_count(&state) - 1;
    assert_eq!(held, 0, "the server state is still held {held} times after shutdown");
    drop(state);
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        other => other.unwrap(),
    }
}

/// Run [check] for every case, a few at a time: for generated worlds that share nothing. A failing case
/// panics on its own thread, which prints its message and then fails the test.
pub fn in_parallel<T: Send>(cases: impl IntoIterator<Item = T>, check: impl Fn(T) + Sync) {
    let cases = std::sync::Mutex::new(cases.into_iter().collect::<Vec<_>>().into_iter());
    let workers = std::thread::available_parallelism().map_or(4, usize::from).clamp(1, 6);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let Some(case) = cases.lock().unwrap().next() else { break };
                    check(case);
                }
            });
        }
    });
}

// ─── shared by the chaos and load harnesses ──────────────────────────────────

pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    pub fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    pub fn pick<T: Clone>(&mut self, v: &[T]) -> Option<T> {
        if v.is_empty() { None } else { Some(v[self.below(v.len() as u64) as usize].clone()) }
    }
    pub fn bytes10(&mut self) -> [u8; 10] {
        let a = self.next().to_le_bytes();
        let b = self.next().to_le_bytes();
        [a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], b[0], b[1]]
    }
}

pub fn toml_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn pubkey(seed: u8) -> String {
    let sk = p256::ecdsa::SigningKey::from_slice(&[seed; 32]).unwrap();
    base64::engine::general_purpose::STANDARD.encode(sk.verifying_key().to_public_key_der().unwrap().as_bytes())
}

// ─── the server process ──────────────────────────────────────────────────────

pub struct ServerProc {
    pub root: PathBuf,
    pub port: u16,
    /// The data directory of each op log: a restore starts a new one.
    pub data: Vec<PathBuf>,
    pub child: Option<Child>,
    pub starts: usize,
    /// Extra lines for the `[server]` table (`metrics = true`).
    pub server_extra: String,
}

impl ServerProc {
    pub fn new(root: PathBuf) -> ServerProc {
        std::fs::create_dir_all(&root).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let s = ServerProc {
            data: vec![root.join("data-0")],
            root,
            port,
            child: None,
            starts: 0,
            server_extra: String::new(),
        };
        s.write_config();
        s
    }

    /// A server on an existing data directory (a seeded database), with extra `[server]` lines.
    pub fn with_data(root: PathBuf, data: PathBuf, server_extra: &str) -> ServerProc {
        let mut s = ServerProc::new(root);
        s.data = vec![data];
        s.server_extra = server_extra.into();
        s.write_config();
        s
    }

    /// Which op log the server is on (bumps with a restore).
    pub fn generation(&self) -> usize {
        self.data.len() - 1
    }

    pub fn config(&self) -> PathBuf {
        self.root.join("chorus.toml")
    }

    pub fn db(&self, generation: usize) -> PathBuf {
        self.data[generation].join("chorus.db")
    }

    pub fn write_config(&self) {
        let toml = format!(
            "[server]\nlisten = \"127.0.0.1:{port}\"\npublic_url = \"http://127.0.0.1:{port}\"\ndata_dir = \"{data}\"\n{extra}\
             [backup]\ndir = \"{backups}\"\n\
             [security]\nrate_per_second = 0\nsync_sockets_per_address = 0\nsync_frames_per_second = 0\n",
            port = self.port,
            data = toml_path(self.data.last().unwrap()),
            extra = self.server_extra,
            backups = toml_path(&self.root.join("backups")),
        );
        std::fs::write(self.config(), toml).unwrap();
    }

    pub fn cli(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_chorus-server"))
            .arg("--config")
            .arg(self.config())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "chorus-server {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    pub fn base(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    pub async fn start(&mut self) {
        assert!(self.child.is_none());
        let log = std::fs::File::create(self.root.join(format!("server-{}.log", self.starts))).unwrap();
        self.starts += 1;
        let child = Command::new(env!("CARGO_BIN_EXE_chorus-server"))
            .arg("--config")
            .arg(self.config())
            .arg("serve")
            .env("RUST_LOG", "warn")
            .stdout(Stdio::from(log.try_clone().unwrap()))
            .stderr(Stdio::from(log))
            .spawn()
            .unwrap();
        self.child = Some(child);
        let http = reqwest::Client::new();
        let url = format!("http://{}/api/v1/server", self.base());
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(r) = http.get(&url).send().await
                && r.status().is_success()
            {
                return;
            }
            assert!(Instant::now() < end, "the server didn't come up (see {})", self.root.display());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// `kill -9` (TerminateProcess on Windows): no graceful shutdown, whatever it was writing.
    pub fn kill(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    pub fn up(&self) -> bool {
        self.child.is_some()
    }
}

impl Drop for ServerProc {
    fn drop(&mut self) {
        self.kill();
    }
}
