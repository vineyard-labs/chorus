use super::*;
use chorus_core::sync::{ClientEngine, MemStore};
use chorus_core::{hlc::Hlc, id::new_id, time::TimeSource};

/// Sol-9 (review round 2): a spool keeps its file handle and its bytes on the disk until its
/// delivery ends, so the gauges must count it until then - not from the moment delivery starts. A
/// socket that stops reading parks the delivery; the gauges still show the spool; cancelling the
/// delivery gives both back. (The other spooled-gauge rule - charged when the prefix spills,
/// released exactly once on delivery or drop - is `spool_gauges_return_to_zero_on_delivery_and_
/// on_drop`; both use per-state `SpoolStats`, so they cannot skew each other.)
#[tokio::test]
async fn a_spool_is_counted_while_the_sink_is_blocked() {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    /// A socket that never takes another frame.
    struct Blocked;
    impl futures_util::Sink<Message> for Blocked {
        type Error = ();
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            Poll::Pending
        }
        fn start_send(self: Pin<&mut Self>, _: Message) -> Result<(), ()> {
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            Poll::Ready(Ok(()))
        }
    }

    let dir = std::env::temp_dir().join(format!("chorus-spool-blocked-{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let frame = || Frame::Scope { add: vec!["x".repeat(40_000)], remove: Vec::new() };
    let stats = std::sync::Arc::new(SpoolStats::new(2));
    let mut spool = None;
    let mut prefix = Prefix::new();
    prefix.push(&dir, frame(), &mut spool, &stats).unwrap();
    prefix.push(&dir, frame(), &mut spool, &stats).unwrap();
    prefix.rewind().unwrap();
    let counted = stats.get();
    assert_eq!(counted.0, 1);

    let mut sink = Blocked;
    {
        let delivery = prefix.deliver(&mut sink);
        tokio::pin!(delivery);
        let parked = tokio::time::timeout(std::time::Duration::from_millis(200), delivery.as_mut()).await;
        assert!(parked.is_err(), "the delivery waits on the socket");
        assert_eq!(stats.get(), counted, "while it waits, its file and bytes are still counted");
    }
    assert_eq!(stats.get(), (0, 0), "a cancelled delivery gives both back");
    let _ = std::fs::remove_dir_all(&dir);
}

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
        unit: Vec::new(),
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
    dir: TestDir,
}
impl Fixture {
    fn new() -> Self {
        let dir = TestDir::new("paged");
        let mut cfg = Config::default();
        cfg.server.data_dir = dir.path().to_path_buf();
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
        // `dir` is dropped after this, once the connections are closed.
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

/// A catch-up the way the socket starts one: the scopes of a hello, or the one scope of a pull.
fn new_catchup(
    s: &AppState,
    account: &str,
    window: Option<i64>,
    only: Option<&str>,
    cursors: BTreeMap<String, i64>,
) -> Catchup {
    let conn = s.db.read(Class::Other);
    let welcome = match only {
        Some(scope) => vec![scope.to_string()],
        None => crate::access::scope::scopes_of(&conn, account).unwrap(),
    };
    let epoch = s.epoch(&conn);
    Catchup::new(account, window, only, cursors, welcome, &epoch)
}

/// Run a catch-up the way `SocketSession::advance` does: stage a segment, call `between` (where
/// a change lands, after the snapshot and before the publish), publish it, and repeat until the
/// handoff finishes. One page per segment, so a long history is many segments.
fn drive(
    s: &AppState,
    queue: &super::queue::Queue,
    c: &mut Catchup,
    pages: usize,
    mut between: impl FnMut(bool) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut skip_stage = false;
    loop {
        if !skip_stage {
            match stage(s, c, pages, || false)? {
                Staged::Gone | Staged::GiveUp => return Ok(()),
                Staged::Restarted => continue,
                Staged::More => {}
                Staged::Drained => {}
            }
            let drained = c.drained;
            between(drained)?;
        }
        skip_stage = false;
        let conn = s.db.write(Class::Catchup);
        match publish(s, &conn, c, queue)? {
            Fate::Published | Fate::More => {}
            Fate::NeedDigest => {
                drop(conn);
                prepare(s, c)?;
                skip_stage = true;
            }
            Fate::Restarted => {}
            Fate::Done | Fate::Gone | Fate::GiveUp | Fate::BelowGate => return Ok(()),
        }
    }
}

/// Apply the frames to a real client engine, in order. At each `Caught` it checks that the
/// digest the server sent is the truth at the sequence it names (a stale one would let a
/// client end incomplete while matching), and that a client which did not ask to re-pull holds
/// exactly the server's visible ops up to that point. Returns the scopes it asked to re-pull.
fn check(s: &AppState, scopes: Vec<String>, frames: Vec<Frame>, window: Option<i64>) -> BTreeSet<String> {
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
            enabled_caps: Vec::new(),
            access: Default::default(),
        },
    );
    let mut cursors = BTreeMap::new();
    let mut repaired = BTreeSet::new();
    for frame in frames {
        if let Frame::Ops { scope, ops, to } = &frame {
            let previous = cursors.entry(scope.clone()).or_insert(0);
            assert!(*to >= *previous, "scope frames must remain ordered");
            *previous = *to;
            assert!(ops.windows(2).all(|pair| pair[0].seq < pair[1].seq));
        }
        let caught = match &frame {
            Frame::Caught { scope, to, digest } => Some((scope.clone(), *to, *digest)),
            _ => None,
        };
        let Some((scope, to, digest)) = caught else {
            // A `Scope` frame legitimately asks for a pull of the scope it grants; only a
            // `Caught` whose digest the client cannot match is a repair.
            for _ in engine.on_frame(&mut store, frame) {}
            continue;
        };
        // What the client holds for the scope right now, and what the server says it may see
        // up to `to`; the client compares the two digests itself.
        let conn = s.db.read(Class::Other);
        let at = visible(
            &conn,
            crate::access::read::Reader::capable(&id(2)),
            window,
            oplog::scope_after(&conn, &scope, 0, 20_000).unwrap(),
        )
        .unwrap();
        let at: Vec<Op> = at.into_iter().filter(|op| op.seq.unwrap_or(0) <= to).collect();
        let mut reference = chorus_core::sync::Digest::default();
        let mut ids = BTreeSet::new();
        for op in &at {
            reference.add(&op.id);
            ids.insert(op.id.clone());
        }
        let held: BTreeSet<String> =
            store.ops.values().filter(|op| op.scope == scope).map(|op| op.id.clone()).collect();
        drop(conn);
        assert_eq!(digest, reference, "{scope}: the handoff digest must be the visible set at its `to`");
        let asked = engine.on_frame(&mut store, frame).into_iter().any(|out| {
            if let Frame::Pull { scope: asked, .. } = &out {
                repaired.insert(asked.clone());
                *asked == scope
            } else {
                false
            }
        });
        if !asked {
            assert_eq!(held, ids, "{scope}: no repair was asked for, so the client must be exact");
            for op in at {
                assert_eq!(serde_json::to_value(&store.ops[&op.id]).unwrap(), serde_json::to_value(op).unwrap());
            }
        }
    }
    repaired
}

