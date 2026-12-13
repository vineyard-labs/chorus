//! ns2, deploy 3: the automatic rebuild's fresh file applies every migration from the first, and
//! each was an INFO "applied" line, as if the live database were being upgraded. They are DEBUG now
//! (`db::migrate_new`); a real upgrade of a database with data stays INFO (`db::migrate`).
//!
//! Its own test binary: tracing caches each callsite's interest process-wide, so a capture beside
//! other tests' subscribers can miss lines.

use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Capture;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// The "applied" lines of the migrations `f` logs, at DEBUG and above.
fn logged(f: impl FnOnce()) -> Vec<String> {
    let out = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(out.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    tracing::subscriber::with_default(subscriber, f);
    let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
    text.lines().filter(|l| l.contains("applied") && l.contains("migration=")).map(str::to_string).collect()
}

#[test]
fn a_rebuild_swap_logs_its_fresh_files_migrations_at_debug() {
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("rebuild-log-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&root).unwrap();
    let db_path = root.join("chorus.db");
    let all = chorus_server::db::MIGRATIONS.len();
    let upgrade = logged(|| {
        let mut c = chorus_server::db::open(&db_path).unwrap();
        chorus_server::db::migrate(&mut c).unwrap();
    });
    assert_eq!(upgrade.len(), all, "{upgrade:?}");
    assert!(upgrade.iter().all(|l| l.contains(" INFO ")), "an upgrade is INFO: {upgrade:?}");
    let rebuild = logged(|| {
        chorus_server::project::rebuild_swap(&db_path).unwrap();
    });
    assert_eq!(rebuild.len(), all, "the fresh file's migrations: {rebuild:?}");
    assert!(rebuild.iter().all(|l| l.contains(" DEBUG ")), "a rebuild's fresh file is DEBUG: {rebuild:?}");
    let _ = std::fs::remove_dir_all(&root);
}
