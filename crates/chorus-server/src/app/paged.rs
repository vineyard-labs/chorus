//! Unpublished snapshot pages, validated against the writer before joining live delivery.
use super::*;
#[cfg(test)]
use std::io::Read;
use std::io::{Seek, Write};
use std::sync::atomic::AtomicU64;

const MEMORY_PREFIX: usize = 64 * 1024;
const TAIL_OPS: usize = 4096;
const PAGE_BYTES: usize = 256 * 1024;
static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

/// Already serialized pages. Large prefixes spill into an unlinked file rather than retaining
/// the entire replica as typed ops. The socket drains this single FIFO item before live frames.
pub(super) struct Prefix {
    memory: Vec<String>,
    file: Option<std::fs::File>,
    bytes: usize,
    records: usize,
    pub(super) ops: usize,
}

impl Prefix {
    fn new() -> Self {
        Self { memory: Vec::new(), file: None, bytes: 0, records: 0, ops: 0 }
    }

    fn push(&mut self, dir: &std::path::Path, frame: Frame) -> anyhow::Result<()> {
        let ops = match &frame {
            Frame::Ops { ops, .. } => ops.len(),
            _ => 0,
        };
        let text = serde_json::to_string(&frame)?;
        if self.file.is_none() && self.bytes + text.len() > MEMORY_PREFIX {
            std::fs::create_dir_all(dir)?;
            let id = NEXT_FILE.fetch_add(1, Relaxed);
            let path = dir.join(format!("catchup-{}-{id}.tmp", std::process::id()));
            let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path)?;
            // std File shares delete access on Windows. Unlink now: crashes and cancellations
            // leave no spool pathname behind; the open handle remains usable until dropped.
            if let Err(error) = std::fs::remove_file(&path) {
                drop(file);
                let _ = std::fs::remove_file(&path);
                return Err(error.into());
            }
            self.file = Some(file);
            for old in self.memory.drain(..) {
                write_record(self.file.as_mut().unwrap(), &old)?;
            }
        }
        if let Some(file) = &mut self.file {
            write_record(file, &text)?;
        } else {
            self.memory.push(text.clone());
        }
        self.bytes += text.len();
        self.records += 1;
        self.ops += ops;
        Ok(())
    }

    fn rewind(&mut self) -> anyhow::Result<()> {
        if let Some(file) = &mut self.file {
            file.rewind()?;
        }
        Ok(())
    }

    /// What this prefix keeps in RAM: once it spills, only the file handle and this (empty) list.
    pub(super) fn resident_bytes(&self) -> usize {
        self.memory.iter().map(String::len).sum()
    }

    pub(super) async fn deliver<S>(mut self, sink: &mut S) -> Result<(), ()>
    where
        S: futures_util::Sink<Message> + Unpin,
    {
        use futures_util::SinkExt;
        use tokio::io::AsyncReadExt;
        if let Some(file) = self.file.take() {
            let mut file = tokio::fs::File::from_std(file);
            for _ in 0..self.records {
                let length = file.read_u64_le().await.map_err(|_| ())?;
                let mut bytes = vec![0; usize::try_from(length).map_err(|_| ())?];
                file.read_exact(&mut bytes).await.map_err(|_| ())?;
                let text = String::from_utf8(bytes).map_err(|_| ())?;
                sink.send(Message::Text(text.into())).await.map_err(|_| ())?;
            }
        } else {
            for text in self.memory {
                sink.send(Message::Text(text.into())).await.map_err(|_| ())?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    fn frames(mut self) -> Vec<Frame> {
        self.rewind().unwrap();
        let texts = if let Some(mut file) = self.file {
            (0..self.records)
                .map(|_| {
                    let mut length = [0; 8];
                    file.read_exact(&mut length).unwrap();
                    let mut bytes = vec![0; u64::from_le_bytes(length) as usize];
                    file.read_exact(&mut bytes).unwrap();
                    String::from_utf8(bytes).unwrap()
                })
                .collect()
        } else {
            self.memory
        };
        texts.into_iter().map(|text| serde_json::from_str(&text).unwrap()).collect()
    }
}

fn write_record(file: &mut std::fs::File, text: &str) -> std::io::Result<()> {
    file.write_all(&(text.len() as u64).to_le_bytes())?;
    file.write_all(text.as_bytes())
}

struct Scope {
    end: i64,
    digest: chorus_core::sync::Digest,
}

pub(super) struct Draft {
    prefix: Prefix,
    scopes: BTreeMap<String, Scope>,
    access: Vec<String>,
    visibility_version: String,
}

impl Draft {
    pub(super) fn scopes(&self) -> Vec<String> {
        self.access.clone()
    }
    pub(super) fn ends(&self) -> BTreeMap<String, i64> {
        self.scopes.iter().map(|(scope, state)| (scope.clone(), state.end)).collect()
    }
}

fn visible(conn: &Connection, account: &str, window: Option<i64>, ops: Vec<Op>) -> anyhow::Result<Vec<Op>> {
    ops.into_iter()
        .filter(|o| !chorus_core::sync::outside_window(o, window))
        .filter_map(|o| match crate::visibility::op_visible_to(conn, account, &o) {
            Ok(true) => Some(Ok(o)),
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        })
        .collect()
}

/// The callback is also a deterministic test seam: a writer can commit between two pages.
pub(super) fn build(
    s: &AppState,
    account: &str,
    cursors: &BTreeMap<String, i64>,
    window: Option<i64>,
    only: Option<&str>,
    mut page: impl FnMut() -> anyhow::Result<()>,
) -> anyhow::Result<Draft> {
    let conn = s.db.snapshot(Class::Catchup)?;
    let mut prefix = Prefix::new();
    let mut states = BTreeMap::new();
    let access = ingest::scopes_of(&conn, account)?;
    for scope in access.iter().filter(|scope| only.is_none_or(|only| only == scope.as_str())) {
        let end = oplog::max_seq(&conn, scope)?;
        let digest = crate::digests::digest_in(&conn, account, scope, window)?;
        let mut cursor = *cursors.get(scope).unwrap_or(&0);
        loop {
            let ops = oplog::scope_page(&conn, scope, cursor, PAGE_OPS, PAGE_BYTES)?;
            let Some(last) = ops.last().and_then(|o| o.seq) else { break };
            cursor = last;
            let ops = visible(&conn, account, window, ops)?;
            if !ops.is_empty() {
                prefix.push(&s.cfg.server.data_dir, Frame::Ops { scope: scope.clone(), ops, to: last })?;
            }
            page()?;
            if cursor >= end {
                break;
            }
        }
        states.insert(scope.clone(), Scope { end, digest });
    }
    let visibility_version = crate::digests::visibility_version(&conn)?;
    Ok(Draft { prefix, scopes: states, access, visibility_version })
}

/// Returns None when an older visible set changed, scopes changed, or the tail outgrew its
/// bounded allowance. The unpublished draft is then discarded and a fresh snapshot is built.
pub(super) fn finish(
    s: &AppState,
    conn: &Connection,
    account: &str,
    window: Option<i64>,
    mut draft: Draft,
) -> anyhow::Result<Option<Prefix>> {
    if ingest::scopes_of(conn, account)? != draft.access
        || crate::digests::visibility_version(conn)? != draft.visibility_version
    {
        return Ok(None);
    }
    let mut remaining = TAIL_OPS;
    for (scope, state) in &draft.scopes {
        let tail = oplog::scope_page(conn, scope, state.end, remaining + 1, PAGE_BYTES)?;
        if tail.len() > remaining {
            return Ok(None);
        }
        if let Some(last) = tail.last().and_then(|op| op.seq)
            && !oplog::scope_after(conn, scope, last, 1)?.is_empty()
        {
            return Ok(None);
        }
        remaining -= tail.len();
        let tail = visible(conn, account, window, tail)?;
        let mut expected = state.digest;
        for op in &tail {
            expected.add(&op.id);
        }
        let to = oplog::max_seq(conn, scope)?;
        crate::digests::seed_snapshot(conn, account, scope, window, &expected, to)?;
        let digest = crate::digests::digest_in(conn, account, scope, window)?;
        if digest != expected {
            return Ok(None);
        }
        if !tail.is_empty() {
            draft.prefix.push(&s.cfg.server.data_dir, Frame::Ops { scope: scope.clone(), ops: tail, to })?;
        }
        draft.prefix.push(&s.cfg.server.data_dir, Frame::Caught { scope: scope.clone(), to, digest })?;
    }
    draft.prefix.rewind()?;
    Ok(Some(draft.prefix))
}

pub(super) fn enqueue(queue: &queue::Queue, prefix: Prefix) {
    let ops = prefix.ops;
    if queue.paged(prefix) {
        crate::metrics::get().catchup_ops_sent.fetch_add(ops as u64, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chorus_core::sync::{ClientEngine, ClientStore, MemStore};
    use chorus_core::{hlc::Hlc, id::new_id, time::TimeSource};

    fn id(n: u8) -> String {
        new_id(1, [n; 10])
    }
    fn scope(n: u8) -> String {
        format!("space:{}", id(n))
    }

    fn apply(conn: &Connection, space: u8, kind: &str, entity: String, payload: serde_json::Value) -> Op {
        let next: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM op", [], |r| r.get(0)).unwrap();
        let mut op = Op {
            id: new_id(next as u64 + 1000, [240; 10]),
            kind: kind.into(),
            v: 1,
            scope: scope(space),
            entity_id: Some(entity),
            hlc: Hlc::new(next as u64 * 10, 0, 1),
            device_at: next * 10,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: Some(id(1)),
            device_id: Some(id(200)),
            occurred_at: Some(next * 10),
            received_at: Some(next * 10),
        };
        chorus_core::op::validate(&op).unwrap();
        conn.execute_batch("SAVEPOINT paged_test").unwrap();
        op.seq = Some(oplog::insert(conn, &op, false, false).unwrap());
        crate::project::after_insert(conn, &op).unwrap();
        conn.execute_batch("RELEASE paged_test").unwrap();
        op
    }

    struct Fixture {
        s: AppState,
        dir: std::path::PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let root =
                std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
            let dir = root.join(format!("paged-{}-{}", std::process::id(), NEXT_FILE.fetch_add(1, Relaxed)));
            std::fs::create_dir_all(&dir).unwrap();
            let mut cfg = Config::default();
            cfg.server.data_dir = dir.clone();
            cfg.server.db_readers = 1;
            let mut conn = db::open(&cfg.db_path()).unwrap();
            db::migrate(&mut conn).unwrap();
            for account in [id(1), id(2)] {
                conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [account]).unwrap();
            }
            for space in [10, 11] {
                apply(&conn, space, "space.create", id(space), json!({"name":"room","kind":"shared"}));
                apply(&conn, space, "channel.create", id(space + 10), json!({"space_id":id(space),"kind":"text"}));
            }
            apply(&conn, 10, "space.join", id(10), json!({"account_id":id(2)}));
            conn.execute_batch("BEGIN").unwrap();
            for i in 0..PAGE_OPS + 8 {
                apply(
                    &conn,
                    10,
                    "message.send",
                    new_id(i as u64 + 100_000, [9; 10]),
                    json!({"channel_id":id(20),"text":"x".repeat(120)}),
                );
            }
            conn.execute_batch("COMMIT").unwrap();
            Self { s: Shared::new(conn, cfg).unwrap(), dir }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.s.shutdown();
            // Connections are dropped with the fixture; tests remove the DB separately below.
        }
    }

    /// One queued item, released as the socket writer would: whether it was a paged prefix, and
    /// its frames in order.
    fn take(queue: &super::queue::Queue, rx: &mut mpsc::UnboundedReceiver<super::queue::Queued>) -> (bool, Vec<Frame>) {
        let counters = queue.counters();
        let (item, written) = rx.try_recv().expect("an item is queued").take(&counters);
        written();
        match item {
            Outgoing::Paged(prefix) => (true, prefix.frames()),
            Outgoing::Sync(frame) => (false, vec![*frame]),
            _ => (false, Vec::new()),
        }
    }

    /// Everything else queued, in order.
    fn drain(queue: &super::queue::Queue, rx: &mut mpsc::UnboundedReceiver<super::queue::Queued>) -> Vec<Frame> {
        let mut frames = Vec::new();
        while !rx.is_empty() {
            frames.extend(take(queue, rx).1);
        }
        frames
    }

    fn check(s: &AppState, scopes: Vec<String>, frames: Vec<Frame>, window: Option<i64>) {
        let mut store = MemStore::default();
        let mut engine = ClientEngine::new(&id(200));
        engine.window = window;
        engine.on_frame(
            &mut store,
            Frame::Welcome {
                server_time: 0,
                epoch: "test".into(),
                account_id: id(2),
                offset_ms: 0,
                scopes: scopes.clone(),
                max_seq: BTreeMap::new(),
                reconcile: false,
                core_min: "0.1.0".into(),
                read_only: None,
            },
        );
        let mut cursors = BTreeMap::new();
        for frame in frames {
            if let Frame::Ops { scope, ops, to } = &frame {
                let previous = cursors.entry(scope.clone()).or_insert(0);
                assert!(*to >= *previous, "scope frames must remain ordered");
                *previous = *to;
                assert!(ops.windows(2).all(|pair| pair[0].seq < pair[1].seq));
            }
            assert!(engine.on_frame(&mut store, frame).is_empty(), "catch-up must not request repair");
        }
        assert_eq!(engine.repairs, 0);
        let conn = s.db.read(Class::Other);
        for scope in scopes {
            assert_eq!(
                store.digest(&scope),
                crate::visibility::visible_digest_in(&conn, &id(2), &scope, window).unwrap()
            );
            let expected =
                visible(&conn, &id(2), window, oplog::scope_after(&conn, &scope, 0, 20_000).unwrap()).unwrap();
            let actual: BTreeSet<_> =
                store.ops.values().filter(|op| op.scope == scope).map(|op| op.id.clone()).collect();
            assert_eq!(actual, expected.iter().map(|op| op.id.clone()).collect());
            for op in expected {
                assert_eq!(serde_json::to_value(&store.ops[&op.id]).unwrap(), serde_json::to_value(op).unwrap());
            }
        }
    }

    #[test]
    fn visibility_changes_between_pages_restart_before_any_prefix_is_published() {
        for case in ["deny", "allow", "leave", "join", "history", "rejoin", "public", "private"] {
            for window in [None, Some(500)] {
                let fixture = Fixture::new();
                let s = &fixture.s;
                {
                    let conn = s.db.write(Class::Other);
                    if case == "allow" {
                        apply(
                            &conn,
                            10,
                            "channel.set_permission",
                            id(20),
                            json!({"target_type":"account","target_id":id(2),"allow":[],"deny":["view"]}),
                        );
                    }
                    if case == "history" {
                        apply(&conn, 10, "space.leave", id(10), json!({"account_id":id(2)}));
                        apply(&conn, 10, "space.join", id(10), json!({"account_id":id(2)}));
                    }
                    if case == "rejoin" {
                        apply(
                            &conn,
                            10,
                            "space.set_permission",
                            id(10),
                            json!({"target_type":"role","target_id":"everyone","deny":["history"],"allow":[]}),
                        );
                    }
                    if case == "public" {
                        apply(
                            &conn,
                            10,
                            "reaction.add",
                            id(90),
                            json!({"target_type":"message","target_id":id(90),"emoji":"x"}),
                        );
                    }
                    crate::digests::digest_in(&conn, &id(2), &scope(10), window).unwrap();
                }
                let mut changed = false;
                let draft = build(s, &id(2), &BTreeMap::new(), window, None, || {
                    if changed {
                        return Ok(());
                    }
                    changed = true;
                    // This runs while the bulk snapshot is open. A separate WAL reader stays
                    // available with db_readers=1, and the writer can commit between pages.
                    drop(s.db.read(Class::RestRead));
                    let conn = s.db.write(Class::Ingest);
                    match case {
                        "deny" | "allow" => {
                            apply(
                                &conn,
                                10,
                                "channel.set_permission",
                                id(20),
                                json!({"target_type":"account","target_id":id(2),
                                "allow":if case=="allow" {json!(["view"])} else {json!([])},
                                "deny":if case=="deny" {json!(["view"])} else {json!([])}}),
                            );
                        }
                        "leave" => {
                            apply(&conn, 10, "space.leave", id(10), json!({"account_id":id(2)}));
                        }
                        "join" => {
                            apply(&conn, 11, "space.join", id(11), json!({"account_id":id(2)}));
                        }
                        "history" => {
                            apply(
                                &conn,
                                10,
                                "space.set_permission",
                                id(10),
                                json!({"target_type":"role","target_id":"everyone","deny":["history"],"allow":[]}),
                            );
                        }
                        "rejoin" => {
                            apply(&conn, 10, "space.leave", id(10), json!({"account_id":id(2)}));
                            apply(&conn, 10, "space.join", id(10), json!({"account_id":id(2)}));
                        }
                        "public" => {
                            apply(&conn, 10, "message.send", id(90), json!({"channel_id":id(20),"text":"late"}));
                        }
                        "private" => {
                            apply(
                                &conn,
                                10,
                                "message.edit",
                                new_id((PAGE_OPS + 7) as u64 + 100_000, [9; 10]),
                                json!({"visibility":{"mode":"system_only"}}),
                            );
                        }
                        _ => unreachable!(),
                    }
                    Ok(())
                })
                .unwrap();
                assert!(changed);
                assert!(
                    finish(s, &s.db.write(Class::Catchup), &id(2), window, draft).unwrap().is_none(),
                    "{case}: stale draft must be discarded"
                );
                let draft = build(s, &id(2), &BTreeMap::new(), window, None, || Ok(())).unwrap();
                let scopes = draft.scopes();
                let prefix = finish(s, &s.db.write(Class::Catchup), &id(2), window, draft).unwrap().unwrap();
                check(s, scopes, prefix.frames(), window);
                assert!(
                    !std::fs::read_dir(&fixture.dir).unwrap().any(|entry| entry
                        .unwrap()
                        .path()
                        .extension()
                        .is_some_and(|extension| extension == "tmp"))
                );
                let dir = fixture.dir.clone();
                drop(fixture);
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
    }

    #[test]
    fn ordinary_pushes_between_pages_and_at_registration_keep_the_prefix_before_live_ops() {
        let fixture = Fixture::new();
        let s = &fixture.s;
        let mut pushed = false;
        let draft = build(s, &id(2), &BTreeMap::new(), None, None, || {
            if !pushed {
                pushed = true;
                apply(
                    &s.db.write(Class::Ingest),
                    10,
                    "message.send",
                    id(80),
                    json!({"channel_id":id(20),"text":"tail"}),
                );
            }
            Ok(())
        })
        .unwrap();
        let scopes = draft.scopes();
        let (queue, mut rx) = super::queue::Queue::new(0, 0);
        let conn = s.db.write(Class::Catchup);
        let prefix = finish(s, &conn, &id(2), None, draft).unwrap().unwrap();
        let worker = s.clone();
        let (started_tx, started) = std::sync::mpsc::channel();
        let pushing = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            let conn = worker.db.write(Class::Ingest);
            let op = apply(&conn, 10, "message.send", id(81), json!({"channel_id":id(20),"text":"live"}));
            super::super::sync::fan_out(&worker, &conn, &[ingest::Accepted { op, derived: vec![] }], None).unwrap();
        });
        started.recv().unwrap();
        enqueue(&queue, prefix);
        super::super::sync::register(s, &conn, &queue, &id(2), &id(200), scopes.clone(), None);
        drop(conn);
        pushing.join().unwrap();
        let (paged, first) = take(&queue, &mut rx);
        assert!(paged, "the prefix must come before any live frame");
        let mut frames = first;
        frames.extend(drain(&queue, &mut rx));
        check(s, scopes, frames, None);
        let dir = fixture.dir.clone();
        drop(fixture);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cold_snapshot_changes_are_witnessed_and_rolled_back_changes_do_not_move_the_version() {
        let fixture = Fixture::new();
        let s = &fixture.s;
        assert_eq!(crate::digests::verify(&s.db.read(Class::Other)).unwrap(), 0);
        let mut changed = false;
        let draft = build(s, &id(2), &BTreeMap::new(), None, None, || {
            if !changed {
                changed = true;
                apply(
                    &s.db.write(Class::Ingest),
                    10,
                    "channel.set_permission",
                    id(20),
                    json!({"target_type":"account","target_id":id(2),"allow":[],"deny":["view"]}),
                );
            }
            Ok(())
        })
        .unwrap();
        let conn = s.db.write(Class::Catchup);
        assert!(finish(s, &conn, &id(2), None, draft).unwrap().is_none());
        assert_eq!(crate::digests::verify(&conn).unwrap(), 0, "reject before seeding a stale first row");
        let version = crate::digests::visibility_version(&conn).unwrap();
        conn.execute_batch("SAVEPOINT trial").unwrap();
        apply(&conn, 10, "space.leave", id(10), json!({"account_id":id(2)}));
        assert_ne!(crate::digests::visibility_version(&conn).unwrap(), version);
        conn.execute_batch("ROLLBACK TO trial; RELEASE trial").unwrap();
        assert_eq!(crate::digests::visibility_version(&conn).unwrap(), version);
        apply(&conn, 10, "message.send", id(91), json!({"channel_id":id(20),"text":"plain append"}));
        assert_eq!(crate::digests::visibility_version(&conn).unwrap(), version);
        drop(conn);
        let dir = fixture.dir.clone();
        drop(fixture);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn snapshot_hellos_refresh_the_window_lru_at_the_writer_handoff() {
        let fixture = Fixture::new();
        let s = &fixture.s;
        {
            let conn = s.db.write(Class::Other);
            crate::digests::digest_in(&conn, &id(2), &scope(10), None).unwrap();
            for window in [100, 200, 300, 400] {
                crate::digests::digest_in(&conn, &id(2), &scope(10), Some(window)).unwrap();
            }
        }
        for window in [100, 500] {
            let used = |conn: &Connection| -> i64 {
                conn.query_row(
                    "SELECT coalesce(max(used_at),0) FROM scope_digest WHERE account_id=?1 AND scope=?2",
                    rusqlite::params![id(2), scope(10)],
                    |r| r.get(0),
                )
                .unwrap()
            };
            let before = used(&s.db.read(Class::Other));
            let draft = build(s, &id(2), &BTreeMap::new(), Some(window), None, || Ok(())).unwrap();
            assert_eq!(used(&s.db.read(Class::Other)), before, "snapshot hit must not write");
            let conn = s.db.write(Class::Catchup);
            let prefix = finish(s, &conn, &id(2), Some(window), draft).unwrap().unwrap();
            assert!(used(&conn) > before);
            drop(conn);
            let scopes = ingest::scopes_of(&s.db.read(Class::Other), &id(2)).unwrap();
            check(s, scopes, prefix.frames(), Some(window));
        }
        let conn = s.db.read(Class::Other);
        let windows: Vec<i64> = conn
            .prepare("SELECT window_at FROM scope_digest WHERE account_id=?1 AND scope=?2 ORDER BY window_at")
            .unwrap()
            .query_map(rusqlite::params![id(2), scope(10)], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(windows, [i64::MIN, 100, 300, 400, 500]);
        drop(conn);
        let dir = fixture.dir.clone();
        drop(fixture);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_pull_pause_suppresses_only_that_scope_and_only_that_device() {
        let fixture = Fixture::new();
        let s = &fixture.s;
        let conn = s.db.write(Class::Ingest);
        apply(&conn, 11, "space.join", id(11), json!({"account_id":id(2)}));
        let scopes = ingest::scopes_of(&conn, &id(2)).unwrap();
        let (paused, mut paused_rx) = super::queue::Queue::new(0, 0);
        let (live, mut live_rx) = super::queue::Queue::new(0, 0);
        super::super::sync::register(s, &conn, &paused, &id(2), &id(200), scopes.clone(), None);
        super::super::sync::register(s, &conn, &live, &id(2), &id(201), scopes, None);
        s.peers.lock().unwrap().get_mut(&id(200)).unwrap().paused.insert(scope(10));
        let accepted: Vec<_> = [10, 11]
            .into_iter()
            .map(|space| {
                let op = apply(
                    &conn,
                    space,
                    "message.send",
                    id(space + 70),
                    json!({"channel_id":id(space+10),"text":"live"}),
                );
                ingest::Accepted { op, derived: vec![] }
            })
            .collect();
        super::super::sync::fan_out(s, &conn, &accepted, None).unwrap();
        let received = |queue: &super::queue::Queue, rx: &mut mpsc::UnboundedReceiver<super::queue::Queued>| {
            let mut scopes = Vec::new();
            for frame in drain(queue, rx) {
                if let Frame::Ops { scope, .. } = frame {
                    scopes.push(scope);
                }
            }
            scopes
        };
        assert_eq!(received(&paused, &mut paused_rx), [scope(11)]);
        assert_eq!(received(&live, &mut live_rx), [scope(10), scope(11)]);
        drop(conn);
        let dir = fixture.dir.clone();
        drop(fixture);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