/// The op each case accepts *between two segments*, after a snapshot was taken.
fn between_pages_change(s: &AppState, case: &str) -> anyhow::Result<()> {
    // A separate WAL reader stays available with db_readers=1, and the writer can commit.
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
        // A send with attachments is witness-changing (the `attachment.create` it links can
        // live in another space, and an earlier reference to its id can become visible).
        "private" => {
            apply(
                &conn,
                10,
                "message.send",
                new_id((PAGE_OPS + 7) as u64 + 100_000, [9; 10]),
                json!({"channel_id": id(20), "text": "with a file", "attachments": [id(61)]}),
            );
        }
        _ => unreachable!(),
    }
    Ok(())
}

/// A change that lands between a segment's snapshot and its publish bumps the witness, so that
/// segment is thrown away and staged again — the device is never sent an op it may no longer
/// see, and it ends exactly complete with the server's digest (the N1-1 property, at unit level).
#[test]
fn a_change_between_a_snapshot_and_its_publish_is_not_published_and_the_next_segment_sees_it() {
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
            let (queue, mut rx) = super::queue::Queue::new(0, 0);
            let mut c = new_catchup(s, &id(2), window, None, BTreeMap::new());
            let mut changed = false;
            drive(s, &queue, &mut c, 1, |_| {
                if changed {
                    return Ok(());
                }
                changed = true;
                between_pages_change(s, case)
            })
            .unwrap();
            assert!(changed);
            let scopes = c.scopes();
            let frames = drain(&queue, &mut rx);
            // The client must end exact: the digest it receives matches what it holds, so it
            // asks for no repair - and no op it may no longer see was published. (Ha6/Hb5: this
            // used to pass on the witness check alone, because it ignored `check`'s repairs.)
            let repaired = check(s, scopes.clone(), frames.clone(), window);
            assert!(
                repaired.is_empty(),
                "{case} (window {window:?}): a discard must leave the client exact (repaired {repaired:?})"
            );
            let delivered: std::collections::BTreeSet<String> = frames
                .iter()
                .filter_map(|f| match f {
                    Frame::Ops { ops, .. } => Some(ops.iter().map(|o| o.id.clone())),
                    _ => None,
                })
                .flatten()
                .collect();
            let revoked: std::collections::BTreeSet<String> = {
                let conn = s.db.read(Class::Other);
                let all = oplog::scope_after(&conn, &scope(10), 0, 20_000).unwrap();
                let visible_now: std::collections::BTreeSet<String> =
                    visible(&conn, crate::access::read::Reader::capable(&id(2)), window, all.clone())
                        .unwrap()
                        .into_iter()
                        .map(|o| o.id)
                        .collect();
                all.into_iter().filter(|o| !visible_now.contains(&o.id)).map(|o| o.id).collect()
            };
            assert!(
                delivered.is_disjoint(&revoked),
                "{case} (window {window:?}): a revoked op was published: {:?}",
                delivered.intersection(&revoked).next()
            );
            if case == "leave" {
                assert!(!scopes.contains(&scope(10)), "a scope the account left is not in the catch-up");
            }
            assert!(
                !std::fs::read_dir(fixture.dir.path()).unwrap().any(|entry| entry
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "tmp")),
                "no spool file is left behind"
            );
        }
    }
}

