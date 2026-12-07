use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

fn fixture_bytes(path: &Path) -> u64 {
    fs::read_dir(path)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| match entry.metadata() {
            Ok(metadata) if metadata.is_dir() => fixture_bytes(&entry.path()),
            Ok(metadata) => metadata.len(),
            Err(_) => 0,
        })
        .sum()
}

#[cfg(target_os = "linux")]
struct HandleSampler;

#[cfg(target_os = "linux")]
impl HandleSampler {
    fn new() -> Self {
        Self
    }

    fn count(&mut self) -> usize {
        // Exclude this iteration's directory descriptor.
        fs::read_dir("/proc/self/fd").unwrap().count() - 1
    }
}

#[cfg(windows)]
struct HandleSampler {
    worker: std::process::Child,
    commands: Option<std::process::ChildStdin>,
    samples: std::io::BufReader<std::process::ChildStdout>,
}

#[cfg(windows)]
impl HandleSampler {
    fn new() -> Self {
        // The stdlib Windows binding samples the parent process without adding an unsafe
        // dependency to the Rust server. Keep one subprocess for the whole measured phase.
        const PROGRAM: &str = r#"
import ctypes as c
import sys
from ctypes import wintypes as w

kernel = c.WinDLL("kernel32", use_last_error=True)
kernel.OpenProcess.argtypes = [w.DWORD, w.BOOL, w.DWORD]
kernel.OpenProcess.restype = w.HANDLE
kernel.GetProcessHandleCount.argtypes = [w.HANDLE, c.POINTER(w.DWORD)]
kernel.GetProcessHandleCount.restype = w.BOOL
kernel.CloseHandle.argtypes = [w.HANDLE]
handle = kernel.OpenProcess(0x1000, False, int(sys.argv[1]))
if not handle:
    raise c.WinError(c.get_last_error())
try:
    for _ in sys.stdin:
        count = w.DWORD()
        if not kernel.GetProcessHandleCount(handle, c.byref(count)):
            raise c.WinError(c.get_last_error())
        print(count.value, flush=True)
finally:
    kernel.CloseHandle(handle)
"#;
        let mut worker = std::process::Command::new("python")
            .args(["-u", "-c", PROGRAM, &std::process::id().to_string()])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("Windows handle sampling requires Python 3 on PATH");
        let commands = worker.stdin.take();
        let samples = std::io::BufReader::new(worker.stdout.take().unwrap());
        Self { worker, commands, samples }
    }

    fn count(&mut self) -> usize {
        use std::io::BufRead;
        writeln!(self.commands.as_mut().unwrap()).unwrap();
        let mut line = String::new();
        self.samples.read_line(&mut line).unwrap();
        line.trim().parse().expect("Windows sampler did not return a handle count")
    }
}

#[cfg(windows)]
impl Drop for HandleSampler {
    fn drop(&mut self) {
        drop(self.commands.take());
        let _ = self.worker.wait();
    }
}