/// A pull from zero (the repair path) keeps its segments exact: a change that lands while one
/// is being read discards it, and the pages the device finally gets are what it may see now.
#[test]
fn an_exact_pull_never_publishes_a_segment_a_change_landed_in() {
    let fixture = Fixture::new();
    let s = &fixture.s;
    {
        let conn = s.db.write(Class::Other);
        crate::digests::digest_in(&conn, &id(2), &scope(10), None).unwrap();
    }
    let (queue, mut rx) = super::queue::Queue::new(0, 0);
    let mut c = new_catchup(s, &id(2), None, Some(&scope(10)), BTreeMap::from([(scope(10), 0)]));
    let mut changed = false;
    drive(s, &queue, &mut c, 1, |_| {
        if changed {
            return Ok(());
        }
        changed = true;
        between_pages_change(s, "deny")
    })
    .unwrap();
    assert!(changed);
    let frames = drain(&queue, &mut rx);
    let repaired = check(s, vec![scope(10)], frames, None);
    assert!(repaired.is_empty(), "a repair pull that kept its pages needs no second repair");
}

/// A push accepted while the pages are read reaches the device too: as the tail of the handoff
/// when it lands after the last staged page, and always before that scope's `caught`.
#[test]
fn a_push_between_segments_arrives_before_the_digest() {
    let fixture = Fixture::new();
    let s = &fixture.s;
    let (queue, mut rx) = super::queue::Queue::new(0, 0);
    // Account 2's catch-up is one long scope: the push lands after the last staged page, so it
    // is the handoff's tail rather than another page of the segment.
    let mut c = new_catchup(s, &id(2), None, None, BTreeMap::new());
    let mut pushed = false;
    drive(s, &queue, &mut c, 64, |drained| {
        if drained && !pushed {
            pushed = true;
            let conn = s.db.write(Class::Ingest);
            apply(&conn, 10, "message.send", id(70), json!({"channel_id":id(20),"text":"live"}));
        }
        Ok(())
    })
    .unwrap();
    assert!(pushed, "the last segment drained the log");
    let scopes = c.scopes();
    let frames = drain(&queue, &mut rx);
    let caught = frames.iter().position(|f| matches!(f, Frame::Caught { .. })).expect("the handoff ends with caught");
    let tail = frames[..caught].iter().any(
        |f| matches!(f, Frame::Ops { ops, .. } if ops.iter().any(|o| o.entity_id.as_deref() == Some(id(70).as_str()))),
    );
    assert!(tail, "the push accepted during the handoff is in the pages, before the digest");
    check(s, scopes, frames, None);
}

/// The handoff is the only place a pull's scope is un-paused, and a pull for one scope does not
/// pause another (SYNC §6.3).
#[test]
fn a_pull_pause_suppresses_only_that_scope_and_only_that_device() {
    let fixture = Fixture::new();
    let s = &fixture.s;
    let conn = s.db.write(Class::Ingest);
    apply(&conn, 11, "space.join", id(11), json!({"account_id":id(2)}));
    let scopes = crate::access::scope::scopes_of(&conn, &id(2)).unwrap();
    let (paused, mut paused_rx) = super::queue::Queue::new(0, 0);
    let (live, mut live_rx) = super::queue::Queue::new(0, 0);
    super::super::sync::register(s, &conn, &paused, &id(2), &id(200), scopes.clone(), None, Vec::new(), &false.into());
    super::super::sync::register(s, &conn, &live, &id(2), &id(201), scopes, None, Vec::new(), &false.into());
    s.peers.lock().unwrap().get_mut(&id(200)).unwrap().paused.insert(scope(10));
    let accepted: Vec<_> = [10, 11]
        .into_iter()
        .map(|space| {
            let op =
                apply(&conn, space, "message.send", id(space + 70), json!({"channel_id":id(space+10),"text":"live"}));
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
}

/// Staging reads the digest without writing; the handoff is what records the window's use, so
/// a device's cutoff keeps its place in the LRU across a read-snapshot catch-up.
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
        let (queue, mut rx) = super::queue::Queue::new(0, 0);
        let mut c = new_catchup(s, &id(2), Some(window), None, BTreeMap::new());
        drive(s, &queue, &mut c, 64, |_| Ok(())).unwrap();
        assert!(used(&s.db.read(Class::Other)) > before, "the handoff records the cutoff's use");
        let scopes = c.scopes();
        check(s, scopes, drain(&queue, &mut rx), Some(window));
    }
    let conn = s.db.read(Class::Other);
    let windows: Vec<i64> = conn
        .prepare("SELECT window_at FROM scope_digest WHERE account_id=?1 AND scope=?2 ORDER BY window_at")
        .unwrap()
        .query_map(rusqlite::params![id(2), scope(10)], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    drop(conn);
    assert_eq!(windows, [i64::MIN, 100, 300, 400, 500]);
}

/// Item 4 of the earlier catch-up brief (the test gaps): every kind that bumps the visibility
/// witness makes a staged segment be discarded rather than published. The eight client shapes
/// above cover some of them; these are the rest, plus `digests::clear` (what a reconcile
/// starts with). Each change lands between the segment's snapshot and its publish.
///
/// `message.delete`/`restore` were on that list before C1, which proved they move no predicate
/// input: they no longer bump the witness, so a staged segment is published and the handoff
/// digest is still the truth. Both halves are checked here.
#[test]
fn witness_kinds_discard_a_staged_segment_and_narrowed_ones_keep_it() {
    let changes = [
        ("thread", true),
        ("handover.ack", false),
        ("checklist.set", false),
        ("delete", false),
        ("restore", false),
        ("perm_pin", false),
        ("perm_invite", false),
        ("set_role", true),
        ("set_roles", true),
        ("clear", true),
    ];
    for (change, witness) in changes {
        let fixture = Fixture::new();
        let s = &fixture.s;
        let (queue, _rx) = super::queue::Queue::new(0, 0);
        let mut c = new_catchup(s, &id(2), None, None, BTreeMap::new());
        match stage(s, &mut c, 1, || false).unwrap() {
            Staged::More | Staged::Drained => {}
            _ => panic!("{change}: a first segment stages"),
        }
        {
            let conn = s.db.write(Class::Ingest);
            match change {
                "thread" => {
                    apply(
                        &conn,
                        10,
                        "channel.create",
                        id(30),
                        json!({"space_id":id(10),"kind":"thread","parent_message_id":id(90)}),
                    );
                }
                "handover.ack" | "checklist.set" => {
                    let payload = if change == "handover.ack" {
                        json!({"message_id":id(90),"member_id":id(80)})
                    } else {
                        json!({"message_id":id(90),"member_id":id(80),"item_id":"a","done":true})
                    };
                    apply(&conn, 10, change, id(90), payload);
                }
                "delete" | "restore" => {
                    let kind = if change == "delete" { "message.delete" } else { "message.restore" };
                    apply(&conn, 10, kind, id(90), json!({}));
                }
                "perm_pin" => {
                    apply(
                        &conn,
                        10,
                        "channel.set_permission",
                        id(20),
                        json!({"target_type":"role","target_id":"everyone","allow":[],"deny":["pin"]}),
                    );
                }
                "perm_invite" => {
                    apply(
                        &conn,
                        10,
                        "space.set_permission",
                        id(10),
                        json!({"target_type":"role","target_id":"everyone","allow":["invite"],"deny":[]}),
                    );
                }
                "set_role" | "set_roles" => {
                    let payload = if change == "set_role" {
                        json!({"account_id":id(2),"role":"custom"})
                    } else {
                        json!({"roles":[{"id":"custom","name":"Custom","perms":["view"]}]})
                    };
                    let kind = if change == "set_role" { "space.set_role" } else { "space.set_roles" };
                    apply(&conn, 10, kind, id(10), payload);
                }
                _ => crate::digests::clear(&conn).unwrap(),
            }
        }
        let conn = s.db.write(Class::Catchup);
        match publish(s, &conn, &mut c, &queue).unwrap() {
            Fate::Restarted if witness => {}
            Fate::Restarted => panic!("{change}: it moves no predicate input, so nothing to discard"),
            Fate::Published | Fate::Done if !witness => {}
            _ if witness => panic!("{change}: the witness moved, so the segment must not be published"),
            _ => panic!("{change}: unexpectedly {change}"),
        }
        drop(conn);
    }
}

/// Hb1 (HIGH): a Pull whose cursor is far past the log must give up - the reconnect's Hello
/// reconciles - instead of asking for a digest for ever while holding the one catch-up lane.
/// On the parent the handoff returns `NeedDigest`, `prepare` records a base at the log's end,
/// `last - base_at` is still far past the bound, and the loop never leaves the lane.
#[test]
fn a_pull_past_the_log_gives_up_before_the_digest_step() {
    let fixture = Fixture::new();
    let s = &fixture.s;
    let (queue, mut rx) = super::queue::Queue::new(0, 0);
    let last = {
        let conn = s.db.read(Class::Other);
        oplog::max_seq(&conn, &scope(10)).unwrap()
    };
    let mut c = new_catchup(s, &id(2), None, Some(&scope(10)), BTreeMap::from([(scope(10), last + 10_000)]));
    match stage(s, &mut c, 64, || false).unwrap() {
        Staged::Drained => {}
        _ => panic!("a cursor past the log stages an empty, drained segment"),
    }
    let conn = s.db.write(Class::Catchup);
    let fate = publish(s, &conn, &mut c, &queue).unwrap();
    drop(conn);
    assert!(matches!(fate, Fate::GiveUp), "a cursor past the log must give up, not ask for a digest");
    assert_eq!(c.discards, 0, "it is not a restart to count against the catch-up");
    let frames = drain(&queue, &mut rx);
    assert!(
        !frames.iter().any(|f| matches!(f, Frame::Caught { .. })),
        "no digest is sent for a log this device is already past"
    );
}

/// Hb1's second half: the handoff's delta bound must be the scope's own ops, not global seq
/// arithmetic. 10 000 ops in a space this account does not hold move `op.seq` without moving
/// this scope; one new op here is a one-op delta, not a cold refold of the quiet scope.
#[test]
fn a_big_global_seq_gap_does_not_refold_a_quiet_scope() {
    let fixture = Fixture::new();
    let s = &fixture.s;
    let (queue, mut rx) = super::queue::Queue::new(0, 0);
    let (base_at, base) = {
        let conn = s.db.write(Class::Other);
        crate::digests::digest_at(&conn, &id(2), &scope(10), None).unwrap()
    };
    let witness = {
        let conn = s.db.read(Class::Other);
        crate::digests::visibility_version(&conn).unwrap()
    };
    // A scope the account is not in: inserted raw, so only `op.seq` moves.
    {
        let conn = s.db.write(Class::Ingest);
        conn.execute_batch("SAVEPOINT seq_gap").unwrap();
        for n in 0..10_000 {
            insert_raw(&conn, 11, n);
        }
        conn.execute_batch("RELEASE seq_gap").unwrap();
        apply(&conn, 10, "message.send", id(95), json!({"channel_id":id(20),"text":"one new op"}));
    }
    let last = {
        let conn = s.db.read(Class::Other);
        oplog::max_seq(&conn, &scope(10)).unwrap()
    };
    assert!(last - base_at > HANDOFF_OPS as i64, "the global seq gap is far past the old bound");
    let mut c = new_catchup(s, &id(2), None, Some(&scope(10)), BTreeMap::from([(scope(10), base_at)]));
    c.bases.insert(scope(10), (witness, base_at, base));
    match stage(s, &mut c, 64, || false).unwrap() {
        Staged::Drained => {}
        _ => panic!("the one new op is one page, drained"),
    }
    let conn = s.db.write(Class::Catchup);
    let fate = publish(s, &conn, &mut c, &queue).unwrap();
    drop(conn);
    assert!(matches!(fate, Fate::Done), "a one-op delta must not ask for a fresh base");
    assert_eq!(c.discards, 0);
    let frames = drain(&queue, &mut rx);
    let (to, digest) = frames
        .iter()
        .find_map(|f| match f {
            Frame::Caught { to, digest, .. } => Some((*to, *digest)),
            _ => None,
        })
        .expect("the handoff ends with the scope's digest");
    let conn = s.db.read(Class::Other);
    let want = crate::access::read::visible_digest_in(&conn, &id(2), &scope(10), None).unwrap();
    drop(conn);
    assert_eq!(to, last);
    assert_eq!(digest, want, "the bounded delta still gives the exact digest");
}

/// `oplog::insert` without projection: a seq gap in another scope, which is all that test needs.
fn insert_raw(conn: &Connection, space: u8, n: u64) {
    let op = Op {
        id: new_id(n + 500_000, [8; 10]),
        kind: "message.send".into(),
        v: 1,
        scope: scope(space),
        entity_id: Some(new_id(n + 600_000, [7; 10])),
        hlc: Hlc::new(n + 900_000, 0, 1),
        device_at: (n + 900_000) as i64,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({}),
        seq: None,
        account_id: Some(id(1)),
        device_id: Some(id(200)),
        occurred_at: Some((n + 900_000) as i64),
        received_at: Some((n + 900_000) as i64),
        unit: Vec::new(),
    };
    oplog::insert(conn, &op, false, false).unwrap();
}

/// Ha5: the witness is server-wide, so a large catch-up on a busy server met more unrelated
/// bumps than `MAX_DISCARDS` *in total* and gave up with `catchup_restarting`; every reconnect
/// met the same fate. A published segment is progress and resets the count. The bump here is a
/// channel created in a space the account is not in: it moves the witness without changing
/// anything this account may see, so the pages and digests must still be exact.
///
/// The digest base is still refolded when the witness moved (see NOTES: the server cannot
/// soundly tell which account's inputs a bump touched), so this is about the count, not the
/// refold.
#[test]
fn a_catch_up_survives_more_witness_bumps_than_the_discard_bound() {
    let fixture = Fixture::new();
    let s = &fixture.s;
    // ~20 pages, one per segment: the fixture's own history plus raw messages the catch-up
    // only has to read and filter.
    {
        let conn = s.db.write(Class::Ingest);
        conn.execute_batch("SAVEPOINT more_history").unwrap();
        for n in 0..9500u64 {
            let mut op = Op {
                id: new_id(n + 950_000, [248; 10]),
                kind: "message.send".into(),
                v: 1,
                scope: scope(10),
                entity_id: Some(new_id(n + 850_000, [249; 10])),
                hlc: Hlc::new(n + 10, 0, 2),
                device_at: (n + 10) as i64,
                tz_offset_min: 0,
                mono: None,
                boot_id: None,
                time_source: TimeSource::Auto,
                seen_seq: 0,
                member_id: None,
                payload: json!({"channel_id": id(20), "text": "y".repeat(100), "entities": []}),
                seq: None,
                account_id: Some(id(1)),
                device_id: Some(id(200)),
                occurred_at: Some((n + 10) as i64),
                received_at: Some((n + 10) as i64),
                unit: Vec::new(),
            };
            op.seq = Some(oplog::insert(&conn, &op, false, false).unwrap());
        }
        conn.execute_batch("RELEASE more_history").unwrap();
    }
    let (queue, mut rx) = super::queue::Queue::new(0, 0);
    let mut c = new_catchup(s, &id(2), None, None, BTreeMap::new());
    let mut segments = 0;
    let mut bumps = 0;
    drive(s, &queue, &mut c, 1, |_| {
        segments += 1;
        if segments % 2 == 0 {
            bumps += 1;
            let conn = s.db.write(Class::Ingest);
            apply(
                &conn,
                11,
                "channel.create",
                id(60 + (bumps % 30) as u8),
                json!({"space_id": id(11), "kind": "text"}),
            );
        }
        Ok(())
    })
    .unwrap();
    assert!(bumps > MAX_DISCARDS, "the test really passes the discard bound ({bumps} bumps)");
    let scopes = c.scopes();
    let frames = drain(&queue, &mut rx);
    assert!(
        frames.iter().any(|f| matches!(f, Frame::Caught { scope: sc, .. } if sc == &scope(10))),
        "the catch-up finished with its digest instead of giving up"
    );
    let delivered: usize = frames
        .iter()
        .filter_map(|f| match f {
            Frame::Ops { ops, .. } => Some(ops.len()),
            _ => None,
        })
        .sum();
    let expected = {
        let conn = s.db.read(Class::Other);
        visible(
            &conn,
            crate::access::read::Reader::capable(&id(2)),
            None,
            oplog::scope_after(&conn, &scope(10), 0, 100_000).unwrap(),
        )
        .unwrap()
        .len()
    };
    assert_eq!(delivered, expected, "every visible op was delivered");
    check(s, scopes, frames, None);
}

/// A rollback moves no witness (so a discarded segment was not a false alarm), and an ordinary
/// append moves none either: only a change to a visibility input does.
#[test]
fn rollbacks_and_ordinary_appends_do_not_move_the_witness() {
    let fixture = Fixture::new();
    let s = &fixture.s;
    let conn = s.db.write(Class::Catchup);
    let version = crate::digests::visibility_version(&conn).unwrap();
    conn.execute_batch("SAVEPOINT trial").unwrap();
    apply(&conn, 10, "space.leave", id(10), json!({"account_id":id(2)}));
    assert_ne!(crate::digests::visibility_version(&conn).unwrap(), version);
    conn.execute_batch("ROLLBACK TO trial; RELEASE trial").unwrap();
    assert_eq!(crate::digests::visibility_version(&conn).unwrap(), version);
    apply(&conn, 10, "message.send", id(91), json!({"channel_id":id(20),"text":"plain append"}));
    assert_eq!(crate::digests::visibility_version(&conn).unwrap(), version);
}

/// S3/Ha3: both spool gauges are charged when a prefix spills - the bytes migrated out of
/// memory too - and released exactly once however the prefix ends. Delivery takes the file
/// (`frames`), so a `file.is_some()` check would leak both gauges; a dropped prefix must not
/// subtract more than it charged. Per state, so a parallel test cannot skew the counts.
#[test]
fn spool_gauges_return_to_zero_on_delivery_and_on_drop() {
    let fixture = Fixture::new();
    let s = &fixture.s;
    assert_eq!(s.spools.get(), (0, 0));
    let mut spool = None;
    let big = |n: usize| Frame::Error { code: "x".into(), message: format!("{}{n}", "y".repeat(40 * 1024)) };
    // Delivered: `frames()` consumes the prefix after taking its file.
    let mut p = Prefix::new();
    for n in 0..3 {
        p.push(fixture.dir.path(), big(n), &mut spool, &s.spools).unwrap();
    }
    assert_eq!(s.spools.get().0, 1, "one spool file is counted");
    assert!(s.spools.get().1 > 64 * 1024, "the bytes written to it are counted, migrated ones too");
    let frames = p.frames();
    assert_eq!(frames.len(), 3);
    assert_eq!(s.spools.get(), (0, 0), "a delivered prefix releases both gauges");
    // Dropped without delivery: a witness discard, a slow socket closed, a socket that goes.
    let mut p = Prefix::new();
    for n in 0..3 {
        p.push(fixture.dir.path(), big(n), &mut spool, &s.spools).unwrap();
    }
    assert_eq!(s.spools.get().0, 1);
    drop(p);
    assert_eq!(s.spools.get(), (0, 0), "a dropped prefix releases both gauges");
}