fn measure_resources<T>(fixture: &Path, cfg: &Config, label: &str, action: impl FnOnce() -> T) -> T {
    let finished = AtomicBool::new(false);
    let (ready, waiting) = std::sync::mpsc::sync_channel(0);
    let before_disk = fixture_bytes(fixture);
    let mut handles = HandleSampler::new();
    let before_handles = handles.count();
    std::thread::scope(|scope| {
        let writers = scope.spawn(|| {
            let conn = Connection::open(cfg.db_path()).unwrap();
            conn.busy_timeout(Duration::ZERO).unwrap();
            let mut peak = Duration::ZERO;
            let mut last_free = Instant::now();
            ready.send(()).unwrap();
            while !finished.load(Ordering::Acquire) {
                match conn.execute_batch("BEGIN IMMEDIATE; ROLLBACK") {
                    Ok(()) => last_free = Instant::now(),
                    Err(rusqlite::Error::SqliteFailure(code, _)) if code.code == rusqlite::ErrorCode::DatabaseBusy => {
                        peak = peak.max(last_free.elapsed());
                    }
                    Err(error) => panic!("sampling writer contention: {error}"),
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            peak
        });
        let stopped = &finished;
        let resources = scope.spawn(move || {
            let mut disk = before_disk;
            let mut peak_handles = before_handles;
            while !stopped.load(Ordering::Acquire) {
                peak_handles = peak_handles.max(handles.count());
                disk = disk.max(fixture_bytes(fixture));
                std::thread::sleep(Duration::from_millis(3));
            }
            (disk, peak_handles, handles)
        });
        waiting.recv().unwrap();
        crate::backup_resource_probe::begin();
        let start = Instant::now();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(action));
        let elapsed = start.elapsed();
        let [capture, pool, finisher, upload, binding] = crate::backup_resource_probe::finish();
        finished.store(true, Ordering::Release);
        let busy = writers.join().unwrap();
        let (disk, peak_handles, mut handles) = resources.join().unwrap();
        let after_disk = fixture_bytes(fixture);
        let after_handles = handles.count();
        eprintln!(
            "{label}: wall_ms={:.2} sqlite_busy_peak_sample_ms={:.2} disk_bytes={before_disk}/{}/{after_disk} handles={before_handles}/{}/{after_handles}",
            elapsed.as_secs_f64() * 1000.0,
            busy.as_secs_f64() * 1000.0,
            disk.max(after_disk),
            peak_handles.max(after_handles),
        );
        eprintln!(
            "  measured lock peaks (ms): capture={capture:.2} pool={pool:.2} finisher={finisher:.2} upload-purge={upload:.2} binding-writer={binding:.2}"
        );
        result.unwrap_or_else(|payload| std::panic::resume_unwind(payload))
    })
}

#[test]
#[ignore = "repeatable native backup, purge and pool-switch resource measurements"]
fn d7_predeploy_resources() {
    const ROWS: u32 = 30_000;
    const ATTACHMENTS: u32 = 96;
    const ATTACHMENT_BYTES: usize = 512 * 1024;
    let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let tree = private_fs::Tree(target.join(format!("d7-resource-check-{:016x}", rand::random::<u64>())));

    let mut cfg = Config::default();
    cfg.server.data_dir = tree.0.join("live");
    cfg.backup.dir = Some(tree.0.join("pool-a"));
    let mut conn = crate::open_and_migrate(&cfg).unwrap();
    let payload = serde_json::json!({"text": "ordinary fixture journal and chat words ".repeat(30)}).to_string();
    {
        let tx = conn.transaction().unwrap();
        {
            let mut insert = tx.prepare(
                "INSERT INTO op(seq,id,scope,kind,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at)
                 VALUES (?1,?2,'account:fixture','noop',?3,'0:0:0','fixture','fixture',?1,?1,0,?1)"
            ).unwrap();
            for seq in 1..=ROWS {
                insert.execute(rusqlite::params![seq, format!("fixture-{seq}"), payload]).unwrap();
            }
        }
        tx.commit().unwrap();
    }
    let mut bytes = vec![0x5a; ATTACHMENT_BYTES];
    let mut erased_hash = String::new();
    for index in 0..ATTACHMENTS {
        bytes[..4].copy_from_slice(&index.to_le_bytes());
        erased_hash = add_attachment_bytes(&cfg, &bytes);
    }
    let erased_text = "private d7 resource fixture to erase";
    let id = format!("fixture-{ROWS}");
    conn.execute(
        "UPDATE op SET payload = ?1 WHERE id = ?2",
        rusqlite::params![serde_json::json!({"text": erased_text, "blob_hash": &erased_hash}).to_string(), id],
    )
    .unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    eprintln!(
        "fixture: op_rows={ROWS} op_payload_bytes={} attachments={ATTACHMENTS} attachment_bytes={ATTACHMENT_BYTES}",
        payload.len()
    );

    let failed_backup = measure_resources(&tree.0, &cfg, "backup with injected storage exhaustion", || {
        create_with(&cfg, None, |_| Err(std::io::ErrorKind::StorageFull.into()))
    });
    assert!(failed_backup.is_err());
    assert!(snapshots_before_purge(&cfg).0.is_empty());
    assert!(snapshots_before_purge(&cfg).2.is_empty());
    eprintln!("backup failure cleanup: no published snapshot or unfinished writer stage");

    let snapshot = measure_resources(&tree.0, &cfg, "backup", || create(&cfg, None)).unwrap();
    fs::remove_dir_all(snapshot).unwrap();
    let pooled = blob_path(&cfg.backup_dir().join(BLOB_POOL), &erased_hash).unwrap();
    assert!(pooled.is_file());

    crate::purge::crashes_after(1);
    assert!(crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Op(id), "resource fixture").is_err());
    assert!(crate::purge::pending(&conn).unwrap());
    SYNC_POOL_SHARD.with(|hook| *hook.borrow_mut() = Some(Box::new(|_| Err(std::io::ErrorKind::StorageFull.into()))));
    let finished_purge = measure_resources(&tree.0, &cfg, "purge finish with failed pool barrier", || {
        crate::purge::finish_pending(&cfg, &conn)
    });
    SYNC_POOL_SHARD.with(|hook| *hook.borrow_mut() = None);
    assert!(finished_purge.unwrap().is_some());
    assert_eq!(crate::purge::pool_owed(&conn).unwrap().as_slice(), std::slice::from_ref(&erased_hash));
    assert!(!pooled.exists());
    assert_eq!(crate::purge::state(&conn).unwrap()["scrub_pending"], false);
    for path in [cfg.db_path(), cfg.db_path().with_extension("db-wal")] {
        if let Ok(image) = fs::read(path) {
            assert!(!image.windows(erased_text.len()).any(|part| part == erased_text.as_bytes()));
        }
    }
    eprintln!("purge finish failure cleanup: file absent, SQL scrub completed, origin ticket kept");

    let mut switched = cfg.clone();
    switched.backup.dir = Some(tree.0.join("pool-b"));
    assert!(remember_configured_pool(&switched, &conn).unwrap_err().to_string().contains("still has purge work"));
    SYNC_POOL_SHARD.with(|hook| *hook.borrow_mut() = Some(Box::new(|_| Ok(()))));
    measure_resources(&tree.0, &cfg, "purge pool retry with confirmed barrier", || {
        crate::purge::finish_pending(&cfg, &conn)
    })
    .unwrap();
    SYNC_POOL_SHARD.with(|hook| *hook.borrow_mut() = None);
    assert!(crate::purge::pool_owed(&conn).unwrap().is_empty());

    let contender = db::open(&cfg.db_path()).unwrap();
    contender.execute_batch("BEGIN IMMEDIATE").unwrap();
    conn.busy_timeout(Duration::from_millis(10)).unwrap();
    assert!(remember_configured_pool(&switched, &conn).is_err());
    contender.execute_batch("ROLLBACK").unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    assert!(selected_purge_pool(&cfg, &conn).is_ok());
    eprintln!("pool switch failure cleanup: old selection survived outstanding debt and writer contention");
    measure_resources(&tree.0, &cfg, "pool switch", || remember_configured_pool(&switched, &conn)).unwrap();
    assert!(selected_purge_pool(&switched, &conn).is_ok());
}
