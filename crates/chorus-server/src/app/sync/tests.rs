use super::*;
use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::time::TimeSource;

mod held;
mod held_erase;
mod held_off;
mod held_purge;
mod held_restore;

fn id(n: u8) -> String {
    new_id(1, [n; 10])
}
fn scope(n: u8) -> String {
    format!("space:{}", id(n))
}

/// One op a batch carries: author, space, kind, entity, payload.
type TestOp = (u8, u8, &'static str, String, serde_json::Value);
/// The same with an explicit scope (an `account:`/`server` op, or a second space).
type ScopedOp = (u8, String, &'static str, String, serde_json::Value);

struct Device {
    id: String,
    queue: queue::Queue,
    rx: mpsc::UnboundedReceiver<queue::Queued>,
}

struct Fixture {
    s: AppState,
    devices: Vec<Device>,
}

impl Fixture {
    fn new(accounts: &[u8], devices: &[(u8, u8)]) -> Self {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        Fixture::on(conn, Config::default(), accounts, devices)
    }

    fn on(conn: rusqlite::Connection, cfg: Config, accounts: &[u8], devices: &[(u8, u8)]) -> Self {
        for a in accounts {
            conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [id(*a)]).unwrap();
        }
        let s = Shared::new(conn, cfg).unwrap();
        let mut fixture = Fixture { s, devices: Vec::new() };
        {
            let conn = fixture.s.db.write(Class::Ingest);
            // As auth does at enrolment: an account holds its own `account:` scope, so an
            // `account:` op has a scope to be delivered in.
            for a in accounts {
                crate::access::scope::grant(&conn, &id(*a), &format!("account:{}", id(*a))).unwrap();
            }
            for (account, device) in devices {
                // two devices of each account, all holding the same scopes as their account
                conn.execute(
                    "INSERT OR IGNORE INTO device(id,account_id,short_id,name,platform,public_key,created_at)
                     VALUES (?1,?2,?1,?1,'cli','key',0)",
                    rusqlite::params![id(*device), id(*account)],
                )
                .unwrap();
                let scopes = crate::access::scope::scopes_of(&conn, &id(*account)).unwrap();
                let (queue, rx) = queue::Queue::new(0, 0);
                register(
                    &fixture.s,
                    &conn,
                    &queue,
                    &id(*account),
                    &id(*device),
                    scopes,
                    None,
                    Vec::new(),
                    &std::sync::atomic::AtomicBool::new(false),
                );
                fixture.devices.push(Device { id: id(*device), queue, rx });
            }
        }
        fixture
    }

    /// Apply one op and fan it out with `fan`: the reference (`true`) or the indexed version.
    fn batch(&self, reference: bool, skip: Option<&str>, ops: Vec<TestOp>) -> anyhow::Result<()> {
        self.batch_at(
            reference,
            skip,
            ops.into_iter().map(|(a, s, kind, entity, payload)| (a, scope(s), kind, entity, payload)).collect(),
        )
    }

    /// [`Fixture::batch`] with an explicit scope per op: an `account:` or `server` op, or ops
    /// of two spaces in one batch.
    fn batch_at(&self, reference: bool, skip: Option<&str>, ops: Vec<ScopedOp>) -> anyhow::Result<()> {
        let conn = self.s.db.write(Class::Ingest);
        let accepted: Vec<ingest::Accepted> = ops
            .into_iter()
            .map(|(author, at, kind, entity, payload)| apply_at(&conn, author, &at, kind, &entity, payload))
            .collect();
        if reference {
            fan_out_reference(&self.s, &conn, &accepted, skip)
        } else {
            fan_out(&self.s, &conn, &accepted, skip)
        }
    }

    /// Space access as the API grants it when it creates a space (`spaces.rs`): a row only, so
    /// it is visible to the fan-out on the next scope-changing op.
    fn grant(&self, account: u8, at: &str) {
        let conn = self.s.db.write(Class::Other);
        crate::access::scope::grant(&conn, &id(account), at).unwrap();
    }

    /// One device's per-device delivery state. Neither field touches the scope index; both
    /// fixtures of a comparison must be set the same way.
    fn set_device(&self, device: u8, window: Option<i64>, paused: &[String]) {
        let mut peers = self.s.peers.lock().unwrap_or_else(|e| e.into_inner());
        let p = peers.by_device.get_mut(&id(device)).expect("a registered device");
        p.window = window;
        p.paused = paused.iter().cloned().collect();
    }

    /// Every frame each device was sent, in order.
    fn frames(&mut self) -> BTreeMap<String, Vec<serde_json::Value>> {
        let mut out = BTreeMap::new();
        for device in &mut self.devices {
            let mut frames = Vec::new();
            let counters = device.queue.counters();
            while let Ok(queued) = device.rx.try_recv() {
                let (item, written) = queued.take(&counters);
                written();
                match item {
                    // the socket writer's expansion of the held slot (`queue::Counters::take_held`)
                    Outgoing::Held => {
                        for f in counters.take_held() {
                            frames.push(serde_json::to_value(Outgoing::Sync(Box::new(f))).unwrap());
                        }
                    }
                    item => frames.push(serde_json::to_value(&item).unwrap()),
                }
            }
            out.insert(device.id.clone(), frames);
        }
        out
    }
}

/// A4: one scope's ops for one device are queued in frames no bigger than the socket's byte
/// bound and no more than `MAX_FRAME_OPS` ops, in order, each naming its own last sequence.
#[test]
fn a_fan_out_frame_is_split_into_bounded_chunks() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    let s = Shared::new(conn, Config::default()).unwrap();
    let (queue, mut rx) = queue::Queue::new(0, 0);
    let peer = Peer {
        account: id(1),
        scopes: BTreeSet::new(),
        paused: BTreeSet::new(),
        window: None,
        caps: Vec::new(),
        unlogged: Default::default(),
        typing: typing::DeviceTyping::default(),
        queue,
    };
    let op = |n: i64| Op {
        id: new_id(n as u64, [1; 10]),
        kind: "message.send".into(),
        v: 1,
        scope: scope(10),
        entity_id: Some(new_id(n as u64 + 100, [2; 10])),
        hlc: chorus_core::hlc::Hlc::new(n as u64, 0, 1),
        device_at: n,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"text": "x".repeat(300)}),
        seq: Some(n),
        account_id: Some(id(1)),
        device_id: Some(id(2)),
        occurred_at: Some(n),
        received_at: Some(n),
        unit: Vec::new(),
    };
    // 1 KiB each against a 2 KiB bound: two per frame. The last few are tiny so the op bound
    // (512) has to bind on its own.
    let ops: Vec<Op> = (1..=600).map(op).collect();
    let weights: BTreeMap<i64, usize> =
        ops.iter().map(|o| (o.seq.unwrap_or(0), if o.seq.unwrap_or(0) <= 10 { 1024 } else { 8 })).collect();
    queue_chunks(&peer, &scope(10), ops, &weights, 2_048);
    let counters = peer.queue.counters();
    let mut frames = Vec::new();
    while let Ok(queued) = rx.try_recv() {
        let (item, written) = queued.take(&counters);
        written();
        if let Outgoing::Sync(frame) = item {
            frames.push(*frame);
        }
    }
    assert!(frames.len() > 2, "the batch was split into several frames");
    let mut seen = 0i64;
    for frame in &frames {
        let Frame::Ops { ops, to, .. } = frame else { panic!("only ops frames") };
        assert!(ops.len() <= queue::MAX_FRAME_OPS, "at most MAX_FRAME_OPS ops per frame");
        if ops.iter().any(|o| o.seq == Some(1) || o.seq == Some(9)) {
            assert!(ops.len() <= 2, "two 1 KiB ops fit a 2 KiB frame, not more");
        }
        for o in ops {
            assert!(o.seq.unwrap_or(0) > seen, "order within the scope");
            seen = o.seq.unwrap_or(0);
        }
        assert_eq!(*to, seen, "each frame names its own last sequence");
    }
    assert_eq!(seen, 600, "every op was queued exactly once");
    assert!(frames.len() >= 7, "five frames for the big ops and two for the tail: {}", frames.len());
    s.shutdown();
}

/// A4: a push batch beyond any honest client's (`BATCH_OPS` × 4) is refused before any work,
/// with the retryable `rate_limited` the clients already understand, and nothing is stored.
#[test]
fn a_push_batch_over_the_op_cap_is_refused_before_any_work() {
    let fixture = Fixture::new(&[1], &[(1, 2)]);
    let s = &fixture.s;
    let conn = s.db.write(Class::Ingest);
    let session = ingest::Session {
        caps: Vec::new(),
        account_id: id(1),
        device_id: id(2),
        sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
    };
    drop(conn);
    let (queue, mut rx) = queue::Queue::new(0, 0);
    let ops: Vec<Op> = (0..4 * chorus_core::sync::BATCH_OPS + 1)
        .map(|n| Op {
            id: new_id(n as u64 + 5_000, [7; 10]),
            kind: "message.send".into(),
            v: 1,
            scope: scope(10),
            entity_id: Some(new_id(n as u64 + 6_000, [8; 10])),
            hlc: chorus_core::hlc::Hlc::new(n as u64, 0, 1),
            device_at: n as i64,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload: json!({}),
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        })
        .collect();
    let count = ops.len();
    push(s, &queue, &session, "b".into(), ops, false, None, Default::default()).unwrap();
    let counters = queue.counters();
    let (item, written) = rx.try_recv().expect("one ack").take(&counters);
    written();
    let Outgoing::Sync(frame) = item else { panic!("an ack frame") };
    let Frame::Ack { results, .. } = *frame else { panic!("an ack frame") };
    assert_eq!(results.len(), count, "one result per op");
    for r in results {
        let error = r.error.expect("refused");
        assert_eq!(error.code, "rate_limited");
        assert!(error.retry, "retryable, so a client that can split will");
    }
    let stored: i64 = s.db.read(Class::Other).query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
    assert_eq!(stored, 0, "nothing was stored");
}

/// R2d2b r2 (Astra High 1): the ops of a unit (SYNC §6.5) are taken all or none. A refused
/// companion refuses the unit, a unit that did not arrive whole is refused, a held one is held
/// whole, and what is stored and sent on carries no unit.
#[test]
fn a_unit_is_taken_whole_or_not_at_all() {
    let mut fixture = Fixture::new(&[1, 9], &[(1, 2), (1, 3)]);
    let s = &fixture.s;
    let session = ingest::Session {
        caps: Vec::new(),
        account_id: id(1),
        device_id: id(2),
        sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
    };
    let make = |n: u64, account: u8, name: &str| Op {
        id: new_id(n, [7; 10]),
        kind: "member.create".into(),
        v: 1,
        scope: format!("account:{}", id(account)),
        entity_id: Some(new_id(n, [8; 10])),
        hlc: Hlc::new(n, 0, 1),
        device_at: n as i64,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"name": name}),
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    };
    let unit = |mut ops: Vec<Op>, ids: &[String]| {
        for o in &mut ops {
            o.unit = ids.to_vec();
        }
        ops
    };
    let send_as = |ops: Vec<Op>, restore: bool| {
        let (queue, mut rx) = queue::Queue::new(0, 0);
        push(s, &queue, &session, "b".into(), ops, restore, None, Default::default()).unwrap();
        let counters = queue.counters();
        let (item, written) = rx.try_recv().expect("one ack").take(&counters);
        written();
        let Outgoing::Sync(frame) = item else { panic!("an ack frame") };
        let Frame::Ack { results, .. } = *frame else { panic!("an ack frame") };
        results
    };
    let send = |ops: Vec<Op>| send_as(ops, false);
    let stored = || -> i64 { s.db.read(Class::Other).query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap() };
    // a companion in another account's scope is refused, and so is the op it came with
    let (a, b) = (make(10, 1, "Wren"), make(11, 9, "Ember"));
    let ids = [a.id.clone(), b.id.clone()];
    let results = send(unit(vec![a, b], &ids));
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| r.error.as_ref().is_some_and(|e| !e.retry)), "{results:?}");
    assert!(results[0].error.as_ref().unwrap().message.contains("goes with"), "{results:?}");
    assert_eq!(stored(), 0, "the valid one was not kept either");
    // a unit that did not arrive whole is refused: never half of it
    let (c, d) = (make(12, 1, "Ash"), make(13, 1, "Kai"));
    let ids = [c.id.clone(), d.id.clone(), new_id(14, [7; 10])];
    let results = send(unit(vec![c, d], &ids));
    assert!(results.iter().all(|r| r.error.is_some()), "{results:?}");
    assert_eq!(stored(), 0);
    // a whole unit of good ops is taken, and none of them keeps its unit
    let (e, f) = (make(15, 1, "Moss"), make(16, 1, "Kit"));
    let ids = [e.id.clone(), f.id.clone()];
    let results = send(unit(vec![e.clone(), f.clone()], &ids));
    assert!(results.iter().all(|r| r.error.is_none()), "{results:?}");
    assert_eq!(stored(), 2);
    // the account's other device gets them as stored: no unit
    let other = fixture.devices.iter_mut().find(|d| d.id == id(3)).unwrap();
    let counters = other.queue.counters();
    let mut seen = Vec::new();
    while let Ok(q) = other.rx.try_recv() {
        let (item, written) = q.take(&counters);
        written();
        seen.push(serde_json::to_string(&item).unwrap());
    }
    assert!(seen.iter().any(|t| t.contains(&ids[0])), "sent on: {seen:?}");
    assert!(seen.iter().all(|t| !t.contains("\"unit\"")), "{seen:?}");
    // the same unit again (its ack was lost) is answered as taken
    let results = send(unit(vec![e, f], &ids));
    assert!(results.iter().all(|r| r.error.is_none()), "{results:?}");
    assert_eq!(stored(), 2);
    // Helium r2 H1: an op of another account never completes a unit, and its existence is not
    // told: naming one is answered as naming nothing
    let foreign = {
        let conn = s.db.write(Class::Ingest);
        apply_at(
            &conn,
            9,
            &format!("account:{}", id(9)),
            "member.create",
            &new_id(30, [8; 10]),
            json!({"name": "Robin"}),
        )
        .op
        .id
    };
    let g = make(17, 1, "Fern");
    let ids = [g.id.clone(), foreign.clone()];
    let named = send(unit(vec![g.clone()], &ids));
    let nothing = send(unit(vec![g], &[new_id(17, [7; 10]), new_id(31, [7; 10])]));
    assert_eq!(named[0].error.as_ref().map(|e| e.code.clone()), Some("incomplete_unit".into()), "{named:?}");
    assert_eq!(named[0].error, nothing[0].error);
    assert_eq!(stored(), 3);
    // Helium r2 M5: a unit of the wrong shape is refused before anything is looked up
    for bad in [vec![new_id(18, [7; 10])], vec![new_id(18, [7; 10]), new_id(18, [7; 10])]] {
        let results = send(unit(vec![make(18, 1, "Bad")], &bad));
        assert!(results[0].error.as_ref().is_some_and(|e| !e.retry), "{bad:?}: {results:?}");
    }
    let many: Vec<String> = (0..=chorus_core::sync::MAX_UNIT as u64).map(|n| new_id(19, [n as u8; 10])).collect();
    let mut big = make(19, 1, "Big");
    big.id = many[0].clone();
    let results = send(unit(vec![big], &many));
    assert!(results[0].error.as_ref().is_some_and(|e| !e.retry), "{results:?}");
    assert_eq!(stored(), 3);
    // Helium r2 H2: a restore re-push never stores or sends on a unit
    let other = fixture.devices.iter_mut().find(|d| d.id == id(3)).unwrap();
    while other.rx.try_recv().is_ok() {}
    let r = make(20, 1, "Rue");
    let rid = r.id.clone();
    let results = send_as(unit(vec![r], &[rid.clone(), new_id(21, [7; 10])]), true);
    let counters = other.queue.counters();
    let mut seen = Vec::new();
    while let Ok(q) = other.rx.try_recv() {
        let (item, written) = q.take(&counters);
        written();
        seen.push(serde_json::to_string(&item).unwrap());
    }
    assert!(seen.iter().all(|t| !t.contains("\"unit\"")), "{results:?} {seen:?}");
}

/// Astra d547: another account's stored op is never a duplicate (H1, single ops and units), an op
/// stored before keeps its answer when its unit is refused (M5), a run naming an op twice is
/// refused (L6), and a unit held in a real hold (slow mode) is held whole and taken whole later.
#[test]
fn a_unit_meets_foreign_ids_stored_ops_repeats_and_holds() {
    let fixture = Fixture::new(&[1, 9], &[(1, 2), (9, 4)]);
    let s = &fixture.s;
    let session = |account: u8, device: u8| ingest::Session {
        caps: Vec::new(),
        account_id: id(account),
        device_id: id(device),
        sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
    };
    let make = |n: u64, scope: String, kind: &str, payload: serde_json::Value| Op {
        id: new_id(n, [7; 10]),
        kind: kind.into(),
        v: 1,
        scope,
        entity_id: Some(new_id(n, [8; 10])),
        hlc: Hlc::new(n, 0, 1),
        device_at: n as i64,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    };
    let member =
        |n: u64, account: u8| make(n, format!("account:{}", id(account)), "member.create", json!({"name": "x"}));
    let unit = |ops: &mut [&mut Op]| {
        let ids: Vec<String> = ops.iter().map(|o| o.id.clone()).collect();
        for o in ops.iter_mut() {
            o.unit = ids.clone();
        }
    };
    let send = |who: (u8, u8), ops: Vec<Op>| {
        let (queue, mut rx) = queue::Queue::new(0, 0);
        push(s, &queue, &session(who.0, who.1), "b".into(), ops, false, None, Default::default()).unwrap();
        let counters = queue.counters();
        let (item, written) = rx.try_recv().expect("one ack").take(&counters);
        written();
        let Outgoing::Sync(frame) = item else { panic!("an ack frame") };
        let Frame::Ack { results, .. } = *frame else { panic!("an ack frame") };
        results
    };
    let stored = || -> i64 { s.db.read(Class::Other).query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap() };
    // H1: account 9's op, then account 1 pushing an op with its id
    let theirs = member(40, 9);
    assert_eq!(send((9, 4), vec![theirs.clone()])[0].error, None);
    assert_eq!(stored(), 1);
    let mut forged = theirs.clone();
    forged.scope = scope(99); // a space account 1 may not write
    let mut free = forged.clone();
    free.id = new_id(41, [7; 10]);
    let named = send((1, 2), vec![forged]);
    let control = send((1, 2), vec![free]);
    assert_eq!(named[0].seq, None, "{named:?}");
    assert_eq!(named[0].error, control[0].error, "a taken id is answered as a free one");
    let mut mine = theirs.clone();
    mine.scope = format!("account:{}", id(1));
    mine.entity_id = Some(new_id(47, [8; 10])); // a member of its own
    let rs = send((1, 2), vec![mine.clone()]);
    assert!(rs[0].seq.is_none() && rs[0].account_id.is_none(), "{rs:?}");
    assert_eq!(rs[0].error.as_ref().map(|e| e.code.as_str()), Some("unprocessable"));
    let mut fresh = member(42, 1);
    unit(&mut [&mut fresh, &mut mine]);
    let rs = send((1, 2), vec![fresh, mine]);
    assert!(rs.iter().all(|r| r.seq.is_none() && r.error.is_some()), "{rs:?}");
    assert_eq!(stored(), 1, "nothing of the unit was kept");
    // M5: A stored alone, then [A, bad B] as a unit: A keeps its stamp
    let mut a = member(43, 1);
    let seeded = send((1, 2), vec![a.clone()]);
    assert_eq!(seeded[0].error, None);
    let mut b = member(44, 1);
    b.scope = scope(99);
    unit(&mut [&mut a, &mut b]);
    let rs = send((1, 2), vec![a, b]);
    assert_eq!(rs[0], seeded[0], "{rs:?}");
    assert!(rs[1].error.as_ref().is_some_and(|e| !e.retry && e.code != "unit_refused"), "{rs:?}");
    assert_eq!(stored(), 2);
    // L6: a run naming an op twice
    let (mut c, mut d) = (member(45, 1), member(46, 1));
    unit(&mut [&mut c, &mut d]);
    let rs = send((1, 2), vec![c.clone(), d.clone(), c, d]);
    assert!(rs.iter().all(|r| r.error.as_ref().is_some_and(|e| e.code == "bad_unit")), "{rs:?}");
    assert_eq!(stored(), 2);
    // a real hold: account 9 in a slow-mode channel of account 1's space
    let (x, ch) = (new_id(2, [60; 10]), new_id(2, [61; 10]));
    let sx = format!("space:{x}");
    {
        let conn = s.db.write(Class::Ingest);
        for who in [1, 9] {
            crate::access::scope::grant(&conn, &id(who), &sx).unwrap();
        }
        let owner = id(1);
        ingest::server_op(&conn, &owner, "space.create", &sx, Some(&x), json!({"kind": "shared", "name": "X"}), 0)
            .unwrap();
        for who in [1, 9] {
            ingest::server_op(&conn, &owner, "space.join", &sx, Some(&x), json!({"account_id": id(who)}), 0).unwrap();
        }
        ingest::server_op(&conn, &owner, "channel.create", &sx, Some(&ch), json!({"space_id": x, "name": "slow"}), 0)
            .unwrap();
        ingest::server_op(&conn, &owner, "channel.set", &sx, Some(&ch), json!({"settings": {"slow_mode_s": 30}}), 0)
            .unwrap();
    }
    let text = |n: u64| make(n, sx.clone(), "message.send", json!({"channel_id": ch, "text": "hi", "authors": []}));
    assert_eq!(send((9, 4), vec![text(50)])[0].error, None);
    let before = stored();
    let (mut m, mut r) = (text(51), member(52, 9));
    unit(&mut [&mut m, &mut r]);
    let rs = send((9, 4), vec![m.clone(), r.clone()]);
    let held: Vec<_> = rs.iter().map(|r| r.error.clone().map(|e| (e.code, e.retry, e.retry_after_ms))).collect();
    assert_eq!(held[0].as_ref().map(|h| (h.0.as_str(), h.1)), Some(("slow_mode", true)), "{rs:?}");
    assert_eq!(
        held[1].as_ref().map(|h| (h.0.as_str(), h.1, h.2)),
        Some(("unit_waiting", true, held[0].as_ref().unwrap().2))
    );
    assert_eq!(stored(), before, "nothing of a held unit is stored");
    // the wait over (slow mode off), the same unit is taken whole
    {
        let conn = s.db.write(Class::Ingest);
        ingest::server_op(&conn, &id(1), "channel.set", &sx, Some(&ch), json!({"settings": {"slow_mode_s": 0}}), 0)
            .unwrap();
    }
    let after = stored();
    let rs = send((9, 4), vec![m, r]);
    assert!(rs.iter().all(|r| r.error.is_none()), "{rs:?}");
    assert_eq!(stored(), after + 2);
}

/// Astra d547 r2 Low (metrics): a unit's ops are counted once, by their final answers, after
/// the unit is decided: a held unit is all held, a refused one all refused, nothing of either
/// counted as accepted, and an op stored before is a duplicate. Read from what `accept_unit`
/// returns, not the process-wide counters other tests move.
#[test]
fn a_unit_counts_each_op_once_by_its_final_answer() {
    use ingest::Outcome;
    let fixture = Fixture::new(&[1, 9], &[(1, 2), (9, 4)]);
    let s = &fixture.s;
    let sess = ingest::Session {
        caps: Vec::new(),
        account_id: id(9),
        device_id: id(4),
        sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
    };
    let make = |n: u64, scope: String, kind: &str, payload: serde_json::Value| Op {
        id: new_id(n, [7; 10]),
        kind: kind.into(),
        v: 1,
        scope,
        entity_id: Some(new_id(n, [8; 10])),
        hlc: Hlc::new(n, 0, 1),
        device_at: n as i64,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    };
    let member = |n: u64| make(n, format!("account:{}", id(9)), "member.create", json!({"name": "x"}));
    let unit = |mut ops: Vec<Op>| {
        let ids: Vec<String> = ops.iter().map(|o| o.id.clone()).collect();
        for o in &mut ops {
            o.unit = ids.clone();
        }
        ops
    };
    let (x, ch) = (new_id(2, [60; 10]), new_id(2, [61; 10]));
    let sx = format!("space:{x}");
    let now = crate::now_ms();
    let conn = s.db.write(Class::Ingest);
    for who in [1, 9] {
        crate::access::scope::grant(&conn, &id(who), &sx).unwrap();
    }
    let owner = id(1);
    ingest::server_op(&conn, &owner, "space.create", &sx, Some(&x), json!({"kind": "shared", "name": "X"}), 0).unwrap();
    for who in [1, 9] {
        ingest::server_op(&conn, &owner, "space.join", &sx, Some(&x), json!({"account_id": id(who)}), 0).unwrap();
    }
    ingest::server_op(&conn, &owner, "channel.create", &sx, Some(&ch), json!({"space_id": x, "name": "slow"}), 0)
        .unwrap();
    ingest::server_op(&conn, &owner, "channel.set", &sx, Some(&ch), json!({"settings": {"slow_mode_s": 30}}), 0)
        .unwrap();
    let text = |n: u64| make(n, sx.clone(), "message.send", json!({"channel_id": ch, "text": "hi", "authors": []}));
    assert_eq!(ingest::accept(&conn, &sess, text(50), now, false).unwrap().0.error, None);
    let mut held = Vec::new();
    let mut decide = |run: Vec<Op>| accept_unit(&conn, &sess, run, now, &mut held, &Default::default()).unwrap().2;
    // [fresh, slow]: two held
    let outcomes = decide(unit(vec![member(51), text(52)]));
    assert_eq!(outcomes, vec![Outcome::Held("unit_waiting".into()), Outcome::Held("slow_mode".into())]);
    // [fresh, forbidden]: two refused
    let mut bad = member(54);
    bad.scope = scope(99);
    assert_eq!(decide(unit(vec![member(53), bad.clone()])), vec![Outcome::Rejected, Outcome::Rejected]);
    // [stored, refused]: the stored one is a duplicate
    let stored = member(55);
    assert!(ingest::accept(&conn, &sess, stored.clone(), now, false).unwrap().1.is_some());
    assert_eq!(decide(unit(vec![stored, bad])), vec![Outcome::Duplicate, Outcome::Rejected]);
    // the rest of a unit whose other op this account stored before and did not send again: whole
    // (a `stored` that never finds it would refuse this `incomplete_unit`; Astra d547 r3)
    let kept = member(58);
    assert!(ingest::accept(&conn, &sess, kept.clone(), now, false).unwrap().1.is_some());
    let rest = unit(vec![kept, member(59)]).remove(1);
    assert_eq!(decide(vec![rest]), vec![Outcome::Accepted]);
    // a whole unit taken: each accepted once
    assert_eq!(decide(unit(vec![member(56), member(57)])), vec![Outcome::Accepted, Outcome::Accepted]);
}

/// Astra d547 r2 High 1: a restore push of an op id this account cannot receive (an aside of
/// another account) gets no stamp, inside or outside the restore window: the same stamp-free
/// failure as the same submission under a free id. The per-op reader decision
/// (`access::read::receives`) decides, not scope membership, and only while the window is
/// open. Readable replay inside the window and the account's own retries, after the window
/// too, still get the stored stamp.
#[test]
fn a_restore_push_never_gets_the_stamp_of_an_op_it_cannot_receive() {
    let fixture = Fixture::new(&[1, 2, 3], &[(1, 11), (2, 21), (3, 31)]);
    let s = &fixture.s;
    let chat = id(20);
    let (created, private, public, aside) = {
        let conn = s.db.write(Class::Ingest);
        for a in [1, 2] {
            crate::access::scope::grant(&conn, &id(a), &scope(10)).unwrap();
        }
        let private =
            apply_at(&conn, 1, &format!("account:{}", id(1)), "member.create", &id(30), json!({"name": "Ash"})).op;
        let created = apply(&conn, 1, 10, "space.create", &id(10), json!({"name": "Club", "kind": "shared"})).op;
        apply(&conn, 1, 10, "channel.create", &chat, json!({"space_id": id(10), "kind": "text", "name": "chat"}));
        apply(&conn, 1, 10, "space.join", &id(10), json!({"account_id": id(2)}));
        let public =
            apply(&conn, 1, 10, "message.send", &id(40), json!({"channel_id": chat, "text": "hello", "entities": []}))
                .op;
        let aside = apply(
            &conn,
            1,
            10,
            "message.send",
            &id(41),
            json!({"channel_id": chat, "text": "an aside", "visibility": {"mode": "system_only"}, "entities": []}),
        )
        .op;
        assert!(crate::access::read::op_visible_to(&conn, &id(2), &public).unwrap());
        assert!(!crate::access::read::op_visible_to(&conn, &id(2), &aside).unwrap());
        (created, private, public, aside)
    };
    let session = |account: u8, device: u8| ingest::Session {
        caps: Vec::new(),
        account_id: id(account),
        device_id: id(device),
        sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
    };
    let send = |who: (u8, u8), op: Op, restore: bool| {
        let (queue, mut rx) = queue::Queue::new(0, 0);
        push(s, &queue, &session(who.0, who.1), "b".into(), vec![op], restore, None, Default::default()).unwrap();
        let counters = queue.counters();
        let (item, written) = rx.try_recv().expect("one ack").take(&counters);
        written();
        let Outgoing::Sync(frame) = item else { panic!("an ack frame") };
        let Frame::Ack { mut results, .. } = *frame else { panic!("an ack frame") };
        results.remove(0)
    };
    let stampless = |r: &chorus_core::sync::AckResult| {
        r.seq.is_none() && r.account_id.is_none() && r.device_id.is_none() && r.occurred_at.is_none()
    };
    // the hidden id in an otherwise invalid submission, against the same under a free id
    let mut forged = aside.clone();
    forged.scope = scope(99);
    let mut free = forged.clone();
    free.id = new_id(77, [7; 10]);
    let window = |open: bool| {
        let conn = s.db.write(Class::Ingest);
        if open {
            crate::reconcile::start(&conn, crate::now_ms()).unwrap();
        } else {
            crate::reconcile::close(&conn).unwrap();
        }
    };
    for open in [false, true] {
        window(open);
        let hidden = send((2, 21), forged.clone(), true);
        let control = send((2, 21), free.clone(), true);
        assert!(stampless(&hidden) && hidden.error.is_some(), "window open {open}: {hidden:?}");
        assert_eq!(hidden.error, control.error, "window open {open}");
        // its own scope, as stored: still no stamp
        let as_stored = send((2, 21), aside.clone(), true);
        assert!(stampless(&as_stored) && as_stored.error.is_some(), "window open {open}: {as_stored:?}");
    }
    // readable replay inside the window: the stored stamp
    window(true);
    let replay = send((2, 21), public.clone(), true);
    assert_eq!((replay.error.clone(), replay.seq, replay.account_id.clone()), (None, public.seq, Some(id(1))));
    // the author's own retries, inside the window and after it
    assert_eq!(send((1, 11), aside.clone(), true).seq, aside.seq);
    window(false);
    assert_eq!(send((1, 11), aside.clone(), true).seq, aside.seq);
    assert_eq!(send((1, 11), aside.clone(), false).seq, aside.seq);
    // a device back after the window closed: the readable copy still gets the stamp ordinary sync
    // would hand it, the hidden one still nothing
    let late = send((2, 21), public.clone(), true);
    assert_eq!((late.error.clone(), late.seq, late.account_id.clone()), (None, public.seq, Some(id(1))));
    let late = send((2, 21), aside.clone(), true);
    assert!(stampless(&late) && late.error.is_some(), "{late:?}");

    // Astra d547 r3: the per-op reader presumes the scope check ordinary sync makes first. An
    // account outside the stored op's scope gets nothing for a known id, whatever its kind.
    let outsider_gets_nothing = |who: (u8, u8), stored: &Op, case: &str| {
        for open in [false, true] {
            window(open);
            // under a scope nobody has, and as stored
            for at in [scope(99), stored.scope.clone()] {
                let mut known = stored.clone();
                known.scope = at;
                let mut free = known.clone();
                free.id = new_id(78, [7; 10]);
                let (known, free) = (send(who, known, true), send(who, free, true));
                assert!(stampless(&known) && known.error.is_some(), "{case}, window open {open}: {known:?}");
                assert_eq!(known.error, free.error, "{case}, window open {open}");
            }
        }
    };
    // never granted the scope
    outsider_gets_nothing((3, 31), &created, "a space's creation, to an account never in it");
    outsider_gets_nothing((3, 31), &public, "a public message, to an account never in its space");
    // a private account-scope op
    outsider_gets_nothing((3, 31), &private, "another account's own op");
    outsider_gets_nothing((2, 21), &private, "another account's own op, to a co-member");
    // a member that had them by sync, before and after losing the scope
    assert_eq!(send((2, 21), created.clone(), true).seq, created.seq);
    crate::access::scope::revoke(&s.db.write(Class::Ingest), &id(2), &scope(10)).unwrap();
    outsider_gets_nothing((2, 21), &created, "a space's creation, after revocation");
    outsider_gets_nothing((2, 21), &public, "a public message, after revocation");
    // its author still settles its own
    assert_eq!(send((1, 11), created.clone(), true).seq, created.seq);
}

fn apply(
    conn: &Connection,
    author: u8,
    space: u8,
    kind: &str,
    entity: &str,
    payload: serde_json::Value,
) -> ingest::Accepted {
    apply_at(conn, author, &scope(space), kind, entity, payload)
}

/// [`apply`] in an explicit scope (an `account:` or `server` op, or a second space).
fn apply_at(
    conn: &Connection,
    author: u8,
    at: &str,
    kind: &str,
    entity: &str,
    payload: serde_json::Value,
) -> ingest::Accepted {
    let next: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM op", [], |r| r.get(0)).unwrap();
    let mut op = Op {
        id: new_id(next as u64 + 5000, [241; 10]),
        kind: kind.into(),
        v: 1,
        scope: at.into(),
        entity_id: Some(entity.to_string()),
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
        account_id: Some(id(author)),
        device_id: Some(id(200)),
        occurred_at: Some(next * 10),
        received_at: Some(next),
        unit: Vec::new(),
    };
    assert!(chorus_core::op::validate(&op).is_ok(), "{kind} must be projectable");
    conn.execute_batch("SAVEPOINT reference_op").unwrap();
    op.seq = Some(oplog::insert(conn, &op, false, false).unwrap());
    crate::project::after_insert(conn, &op).unwrap();
    conn.execute_batch("RELEASE reference_op").unwrap();
    ingest::Accepted { op, derived: vec![] }
}

/// The same batches through both fan-outs: every device must receive exactly the same frames,
/// in the same order. Joins, leaves and permission changes move scope lists; a late public
/// send backfills; an aside and a read mark reach only their own account.
#[test]
fn the_indexed_fan_out_sends_exactly_the_reference_frames() {
    let pushed = id(11);
    let mut both = [
        Fixture::new(&[1, 2, 3], &[(1, 11), (1, 12), (2, 21), (3, 31)]),
        Fixture::new(&[1, 2, 3], &[(1, 11), (1, 12), (2, 21), (3, 31)]),
    ];
    let chat = id(20);
    let other = id(21);
    let second = id(22);
    // The owner's space access is the API's, not a `space.join`'s (`spaces.rs` grants it before
    // the create), so both fixtures get it the same way before anything is fanned out.
    for f in both.iter() {
        for space in [10u8, 11] {
            f.grant(1, &scope(space));
        }
    }
    // The two fixtures must start from identical state.
    let setup: Vec<Vec<TestOp>> = vec![vec![
        (1, 10, "space.create", id(10), json!({"name": "Club", "kind": "shared"})),
        (1, 10, "channel.create", chat.clone(), json!({"space_id": id(10), "kind": "text", "name": "chat"})),
        (1, 10, "channel.create", other.clone(), json!({"space_id": id(10), "kind": "text", "name": "other"})),
        (1, 10, "space.join", id(10), json!({"account_id": id(2)})),
        // A second space the owner holds and account 2 does not: a batch may span both.
        (1, 11, "space.create", id(11), json!({"name": "Studio", "kind": "shared"})),
        (1, 11, "channel.create", second.clone(), json!({"space_id": id(11), "kind": "text", "name": "studio"})),
    ]];
    for (i, ops) in setup.into_iter().enumerate() {
        for (n, fixture) in both.iter_mut().enumerate() {
            fixture.batch(n == 1, None, ops.clone()).unwrap();
        }
        let (a, b) = (both[0].frames(), both[1].frames());
        assert_eq!(a, b, "batch {i} differs");
    }
    // A windowed device (old `message.*` ops are outside its window) and a device with the
    // first space paused: neither field touches the index, and every frame must still match.
    for f in both.iter() {
        f.set_device(12, Some(60), &[]);
        f.set_device(21, None, &[scope(10)]);
    }
    let raw: Vec<(Option<String>, Vec<TestOp>)> = vec![
        (None, vec![(1, 10, "message.send", id(40), json!({"channel_id": chat, "text": "hello", "entities": []}))]),
        (
            None,
            vec![(
                1,
                10,
                "message.send",
                id(41),
                json!({"channel_id": chat, "text": "an aside", "visibility": {"mode": "system_only"}, "entities": []}),
            )],
        ),
        (
            Some(pushed.clone()),
            vec![(
                1,
                10,
                "reaction.add",
                id(40),
                json!({"target_type": "message", "target_id": id(40), "member_id": id(90), "emoji": "x"}),
            )],
        ),
        (
            None,
            vec![
                (2, 10, "message.send", id(42), json!({"channel_id": other, "text": "from account 2", "entities": []})),
                (1, 10, "message.edit", id(42), json!({"message_id": id(42), "text": "edited", "entities": []})),
            ],
        ),
        (
            None,
            vec![(
                1,
                10,
                "channel.set_permission",
                other.clone(),
                json!({"target_type": "account", "target_id": id(2), "allow": [], "deny": ["view"]}),
            )],
        ),
        (
            None,
            vec![
                // A guest: not a member, but an account override on one channel gives account 3
                // the space's scope, so its scope list changes without any `space.*` op.
                (
                    1,
                    10,
                    "channel.set_permission",
                    chat.clone(),
                    json!({"target_type": "account", "target_id": id(3), "allow": ["view"], "deny": []}),
                ),
            ],
        ),
        (
            None,
            vec![(
                1,
                10,
                "space.set_permission",
                id(10),
                json!({"target_type": "role", "target_id": "everyone", "deny": ["history"], "allow": []}),
            )],
        ),
        (None, vec![(1, 10, "space.leave", id(10), json!({"account_id": id(2)}))]),
        (None, vec![(1, 10, "space.join", id(10), json!({"account_id": id(2)}))]),
        (
            None,
            vec![(
                1,
                10,
                "read.mark",
                id(40),
                json!({"channel_id": chat, "message_id": id(40), "reader_member_id": ""}),
            )],
        ),
        (None, vec![(1, 10, "message.delete", id(41), json!({})), (1, 10, "message.restore", id(41), json!({}))]),
        (None, vec![(1, 10, "space.set_role", id(10), json!({"account_id": id(2), "role": "admin"}))]),
        (
            None,
            vec![(
                1,
                10,
                "message.send",
                id(43),
                json!({"channel_id": chat, "text": "public again", "entities": [], "reply_to": id(41)}),
            )],
        ),
    ];
    let mut batches: Vec<(Option<String>, Vec<ScopedOp>)> = raw
        .into_iter()
        .map(|(skip, ops)| {
            (skip, ops.into_iter().map(|(a, s, kind, entity, payload)| (a, scope(s), kind, entity, payload)).collect())
        })
        .collect();
    batches.push((
        None,
        vec![(
            1,
            scope(10),
            "channel.set_permission",
            chat.clone(),
            // The guest's last override: its scope list loses the space, and the index must
            // lose the pair too (that is what the final consistency check walks).
            json!({"target_type": "account", "target_id": id(3), "allow": [], "deny": ["view"]}),
        )],
    ));
    batches.push((
        None,
        vec![
            // The two scopes every device holds, neither of them a space's.
            (1, format!("account:{}", id(1)), "member.create", id(70), json!({"name": "Kai"})),
            (1, "server".to_string(), "emoji.create", id(71), json!({"name": "wave", "blob_hash": "a".repeat(64)})),
        ],
    ));
    batches.push((
        None,
        vec![
            // One batch spanning two spaces; account 2 is only in the first.
            (
                1,
                scope(10),
                "message.send",
                id(44),
                json!({"channel_id": chat.clone(), "text": "in ten", "entities": []}),
            ),
            (
                1,
                scope(11),
                "message.send",
                id(45),
                json!({"channel_id": second.clone(), "text": "in eleven", "entities": []}),
            ),
        ],
    ));
    for (i, (skip, ops)) in batches.into_iter().enumerate() {
        let (mut a, mut b) = (None, None);
        for (n, fixture) in both.iter_mut().enumerate() {
            let result = fixture.batch_at(n == 1, skip.as_deref(), ops.clone());
            if n == 0 {
                a = Some(result.map(|_| fixture.frames()));
            } else {
                b = Some(result.map(|_| fixture.frames()));
            }
        }
        let (a, b) = (a.unwrap().unwrap(), b.unwrap().unwrap());
        assert_eq!(a, b, "batch {i} ({skip:?}) sent different frames");
    }
    // And the index is in step with what the reference walked, guest included.
    let peers = both[0].s.peers.lock().unwrap();
    let pairs: usize = peers.by_device.values().map(|p| p.scopes.len()).sum();
    assert_eq!(peers.index_size(), pairs, "every scope of every device is indexed exactly once");
    assert!(
        !peers.by_device[&id(31)].scopes.contains(&scope(10)),
        "the guest lost the space with its last override, and the index lost it too"
    );
}
/// G3b step 5: a device signed out *while* its catch-up pages are being read cannot receive ops
/// accepted after the sign-out. The pages come from a snapshot that knew nothing of the
/// sign-out; the writer-held handoff rechecks the device before anything is queued, and because
/// acceptance and the sign-out need that same writer, nothing accepted after it can be in the
/// frames either. The test signs one device out in the middle of a long build.
///
/// The database is file-backed so the build reads through its own snapshot connection, as it
/// does in production: with a private in-memory database the snapshot borrows the writer, and
/// the sign-out could then only land after the handoff (a race, not a test).
#[test]
fn a_device_signed_out_during_its_pages_receives_no_later_ops() {
    let dir = crate::app::TestDir::new("signed-out-pages");
    let mut cfg = Config::default();
    cfg.server.data_dir = dir.path().to_path_buf();
    cfg.server.db_readers = 1;
    let mut conn = crate::db::open(&cfg.db_path()).unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [id(1)]).unwrap();
    conn.execute(
        "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
         VALUES (?1,?2,?1,?1,'cli','key',0)",
        rusqlite::params![id(9), id(1)],
    )
    .unwrap();
    let s = Shared::new(conn, cfg).unwrap();
    let (queue, mut rx) = queue::Queue::new(0, 0);
    let session = ingest::Session {
        caps: Vec::new(),
        account_id: id(1),
        device_id: id(9),
        sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
    };
    {
        let conn = s.db.write(Class::Ingest);
        apply(&conn, 1, 10, "space.create", &id(10), json!({"name": "Club", "kind": "shared"}));
        apply(&conn, 1, 10, "channel.create", &id(20), json!({"space_id": id(10), "kind": "text", "name": "chat"}));
        crate::access::scope::grant(&conn, &id(1), &scope(10)).unwrap();
        // A long scope, inserted without projection: the build only has to read and filter it
        // (a message whose row is not projected yet is visible to the space's members), which
        // keeps the pagination long enough for the sign-out to land inside it.
        for n in 0..40_000i64 {
            let mut op = Op {
                id: new_id(n as u64 + 900_000, [242; 10]),
                kind: "message.send".into(),
                v: 1,
                scope: scope(10),
                entity_id: Some(new_id(n as u64 + 800_000, [243; 10])),
                hlc: chorus_core::hlc::Hlc::new(n as u64 + 10, 0, 1),
                device_at: n + 10,
                tz_offset_min: 0,
                mono: None,
                boot_id: None,
                time_source: TimeSource::Auto,
                seen_seq: 0,
                member_id: None,
                payload: json!({"channel_id": id(20), "text": "x", "entities": []}),
                seq: None,
                account_id: Some(id(1)),
                device_id: Some(id(200)),
                occurred_at: Some(n + 10),
                received_at: Some(n + 10),
                unit: Vec::new(),
            };
            op.seq = Some(oplog::insert(&conn, &op, false, false).unwrap());
        }
        let scopes = crate::access::scope::scopes_of(&conn, &id(1)).unwrap();
        register(
            &s,
            &conn,
            &queue,
            &id(1),
            &id(9),
            scopes,
            None,
            Vec::new(),
            &std::sync::atomic::AtomicBool::new(false),
        );
    }
    let worker = s.clone();
    let q = queue.clone();
    let scope_id = scope(10);
    let socket_session = session.clone();
    let pulling = std::thread::spawn(move || {
        // The socket's own pull path: a segment or more, then the writer handoff, which
        // rechecks that the device is still signed in before anything is queued.
        let mut socket = SocketSession {
            unsigned: None,
            signed: None,
            me: Some(socket_session),
            window: None,
            tab: TabFence::default(),
            close: Arc::default(),
            gone: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            catchup: None,
            spool: None,
            ahead: None,
            hello_started: None,
            sent_before: 0,
        };
        let mut step = socket.dispatch(&worker, &q, Frame::Pull { scope: scope_id, after: 0 })?;
        while matches!(step, SocketStep::Again | SocketStep::Drain) {
            step = socket.advance(&worker, &q)?;
        }
        anyhow::Ok(step)
    });
    // Wait until the pull has paused the scope (its first writer block is done, so it is or is
    // about to be reading pages), then sign the device out and accept one more op, all under
    // the writer the handoff will have to wait for.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        assert!(std::time::Instant::now() < deadline, "the pull never started");
        if s.peers.lock().unwrap().get(&id(9)).is_some_and(|p| p.paused.contains(&scope(10))) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_micros(100));
    }
    {
        let conn = s.db.write(Class::Ingest);
        crate::auth::revoke_device(&conn, &id(9), now_ms(), false).unwrap();
        apply(
            &conn,
            1,
            10,
            "message.send",
            &new_id(123_456, [244; 10]),
            json!({"channel_id": id(20), "text": "after the sign-out", "entities": []}),
        );
        assert!(!crate::auth::device_active(&conn, &id(9)));
    }
    let step = pulling.join().unwrap().unwrap();
    assert!(matches!(step, SocketStep::Close), "the handoff closes a signed-out device instead of paging it");
    let mut frames = Vec::new();
    let counters = queue.counters();
    while let Ok(queued) = rx.try_recv() {
        let (item, written) = queued.take(&counters);
        written();
        if let Outgoing::Sync(frame) = item {
            frames.push(*frame);
        }
    }
    assert!(
        frames.iter().all(|f| !matches!(f, Frame::Ops { .. })),
        "no ops frame was queued for a device signed out during its pages: {} frames",
        frames.len()
    );
    assert!(
        frames.iter().any(|f| matches!(f, Frame::Error { code, .. } if code == "unauthenticated")),
        "it is told why"
    );
    drop(rx);
    s.shutdown();
    drop(s);
}

/// A real listener with the real router, one enrolled system device, and its token and id.
async fn socket_server() -> (AppState, String, String, String) {
    socket_server_with(|_| {}).await
}

async fn socket_server_with(adjust: impl FnOnce(&mut Config)) -> (AppState, String, String, String) {
    let mut cfg = Config::default();
    adjust(&mut cfg);
    socket_server_on(crate::db::open_memory().unwrap(), cfg).await
}

/// [`socket_server`] on a connection the test opened (a file database another connection can
/// lock, for one).
async fn socket_server_on(mut conn: Connection, cfg: Config) -> (AppState, String, String, String) {
    use base64::Engine as _;
    use p256::pkcs8::EncodePublicKey as _;
    crate::db::migrate(&mut conn).unwrap();
    crate::db::set_meta(&conn, "instance_id", "test").unwrap();
    crate::db::set_meta(&conn, "epoch", "1").unwrap();
    let s = Shared::new(conn, cfg).unwrap();
    let (token, device) = {
        let mut conn = s.db.write(Class::Other);
        let code = crate::auth::create_invite(
            &conn,
            crate::auth::InviteKind::System,
            None,
            "t",
            crate::auth::INVITE_TTL_MS,
            1,
            now_ms(),
        )
        .unwrap();
        let sk = p256::ecdsa::SigningKey::from_slice(&[7u8; 32]).unwrap();
        let key = base64::engine::general_purpose::STANDARD
            .encode(sk.verifying_key().to_public_key_der().unwrap().as_bytes());
        let enrolled = crate::auth::redeem(
            &mut conn,
            &code,
            &crate::auth::DeviceIn { name: "d".into(), platform: "cli".into(), public_key: key },
            Some(&crate::auth::AccountIn { display_name: Some("sys".into()), handle: Some("sys".into()), kind: None }),
            now_ms(),
            30 * 86_400_000,
        )
        .unwrap();
        (enrolled.session.clone(), enrolled.device_id.clone())
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = listener.local_addr().unwrap().to_string();
    let router = super::super::router(s.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (s, base, token, device)
}

fn hello_frame(device: &str, token: &str) -> String {
    let mut store = chorus_core::sync::MemStore::default();
    let hello = chorus_core::sync::ClientEngine::new(device).on_connect(
        &mut store,
        chorus_core::sync::ClockReading { wall: now_ms(), mono: None, boot_id: None },
        token,
    );
    serde_json::to_string(&hello).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_push_waiting_for_the_writer_is_fenced_by_a_newer_hello() {
    fn take_frame(queue: &queue::Queue, rx: &mut mpsc::UnboundedReceiver<queue::Queued>) -> Frame {
        let counters = queue.counters();
        let (out, written) = rx.try_recv().expect("a queued frame").take(&counters);
        written();
        let Outgoing::Sync(frame) = out else { panic!("expected a sync frame") };
        *frame
    }

    let (s, _, token, device) = socket_server().await;
    let hello = |fence| {
        let mut frame: serde_json::Value = serde_json::from_str(&hello_frame(&device, &token)).unwrap();
        frame["fence"] = json!(fence);
        frame["epoch"] = json!("old epoch"); // registers during hello, no paged catch-up
        serde_json::from_value(frame).unwrap()
    };
    let new_session = || {
        SocketSession::new(
            Unsigned::take(&s, "fence-test".into()).unwrap(),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
    };
    let (old_queue, mut old_rx) = queue::Queue::new(0, 0);
    let mut old = new_session();
    assert!(matches!(old.dispatch(&s, &old_queue, hello(1)).unwrap(), SocketStep::Continue));
    assert!(matches!(take_frame(&old_queue, &mut old_rx), Frame::Welcome { .. }));
    let account = old.me.as_ref().unwrap().account_id.clone();
    let scope = format!("account:{account}");

    // A separate device queue subscribed to this account's scope catches any live fan-out.
    let (observer, mut observer_rx) = queue::Queue::new(0, 0);
    register(
        &s,
        &s.db.write(Class::Other),
        &observer,
        &account,
        &id(99),
        vec![scope.clone()],
        None,
        Vec::new(),
        &std::sync::atomic::AtomicBool::new(false),
    );
    let now = now_ms();
    let member = new_id(now as u64, [99; 10]);
    let op = Op {
        id: new_id(now as u64, [100; 10]),
        kind: "member.create".into(),
        v: 1,
        scope,
        entity_id: Some(member.clone()),
        hlc: chorus_core::hlc::Hlc::new(now as u64, 0, 1),
        device_at: now,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"name": "Kai"}),
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    };
    let push_frame = |batch: &str| Frame::Push { batch: batch.into(), ops: vec![op.clone()], restore: false };
    const BATCH: &str = "waiting-for-writer-fence-test";
    let gate = test_hooks::Gate::new();
    *test_hooks::HOLD_PUSH.lock().unwrap() = Some((BATCH.into(), gate.clone()));
    let waiting = {
        let s = s.clone();
        let queue = old_queue.clone();
        let frame = push_frame(BATCH);
        tokio::task::spawn_blocking(move || old.dispatch(&s, &queue, frame))
    };
    let entered = tokio::time::timeout(SETUP_WAIT, gate.entered.notified()).await;

    let (new_queue, mut new_rx) = queue::Queue::new(0, 0);
    let mut new = new_session();
    let admitted = entered.as_ref().ok().map(|_| new.dispatch(&s, &new_queue, hello(2)));
    gate.release();
    *test_hooks::HOLD_PUSH.lock().unwrap() = None;

    entered.expect("the old push reached the writer gate");
    assert!(matches!(admitted.unwrap().unwrap(), SocketStep::Continue));
    assert!(matches!(take_frame(&new_queue, &mut new_rx), Frame::Welcome { .. }));
    assert!(matches!(waiting.await.unwrap().unwrap(), SocketStep::Close));
    assert!(matches!(take_frame(&old_queue, &mut old_rx), Frame::Error { code, .. } if code == STALE_TAB));
    assert!(old_rx.try_recv().is_err(), "no ack for the stale batch");
    assert!(observer_rx.try_recv().is_err(), "no fan-out for the stale batch");
    {
        let conn = s.db.read(Class::Other);
        let counts: (i64, i64) = conn
            .query_row(
                "SELECT (SELECT count(*) FROM op WHERE id = ?1), (SELECT count(*) FROM member WHERE id = ?2)",
                rusqlite::params![op.id, member],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(counts, (0, 0), "no stored or projected row for the stale batch");
    }

    assert!(matches!(new.dispatch(&s, &new_queue, push_frame("current")).unwrap(), SocketStep::Continue));
    assert!(matches!(
        take_frame(&new_queue, &mut new_rx),
        Frame::Ack { results, .. } if results.len() == 1 && results[0].id == op.id && results[0].seq.is_some()
    ));
    assert!(matches!(
        take_frame(&observer, &mut observer_rx),
        Frame::Ops { ops, .. } if ops.iter().any(|o| o.id == op.id)
    ));
    s.shutdown();
}

/// The bound on a setup wait. The property each test asserts is never this wait: the hello is
/// how the test gets to its subject.
const SETUP_WAIT: std::time::Duration = std::time::Duration::from_secs(300);

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Wait until the server has registered `device` as a peer, discarding the hello's frames. The
/// whole lib test binary runs in parallel, and a hello runs on a `spawn_blocking` thread: when
/// the machine (or another lane's build) starves it the frames can be late by minutes, so the
/// bound is generous and a timeout panics with what the server was doing - a real hang cannot
/// hide behind the allowance.
async fn wait_registered(s: &AppState, ws: &mut Ws, device: &str) {
    use futures_util::StreamExt;
    let deadline = tokio::time::Instant::now() + SETUP_WAIT;
    let mut check_peer = tokio::time::interval(std::time::Duration::from_millis(10));
    loop {
        if s.peers.lock().unwrap_or_else(|e| e.into_inner()).by_device.contains_key(device) {
            return;
        }
        // Registration can follow the last catch-up frame. Keep checking this device's
        // registration while the socket is idle as well as while draining its frames.
        let frame = tokio::select! {
            _ = check_peer.tick() => continue,
            frame = tokio::time::timeout_at(deadline, ws.next()) => frame,
        };
        match frame {
            Ok(Some(Ok(_))) => {}
            other => {
                let signed: Vec<usize> = s.sockets().by_account.values().map(Vec::len).collect();
                let queues: Vec<(usize, usize, bool)> = s
                    .queues
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .map(|q| (q.queued_bytes(), q.paged_outstanding(), q.closed()))
                    .collect();
                panic!(
                    "the hello for {device} did not register ({other:?}): peers={}, signed={signed:?}, \
                     queues={queues:?}, spool permits={}",
                    s.peers.lock().unwrap_or_else(|e| e.into_inner()).len(),
                    s.spools.permits_in_use(),
                );
            }
        }
    }
}

/// A hello whose work is still queued for its lane when the client goes away is not run, and the
/// dead socket is never registered as a peer: reconnect churn must not spend the one catch-up
/// lane on sockets nobody is reading.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hello_queued_for_a_socket_that_closed_never_runs() {
    use futures_util::SinkExt;
    let (s, base, token, device) = socket_server().await;
    // hold the catch-up lane, so the hello waits for it
    let held = s.work_slots[WorkLane::Catchup as usize].clone().acquire_owned().await.unwrap();
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(s.peers.lock().unwrap().len(), 0, "nothing is registered while the hello waits");
    drop(ws); // the client goes away while its hello waits for the lane
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    drop(held);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(s.peers.lock().unwrap().len(), 0, "a socket that closed is never registered as a peer");
    // the hello never ran: it is the only thing that writes the device's clock offset
    let offset: i64 =
        s.db.read(Class::Other)
            .query_row("SELECT clock_offset_ms FROM device WHERE id=?1", [&device], |r| r.get(0))
            .unwrap();
    assert_eq!(offset, 0, "no catch-up or registration was done for it");
    s.shutdown();
}

/// A1/4d: the registration and the liveness decision are made together. `register` checks the
/// socket's flag under the peers lock while still holding the writer, so a hello whose blocking
/// work outlived its socket cannot insert a peer teardown has already passed.
#[test]
fn a_registration_for_a_socket_that_is_gone_leaves_no_peer() {
    let fixture = Fixture::new(&[1], &[(1, 2)]);
    let s = &fixture.s;
    let conn = s.db.write(Class::Ingest);
    let scopes = crate::access::scope::scopes_of(&conn, &id(1)).unwrap();
    let (queue, _rx) = queue::Queue::new(0, 0);
    let gone = std::sync::atomic::AtomicBool::new(true);
    register(s, &conn, &queue, &id(1), &id(3), scopes.clone(), None, Vec::new(), &gone);
    assert!(s.peers.lock().unwrap().get(&id(3)).is_none(), "a socket that is gone is never a peer");
    let live = std::sync::atomic::AtomicBool::new(false);
    register(s, &conn, &queue, &id(1), &id(3), scopes, None, Vec::new(), &live);
    assert!(s.peers.lock().unwrap().get(&id(3)).is_some(), "a live socket is registered");
    drop(conn);
}

/// A6/4b: frames pipelined while the socket's work waits for a lane are bounded, so one socket
/// cannot accumulate memory before its Hello or during a catch-up. A client that keeps sending
/// is closed (`rate_limited`) and is never registered as a peer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pipelined_frames_are_bounded_while_the_work_waits() {
    use futures_util::{SinkExt, StreamExt};
    let (s, base, token, device) = socket_server().await;
    // Hold the catch-up lane so the hello's dispatch stays queued while the frames arrive.
    let held = s.work_slots[WorkLane::Catchup as usize].clone().acquire_owned().await.unwrap();
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    let padding = "y".repeat(64 * 1024);
    for _ in 0..24 {
        let frame = format!(r#"{{"t":"pull","scope":"space:x","after":0,"padding":"{padding}"}}"#);
        if ws.send(tokio_tungstenite::tungstenite::Message::Text(frame.into())).await.is_err() {
            break;
        }
    }
    let mut closed = false;
    for _ in 0..20 {
        match tokio::time::timeout(std::time::Duration::from_millis(500), ws.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                if text.contains("rate_limited") {
                    closed = true;
                    break;
                }
            }
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => {
                closed = true;
                break;
            }
            _ => {}
        }
    }
    assert!(closed, "the flooding socket was closed while its work waited for the lane");
    drop(held);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(s.peers.lock().unwrap().len(), 0, "nothing of it was registered");
    s.shutdown();
}

/// Ha2/Hb4: a socket waiting in `Drain` must notice that its client went away or that its
/// writer ended, and the writer must release what is still queued when it goes; otherwise the
/// wait outlives the socket and keeps its `Signed` slot for ever. Here a pull's paged segment
/// is blocked in the writer and a second item is queued behind it, so the writer's failure
/// releases only the prefix: a wait that watched `progress` alone would keep waiting forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_disappears_during_drain_is_torn_down() {
    use futures_util::SinkExt;
    let dir = crate::app::TestDir::new("drain-close");
    let (s, base, token, device) = socket_server_with(|cfg| {
        cfg.server.data_dir = dir.path().to_path_buf();
        // room 0: any queued byte (a paged prefix is charged 64) makes `advance` drain, and
        // one page per segment keeps the queue busy while the client reads nothing.
        cfg.server.sync_queue_bytes = 0;
        cfg.server.sync_catchup_pages = 1;
    })
    .await;
    let account: String = {
        let conn = s.db.read(Class::Other);
        conn.query_row("SELECT account_id FROM device WHERE id=?1", [&device], |r| r.get(0)).unwrap()
    };
    // A small history, so the hello's own catch-up completes and the socket is registered.
    {
        let conn = s.db.write(Class::Ingest);
        let now = now_ms();
        crate::access::scope::grant(&conn, &account, &scope(10)).unwrap();
        ingest::server_op(
            &conn,
            &account,
            "space.create",
            &scope(10),
            Some(&id(10)),
            json!({"name": "Club", "kind": "shared"}),
            now,
        )
        .unwrap();
        ingest::server_op(
            &conn,
            &account,
            "channel.create",
            &scope(10),
            Some(&id(20)),
            json!({"space_id": id(10), "kind": "text", "name": "chat"}),
            now,
        )
        .unwrap();
        ingest::server_op(
            &conn,
            &account,
            "message.send",
            &scope(10),
            Some(&id(30)),
            json!({"channel_id": id(20), "text": "hello", "entities": []}),
            now,
        )
        .unwrap();
    }
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    // Read the hello's frames until it is registered as a peer.
    wait_registered(&s, &mut ws, &device).await;
    // A history worth many segments, inserted raw: the pull only has to read and page it.
    {
        let conn = s.db.write(Class::Ingest);
        conn.execute_batch("SAVEPOINT pull_drain").unwrap();
        for n in 0..8000u64 {
            let mut op = Op {
                id: new_id(n + 900_000, [246; 10]),
                kind: "message.send".into(),
                v: 1,
                scope: scope(10),
                entity_id: Some(new_id(n + 800_000, [247; 10])),
                hlc: Hlc::new(n + 10, 0, 1),
                device_at: (n + 10) as i64,
                tz_offset_min: 0,
                mono: None,
                boot_id: None,
                time_source: TimeSource::Auto,
                seen_seq: 0,
                member_id: None,
                payload: json!({"channel_id": id(20), "text": "x".repeat(1024), "entities": []}),
                seq: None,
                account_id: Some(account.clone()),
                device_id: Some(device.clone()),
                occurred_at: Some((n + 10) as i64),
                received_at: Some((n + 10) as i64),
                unit: Vec::new(),
            };
            op.seq = Some(oplog::insert(&conn, &op, false, false).unwrap());
        }
        conn.execute_batch("RELEASE pull_drain").unwrap();
    }
    // The pull: from here the client reads nothing, so the writer blocks on its first paged
    // segment and the socket waits in `Drain`.
    let pull = Frame::Pull { scope: scope(10), after: 0 };
    ws.send(tokio_tungstenite::tungstenite::Message::Text(serde_json::to_string(&pull).unwrap().into())).await.unwrap();
    let start = std::time::Instant::now();
    loop {
        let stuck = s.queues.lock().unwrap().values().any(|q| q.paged_outstanding() > 0);
        if stuck {
            // Still in hand once the socket buffers had time to absorb what was already
            // written: the writer is blocked on a segment, so anything queued now stays queued.
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            if s.queues.lock().unwrap().values().any(|q| q.paged_outstanding() > 0) {
                break;
            }
        }
        assert!(
            start.elapsed() < std::time::Duration::from_secs(60),
            "the writer never got stuck on the pull's segment"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // One small item behind the blocked prefix. The writer's failure releases only the prefix,
    // so a wait that watches `progress` alone keeps waiting on this one.
    let queue =
        s.queues.lock().unwrap().values().find(|q| q.paged_outstanding() > 0).cloned().expect("the pull's queue");
    assert!(queue.ops(Frame::Pong { server_time: 0 }, 1, 4096), "a frame behind the prefix");
    let signed = || -> usize { s.sockets().by_account.values().map(Vec::len).sum() };
    assert!(signed() > 0, "the socket is signed in while it catches up");
    drop(ws); // the client goes away without a close frame
    let start = std::time::Instant::now();
    loop {
        if signed() == 0 {
            break;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(10), "a socket waiting in Drain was never torn down");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(s.peers.lock().unwrap().len(), 0, "nothing is left registered");
    s.shutdown();
}

/// Hb2: typing work is a droppable round trip, not a wait the socket cannot leave. With every
/// Read permit held, a typing frame waits in the socket's select; the client then goes and the
/// work is cancelled before it ever reaches the database. On the parent the loop awaited the
/// lane outside its select, so the frame was still run for a socket that had gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typing_work_stops_when_the_client_closes_while_it_waits() {
    use futures_util::SinkExt;
    let (s, base, token, device) = socket_server().await;
    test_hooks::TYPING_RAN.store(0, Relaxed);
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    wait_registered(&s, &mut ws, &device).await;
    // Hold every Read permit: the typing work must be waiting for one.
    let mut held = Vec::new();
    while let Ok(permit) = s.work_slots[WorkLane::Read as usize].clone().try_acquire_owned() {
        held.push(permit);
    }
    assert!(!held.is_empty(), "the Read lane has permits to hold");
    ws.send(tokio_tungstenite::tungstenite::Message::Text(json!({"t": "typing"}).to_string().into())).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    drop(ws);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    drop(held); // the lane frees up: the typing work must already have been cancelled
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(test_hooks::TYPING_RAN.load(Relaxed), 0, "typing work ran for a socket whose client had gone");
    s.shutdown();
}

/// Hb3: a socket that closes while its hello runs on the blocking thread must take no `Signed`
/// slot - taking one past the account's limit evicts a healthy socket. The hello is held after
/// authentication, the client goes, the hello is released: the healthy socket (the account's
/// only slot) must stay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_socket_that_closes_during_its_hello_cannot_evict_a_healthy_one() {
    use futures_util::{SinkExt, StreamExt};
    let (s, base, token, device) = socket_server_with(|cfg| {
        cfg.security.sync_sockets_per_account = Some(1);
    })
    .await;
    let (mut healthy, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    healthy.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    wait_registered(&s, &mut healthy, &device).await;
    let gate = test_hooks::Gate::new();
    *test_hooks::HOLD_HELLO.lock().unwrap_or_else(|e| e.into_inner()) = Some((token.clone(), gate.clone()));
    let (mut dying, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    dying.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await; // it is held in hello_start
    drop(dying);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await; // the runner sees it
    gate.release();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let signed: usize = s.sockets().by_account.values().map(Vec::len).sum();
    *test_hooks::HOLD_HELLO.lock().unwrap_or_else(|e| e.into_inner()) = None;
    assert_eq!(signed, 1, "the closed socket took no slot; the healthy one kept its only one");
    // and the healthy socket is still served
    healthy
        .send(tokio_tungstenite::tungstenite::Message::Text(
            serde_json::to_string(&Frame::Ping {
                clock: chorus_core::sync::ClockReading { wall: now_ms(), mono: None, boot_id: None },
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let mut pong = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !pong {
        match tokio::time::timeout_at(deadline, healthy.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                pong = serde_json::from_str::<Frame>(&text).is_ok_and(|f| matches!(f, Frame::Pong { .. }));
            }
            Ok(Some(Ok(_))) => {}
            _ => break,
        }
    }
    assert!(pong, "the healthy socket still answers");
    s.shutdown();
}

/// The account of `device`, sealed as its first root leaves it (`accounts::mark_sealed`), with an
/// op holding an envelope right behind the root, in one commit. No projection runs, so the
/// visibility witness does not move: the gate check alone has to stop the page.
fn seal_with_an_envelope(s: &AppState, device: &str) -> (String, String) {
    let conn = s.db.write(Class::Other);
    let account: String =
        conn.query_row("SELECT account_id FROM device WHERE id = ?1", [device], |r| r.get(0)).unwrap();
    let now = now_ms();
    let sealed = Op {
        id: new_id(now as u64, rand::random()),
        kind: "member.create".into(),
        v: 1,
        scope: format!("account:{account}"),
        entity_id: Some(new_id(now as u64, rand::random())),
        hlc: Hlc::new(now as u64, 0, 1),
        device_at: now,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: chorus_core::time::TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"name": {"$s": 1, "k": "AAAAAAAAAAAAAAAAAAAAAA", "n": "AAAAAAAAAAAAAAAA", "c": "AAAA"}}),
        seq: None,
        account_id: Some(account.clone()),
        device_id: Some("another".into()),
        occurred_at: Some(now),
        received_at: Some(now),
        unit: Vec::new(),
    };
    let key_root = Op { kind: "key.root".into(), payload: json!({"epoch": 1}), ..sealed.clone() };
    conn.execute_batch("BEGIN").unwrap();
    crate::accounts::mark_sealed(&conn, &account, &key_root).unwrap();
    oplog::insert(&conn, &sealed, false, true).unwrap();
    conn.execute_batch("COMMIT").unwrap();
    (account, sealed.id)
}

/// Every frame until the socket closes (or 5 s pass).
async fn frames_until_closed(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
) -> (Vec<Frame>, bool) {
    use futures_util::StreamExt;
    let mut out = Vec::new();
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), ws.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(t)))) => {
                out.push(serde_json::from_str(&t).unwrap())
            }
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_)) | Err(_))) | Ok(None) => {
                return (out, true);
            }
            Ok(Some(Ok(_))) => {}
            Err(_) => return (out, false),
        }
    }
}

fn assert_stopped_at_the_gate(frames: &[Frame], closed: bool, sealed: &str, what: &str) {
    assert!(closed, "{what}: the socket is closed");
    assert!(
        !frames.iter().any(|f| matches!(f, Frame::Ops { ops, .. } if ops.iter().any(|o| o.id == sealed))),
        "{what}: no envelope went out"
    );
    assert!(
        matches!(frames.last(), Some(Frame::Error { code, .. }) if code == "upgrade_required"),
        "{what}: told why: {:?}",
        frames.last()
    );
}

/// E2a r2 (Astra 3, Hydrogen 4): a root applied after a hello's welcome and before its socket is
/// listed finds nothing to close. The socket checks again once it is listed, so it goes too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_root_during_hello_admission_closes_the_socket_below_the_gate() {
    use futures_util::SinkExt;
    let (s, base, token, device) = socket_server().await;
    let gate = test_hooks::Gate::new();
    *test_hooks::HOLD_SIGNED.lock().unwrap_or_else(|e| e.into_inner()) = Some((token.clone(), gate.clone()));
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    gate.entered.notified().await;
    let (account, sealed) = seal_with_an_envelope(&s, &device);
    close_below_gate(&s, &account, &["seal1".to_string()]); // what the root's batch does: nobody is listed
    *test_hooks::HOLD_SIGNED.lock().unwrap_or_else(|e| e.into_inner()) = None;
    gate.release();
    let (frames, closed) = frames_until_closed(&mut ws).await;
    assert!(matches!(&frames[0], Frame::Welcome { read_only: None, .. }), "welcomed before the root");
    assert_stopped_at_the_gate(&frames, closed, &sealed, "admission");

    // the next hello is told, and a later root does not disconnect a socket already told
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    close_below_gate(&s, &account, &["seal1".to_string()]);
    let (frames, closed) = frames_until_closed(&mut ws).await;
    assert!(matches!(&frames[0], Frame::Welcome { read_only: Some(r), .. } if r == "upgrade_required"));
    assert!(!closed, "a rotation is no news to it");
    s.shutdown();
}

/// The same root while a staged catch-up segment waits for the writer, before the root's batch has
/// closed anything: the publish asks the gate again under the writer, so neither the staged
/// page nor the tail the handoff would read goes out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_root_during_a_staged_catch_up_publishes_nothing_below_the_gate() {
    use futures_util::SinkExt;
    let (s, base, token, device) = socket_server().await;
    let gate = test_hooks::Gate::new();
    *test_hooks::HOLD_PUBLISH.lock().unwrap_or_else(|e| e.into_inner()) = Some((device.clone(), gate.clone()));
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    gate.entered.notified().await;
    let (_, sealed) = seal_with_an_envelope(&s, &device);
    *test_hooks::HOLD_PUBLISH.lock().unwrap_or_else(|e| e.into_inner()) = None;
    gate.release();
    let (frames, closed) = frames_until_closed(&mut ws).await;
    assert_stopped_at_the_gate(&frames, closed, &sealed, "staged catch-up");
    assert!(!frames.iter().any(|f| matches!(f, Frame::Caught { .. })), "nor a capable digest");
    s.shutdown();
}

/// A close that lands between the handoff's last check and `register` must leave no peer: the
/// registration checks the socket's flag under the peers lock while still holding the writer.
/// Driven through the real `advance` - a test-only hold sits just before the registration, the
/// client goes, the hold is released - rather than through `register` with the flag preset.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_before_the_registration_leaves_no_peer() {
    use futures_util::SinkExt;
    let (s, base, token, device) = socket_server().await;
    let gate = test_hooks::Gate::new();
    *test_hooks::HOLD_REGISTER.lock().unwrap_or_else(|e| e.into_inner()) = Some((device.clone(), gate.clone()));
    test_hooks::REGISTER_HELD.store(false, Relaxed);
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    // The hello's catch-up is empty, so it reaches the handoff and is held before `register`.
    let start = std::time::Instant::now();
    while !test_hooks::REGISTER_HELD.load(Relaxed) {
        assert!(start.elapsed() < std::time::Duration::from_secs(10), "the hello never reached the registration hold");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        !s.peers.lock().unwrap().by_device.contains_key(&device),
        "nothing is registered before the hold is released"
    );
    drop(ws);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await; // the runner sets gone
    gate.release();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    *test_hooks::HOLD_REGISTER.lock().unwrap_or_else(|e| e.into_inner()) = None;
    assert!(
        !s.peers.lock().unwrap().by_device.contains_key(&device),
        "a socket that closed before its registration left a peer"
    );
    s.shutdown();
}

/// A clean close while a frame's work waits for a lane stops the socket: the pending loop sees
/// the Close, marks the socket gone, cancels the queued work and tears down; the hello never
/// runs (its device clock is untouched). (Hb5: nothing tested the Close arm of the pending
/// loop.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_frame_while_the_work_waits_stops_the_socket() {
    use futures_util::{SinkExt, StreamExt};
    let (s, base, token, device) = socket_server().await;
    let held = s.work_slots[WorkLane::Catchup as usize].clone().acquire_owned().await.unwrap();
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    ws.send(tokio_tungstenite::tungstenite::Message::Close(None)).await.unwrap();
    let closed =
        tokio::time::timeout(std::time::Duration::from_secs(5), async { while let Some(Ok(_)) = ws.next().await {} })
            .await;
    assert!(closed.is_ok(), "the socket is closed after the client's Close frame");
    drop(held);
    assert!(!s.peers.lock().unwrap().by_device.contains_key(&device), "the held hello never registered");
    let offset: i64 = {
        let conn = s.db.read(Class::Other);
        conn.query_row("SELECT clock_offset_ms FROM device WHERE id=?1", [&device], |r| r.get(0)).unwrap()
    };
    assert_eq!(offset, 0, "the held hello never ran");
    s.shutdown();
}

/// A queue overflow while a frame's work waits closes the socket with `slow_consumer`: the
/// pending loop watches the queue, not only the client. (Hb5: the overflow arm had no test.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queue_overflow_while_the_work_waits_closes_the_socket() {
    use futures_util::{SinkExt, StreamExt};
    let (s, base, token, device) = socket_server().await;
    let held = s.work_slots[WorkLane::Catchup as usize].clone().acquire_owned().await.unwrap();
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    // Fill the socket's queue past its byte bound from its own sender, as a fan-out would.
    let queue = s.queues.lock().unwrap().values().next().cloned().expect("the socket's queue");
    assert!(queue.ops(Frame::Pong { server_time: 0 }, 1, 200_000), "one frame into an empty queue");
    assert!(!queue.ops(Frame::Pong { server_time: 0 }, 1, 200_000), "the next one crosses the bound");
    let mut code = None;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while code.is_none() {
        match tokio::time::timeout_at(deadline, ws.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                if let Ok(Frame::Error { code: c, .. }) = serde_json::from_str::<Frame>(&text) {
                    code = Some(c);
                }
            }
            Ok(Some(Ok(_))) => {}
            _ => break,
        }
    }
    drop(held);
    assert_eq!(code.as_deref(), Some("slow_consumer"), "the overflow is what closed the socket");
    s.shutdown();
}

/// A newer socket of the account evicts the oldest even while its work waits for a lane: the
/// pending loop listens for the close notify. (Hb5: that arm had no test.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_newer_socket_evicts_one_whose_work_waits() {
    use futures_util::{SinkExt, StreamExt};
    let (s, base, token, device) = socket_server_with(|cfg| {
        cfg.security.sync_sockets_per_account = Some(1);
    })
    .await;
    let (mut a, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    a.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    wait_registered(&s, &mut a, &device).await;
    // A's typing work waits for every Read permit.
    let mut held = Vec::new();
    while let Ok(permit) = s.work_slots[WorkLane::Read as usize].clone().try_acquire_owned() {
        held.push(permit);
    }
    a.send(tokio_tungstenite::tungstenite::Message::Text(json!({"t": "typing"}).to_string().into())).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    // B signs in: the account's limit evicts A (the oldest), which is waiting.
    let (mut b, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    b.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    let mut code = None;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while code.is_none() {
        match tokio::time::timeout_at(deadline, a.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                if let Ok(Frame::Error { code: c, .. }) = serde_json::from_str::<Frame>(&text) {
                    code = Some(c);
                }
            }
            Ok(Some(Ok(_))) => {}
            _ => break,
        }
    }
    drop(held);
    assert_eq!(code.as_deref(), Some("too_many_connections"), "the oldest socket is told why it goes");
    s.shutdown();
}

/// D-519. Another connection holding the write lock (a backup publishing its snapshot, `purge
/// --online`, an operator command) used to reach a syncing device as `internal`: the push ran
/// in a DEFERRED transaction, read first, and its upgrade to a write got `SQLITE_BUSY` at once,
/// with no wait (`load_small` on Linux, the nightly backup's publish reservation). Now:
/// 1. a lock held for less than `busy_timeout` is waited for, and the push is simply accepted;
/// 2. a lock held longer is the retryable `busy` (never `internal`), for a push and for a hello;
/// 3. once it is released, the device's reconnect and its resent push succeed.
///
/// Another account's long push is neither: the server has one writer connection, and who waits for it
/// waits on a mutex without a limit. A push behind one that takes longer than `busy_timeout` (a remap that
/// moves thousands of switches, D-548) is answered late, with its ordinary ack (case 0).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_database_locked_by_another_connection_is_waited_for_then_retried_never_internal() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    /// The frames up to the first ack or error, which is returned (`None`: the socket ended).
    async fn answer(ws: &mut Ws) -> Option<Frame> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match tokio::time::timeout_at(deadline, ws.next()).await {
                Ok(Some(Ok(WsMessage::Text(text)))) => {
                    if let Ok(f @ (Frame::Ack { .. } | Frame::Error { .. })) = serde_json::from_str::<Frame>(&text) {
                        return Some(f);
                    }
                }
                Ok(Some(Ok(_))) => {}
                _ => return None,
            }
        }
    }
    /// Hold the write lock on `path` the way another process does, until `release` is sent.
    fn hold_write_lock(path: std::path::PathBuf) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let (held, is_held) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let other = crate::db::open(&path).unwrap();
            other
                .execute_batch(
                    "BEGIN IMMEDIATE; INSERT INTO server_meta(key, value) VALUES ('busy-test', '1')
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                )
                .unwrap();
            held.send(()).unwrap();
            let _ = wait.recv();
            other.execute_batch("COMMIT").unwrap();
        });
        is_held.recv().expect("the other connection holds the write lock");
        (release, thread)
    }

    let dir = crate::app::TestDir::new("busy-sync");
    let mut cfg = Config::default();
    cfg.server.data_dir = dir.path().to_path_buf();
    let path = cfg.db_path();
    let (s, base, token, device) = socket_server_on(crate::db::open(&path).unwrap(), cfg).await;
    let set_timeout = |ms: u64| {
        s.db.write(Class::Other).busy_timeout(std::time::Duration::from_millis(ms)).unwrap();
    };
    let account: String =
        s.db.read(Class::Other)
            .query_row("SELECT account_id FROM device WHERE id = ?1", [&device], |r| r.get(0))
            .unwrap();
    let op = |n: u8| {
        let now = now_ms();
        Op {
            id: new_id(now as u64, [n; 10]),
            kind: "member.create".into(),
            v: 1,
            scope: format!("account:{account}"),
            entity_id: Some(new_id(now as u64, [n.wrapping_add(100); 10])),
            hlc: chorus_core::hlc::Hlc::new(now as u64, 0, 1),
            device_at: now,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload: json!({"name": format!("Kai {n}")}),
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        }
    };
    let push = |batch: &str, op: &Op| {
        let frame = Frame::Push { batch: batch.into(), ops: vec![op.clone()], restore: false };
        WsMessage::Text(serde_json::to_string(&frame).unwrap().into())
    };
    let stored = |op: &Op| -> bool {
        s.db.read(Class::Other)
            .query_row("SELECT count(*) FROM op WHERE id = ?1", [&op.id], |r| r.get::<_, i64>(0))
            .unwrap()
            == 1
    };
    let accepted = |frame: Option<Frame>, batch: &str| match frame {
        Some(Frame::Ack { batch: b, results }) => {
            assert_eq!(b, batch);
            assert!(results.iter().all(|r| r.error.is_none() && r.seq.is_some()), "accepted: {results:?}");
        }
        other => panic!("expected the ack of {batch}, got {other:?}"),
    };
    let connect = || async {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(WsMessage::Text(hello_frame(&device, &token).into())).await.unwrap();
        ws
    };
    let mut ws = connect().await;
    wait_registered(&s, &mut ws, &device).await;

    // 0. The server's own writer is in use for longer than busy_timeout: waited for.
    set_timeout(200);
    let queued = op(0);
    let (held, is_held) = std::sync::mpsc::channel::<()>();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let state = s.clone();
    let holder = std::thread::spawn(move || {
        let writer = state.db.write(Class::Ingest);
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        held.send(()).unwrap();
        let _ = wait.recv();
        writer.execute_batch("COMMIT").unwrap();
    });
    is_held.recv().unwrap();
    ws.send(push("behind-a-long-push", &queued)).await.unwrap();
    let early = tokio::time::timeout(std::time::Duration::from_secs(1), answer(&mut ws)).await;
    assert!(early.is_err(), "it waits, five times busy_timeout long, and is told nothing: {early:?}");
    release.send(()).unwrap();
    holder.join().unwrap();
    accepted(answer(&mut ws).await, "behind-a-long-push");
    assert!(stored(&queued));

    // 1. Held for less than busy_timeout: waited for, not an error.
    set_timeout(30_000);
    let (release, holder) = hold_write_lock(path.clone());
    let first = op(1);
    ws.send(push("held-briefly", &first)).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    release.send(()).unwrap();
    holder.join().unwrap();
    accepted(answer(&mut ws).await, "held-briefly");
    assert!(stored(&first));

    // 2. Held for longer than busy_timeout: the retryable `busy`, then the socket closes.
    set_timeout(200);
    let (release, holder) = hold_write_lock(path.clone());
    let second = op(2);
    ws.send(push("held-long", &second)).await.unwrap();
    match answer(&mut ws).await {
        Some(Frame::Error { code, .. }) => assert_eq!(code, super::super::failure::BUSY, "a retry, not internal"),
        other => panic!("expected the busy error frame, got {other:?}"),
    }
    assert!(answer(&mut ws).await.is_none(), "the socket closes after busy");
    assert!(!stored(&second), "nothing of the refused batch was kept");
    // A hello while it is still held is told the same.
    let mut retry = connect().await;
    match answer(&mut retry).await {
        Some(Frame::Error { code, .. }) => {
            assert_eq!(code, super::super::failure::BUSY, "hello: a retry, not internal")
        }
        other => panic!("expected the busy error frame for the hello, got {other:?}"),
    }
    drop(retry);

    // 3. Released: the reconnect catches up and the resent batch is accepted.
    release.send(()).unwrap();
    holder.join().unwrap();
    set_timeout(5_000);
    let mut ws = connect().await;
    wait_registered(&s, &mut ws, &device).await;
    ws.send(push("held-long", &second)).await.unwrap();
    accepted(answer(&mut ws).await, "held-long");
    assert!(stored(&second));
    s.shutdown();
}

/// A panicking (or failing) database task closes the socket the way a normal end does — frames
/// flushed, a close frame sent — instead of dropping it out from under its writer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_panicking_dispatch_closes_the_socket_cleanly() {
    use futures_util::{SinkExt, StreamExt};
    let (s, base, _token, device) = socket_server().await;
    *test_hooks::PANIC_WHEN.lock().unwrap_or_else(|e| e.into_inner()) = Some("panic-me".into());
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, "panic-me").into())).await.unwrap();
    let mut closed = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match tokio::time::timeout_at(deadline, ws.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_)))) => {
                closed = true;
                break;
            }
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(error))) => panic!("the socket was reset instead of closed: {error}"),
            _ => break,
        }
    }
    assert!(closed, "the client is told with a close frame, not a dropped connection");
    *test_hooks::PANIC_WHEN.lock().unwrap_or_else(|e| e.into_inner()) = None;
    s.shutdown();
}

/// A file-backed server with one space holding 300 KiB of messages, `sync_catchup_pages = 1`
/// (one page per segment, so segments spill) and `sync_catchup_spools` as given. Devices 9 and
/// 10 are enrolled for account 1. Fields drop in order: the state (and its connections) before
/// the directory.
fn spool_server(spools: usize) -> (AppState, crate::app::TestDir) {
    let dir = crate::app::TestDir::new("spool");
    let mut cfg = Config::default();
    cfg.server.data_dir = dir.path().to_path_buf();
    cfg.server.db_readers = 1;
    cfg.server.sync_catchup_pages = 1;
    cfg.server.sync_catchup_spools = spools;
    let mut conn = crate::db::open(&cfg.db_path()).unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [id(1)]).unwrap();
    for device in [9, 10] {
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
             VALUES (?1,?2,?1,?1,'cli','key',0)",
            rusqlite::params![id(device), id(1)],
        )
        .unwrap();
    }
    {
        apply(&conn, 1, 10, "space.create", &id(10), json!({"name": "Club", "kind": "shared"}));
        apply(&conn, 1, 10, "channel.create", &id(20), json!({"space_id": id(10), "kind": "text", "name": "chat"}));
        crate::access::scope::grant(&conn, &id(1), &scope(10)).unwrap();
        // A page is capped at 256 KiB: ~1 KiB messages make the first segment spill and leave
        // a second page for another segment.
        conn.execute_batch("SAVEPOINT big_scope").unwrap();
        for n in 0..300u64 {
            apply(
                &conn,
                1,
                10,
                "message.send",
                &new_id(n + 700_000, [245; 10]),
                json!({"channel_id": id(20), "text": "x".repeat(1024), "entities": []}),
            );
        }
        conn.execute_batch("RELEASE big_scope").unwrap();
    }
    (Shared::new(conn, cfg).unwrap(), dir)
}

/// A hello-style catch-up session for account 1 on `device`, not yet advanced.
fn spool_session(s: &AppState, device: u8) -> SocketSession {
    let scopes = {
        let c = s.db.read(Class::Other);
        crate::access::scope::scopes_of(&c, &id(1)).unwrap()
    };
    let epoch = {
        let c = s.db.read(Class::Other);
        s.epoch(&c)
    };
    SocketSession {
        unsigned: None,
        signed: None,
        me: Some(ingest::Session {
            caps: Vec::new(),
            account_id: id(1),
            device_id: id(device),
            sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
        }),
        window: None,
        tab: TabFence::default(),
        close: Arc::default(),
        gone: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        catchup: Some(super::paged::Catchup::new(&id(1), None, None, BTreeMap::new(), scopes, &epoch)),
        spool: None,
        ahead: None,
        hello_started: None,
        sent_before: 0,
    }
}

/// S1/Ha1: a spilled segment keeps 0 resident bytes (its disk part is not charged to the
/// queue), so the byte bound alone let a socket that reads nothing stage segment after segment
/// (one unlinked 2 MiB spool file and descriptor each). The next segment may only be staged
/// once the previous paged item has been written or dropped.
#[test]
fn a_socket_that_reads_nothing_holds_one_spooled_segment() {
    let fixture = spool_server(16);
    let s = &fixture.0;
    let (queue, mut rx) = queue::Queue::new(128 * 1024, 512);
    let mut socket = spool_session(s, 9);
    let mut steps = 0;
    loop {
        steps += 1;
        assert!(steps < 50, "the catch-up finishes in a few segments");
        match socket.advance(s, &queue).unwrap() {
            SocketStep::Again => {}
            SocketStep::Drain | SocketStep::Continue => break,
            SocketStep::WaitSpool => panic!("the default spool bound is not reached by one catch-up"),
            SocketStep::Close => panic!("the catch-up closed instead of draining"),
        }
    }
    assert!(!rx.is_empty(), "the first segment is queued");
    assert!(rx.len() <= 1, "a socket that reads nothing holds one paged segment, but {} are queued", rx.len());
    assert_eq!(queue.paged_outstanding(), 1, "exactly one paged item is outstanding");
    // And that one item really is a spilled (file-backed) prefix: its resident half is empty,
    // which is why the queue's byte bound could not see it. (The spool gauges are process-wide,
    // so a parallel test's spools would make an absolute count here a race; the per-socket
    // count above is the bound.)
    let counters = queue.counters();
    let (item, written) = rx.try_recv().expect("the segment is queued").take(&counters);
    let Outgoing::Paged(prefix) = item else { panic!("a catch-up segment is a paged prefix") };
    assert_eq!(prefix.resident_bytes(), 0, "the segment spilled: its bytes are on disk, not in the queue");
    assert!(prefix.ops > 0, "the segment carries ops");
    written();
    assert_eq!(queue.paged_outstanding(), 0, "writing the item releases its slot");
    drop(prefix);
    socket.catchup = None;
    s.shutdown();
}

/// S2/H-2: a spooled segment holds one server-wide permit. A second device that cannot get one
/// is told to wait (`SocketStep::WaitSpool`, handled outside the catch-up lane and the workers)
/// and stages only once a prefix has been delivered or dropped.
#[test]
fn spooled_segments_share_a_server_wide_permit() {
    let fixture = spool_server(1);
    let s = &fixture.0;
    assert_eq!(s.spools.slots().available_permits(), 1);
    let (qa, mut rxa) = queue::Queue::new(128 * 1024, 512);
    let mut a = spool_session(s, 9);
    let mut steps = 0;
    loop {
        steps += 1;
        assert!(steps < 10, "A drains in a few segments");
        match a.advance(s, &qa).unwrap() {
            SocketStep::Again => {}
            SocketStep::Drain => break,
            _ => panic!("A must stage a spilled segment and then drain"),
        }
    }
    assert_eq!(s.spools.slots().available_permits(), 0, "A's spooled prefix holds the one permit");
    assert_eq!(s.spools.permits_in_use(), 1);
    let (qb, _rxb) = queue::Queue::new(128 * 1024, 512);
    let mut b = spool_session(s, 10);
    match b.advance(s, &qb).unwrap() {
        SocketStep::WaitSpool => {}
        _ => panic!("B must wait for the permit, not stage"),
    }
    assert!(b.catchup.is_some(), "B's catch-up is kept for after the wait");
    assert_eq!(s.spools.permits_in_use(), 1, "B holds nothing while it waits");
    // A's writer takes the prefix and drops it after delivery: the permit comes back.
    let counters = qa.counters();
    let (item, written) = rxa.try_recv().expect("A's segment is queued").take(&counters);
    written();
    drop(item);
    assert_eq!(s.spools.slots().available_permits(), 1, "the permit is back");
    assert_eq!(s.spools.permits_in_use(), 0);
    match b.advance(s, &qb).unwrap() {
        SocketStep::Drain | SocketStep::Again | SocketStep::Continue => {}
        _ => panic!("B must stage once the permit is free"),
    }
    assert_eq!(s.spools.permits_in_use(), 1, "B now holds the permit");
    s.shutdown();
}

/// A5: a device closed for not keeping up waits longer each time, the delay stops at the cap,
/// 0 turns the cooldown off, and the map is bounded in memory.
#[test]
fn a_slow_device_waits_longer_each_time_and_the_map_is_bounded() {
    let c = Cooldowns::new(100);
    assert_eq!(c.strike("d"), 100);
    assert_eq!(c.strike("d"), 200);
    assert_eq!(c.strike("d"), 400);
    assert_eq!(c.strike("d"), 800);
    assert_eq!(c.strike("d"), 1_600);
    assert_eq!(c.strike("d"), 3_200);
    let left = c.left("d");
    assert!((1..=3_200).contains(&left), "a wait is in force: {left}");
    assert_eq!(c.left("other"), 0, "only the device that was slow waits");
    for i in 0..2_000u32 {
        c.strike(&format!("d{i}"));
    }
    assert!(c.len() <= COOLDOWN_ENTRIES, "the map is bounded: {}", c.len());
    let off = Cooldowns::new(0);
    assert_eq!(off.strike("d"), 0);
    assert_eq!(off.left("d"), 0, "0 turns the cooldown off");
    let capped = Cooldowns::new(5_000);
    let mut last = 0;
    for _ in 0..10 {
        last = capped.strike("d");
    }
    assert_eq!(last, COOLDOWN_MAX_MS, "the delay stops at the cap");
    // And it expires: a device that stops being slow is admitted again.
    let short = Cooldowns::new(20);
    assert_eq!(short.strike("d"), 20);
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(short.left("d"), 0, "an expired wait admits the device");
}

/// A5: a device closed for not keeping up is held off before its next catch-up, so a persistent
/// close/reconnect/catch-up loop costs neither the one Catch-up lane nor a spool permit. The
/// reconnect is refused with the existing `slow_consumer` error, whose message names the wait.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_device_waits_before_its_next_catch_up() {
    use futures_util::{SinkExt, StreamExt};
    let (s, base, token, device) = socket_server_with(|cfg| {
        cfg.server.sync_cooldown_ms = 60_000;
    })
    .await;
    let account: String = {
        let conn = s.db.read(Class::Other);
        conn.query_row("SELECT account_id FROM device WHERE id=?1", [&device], |r| r.get(0)).unwrap()
    };
    let space = {
        let conn = s.db.read(Class::Other);
        crate::access::scope::scopes_of(&conn, &account)
            .unwrap()
            .into_iter()
            .find(|sc| sc.starts_with("space:"))
            .expect("the system invite's internal space")
    };
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    wait_registered(&s, &mut ws, &device).await;
    // A pull whose work waits for the Catch-up lane: the socket sits in its select, where the
    // queue's overflow is watched.
    let held = s.work_slots[WorkLane::Catchup as usize].clone().acquire_owned().await.unwrap();
    let pull = Frame::Pull { scope: space, after: 0 };
    ws.send(tokio_tungstenite::tungstenite::Message::Text(serde_json::to_string(&pull).unwrap().into())).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let queue = s.queues.lock().unwrap().values().next().cloned().expect("the socket's queue");
    // Fill the queue past its bound from its own sender, as a fan-out would. One frame is
    // always admitted into an empty queue, so keep pushing until one is refused.
    let mut refused_push = false;
    for _ in 0..8 {
        if !queue.ops(Frame::Pong { server_time: 0 }, 1, 200_000) {
            refused_push = true;
            break;
        }
    }
    assert!(refused_push, "the queue's bound refuses a frame");
    let mut answer = None;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while answer.is_none() {
        match tokio::time::timeout_at(deadline, ws.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                if let Frame::Error { code, message } = serde_json::from_str::<Frame>(&text).unwrap() {
                    answer = Some((code, message));
                }
            }
            Ok(Some(Ok(_))) => {}
            _ => break,
        }
    }
    drop(held);
    let (code, message) = answer.expect("the overflow closes the socket with slow_consumer");
    assert_eq!(code, "slow_consumer");
    assert!(message.contains("reconnect"), "the close message is unchanged: {message}");
    // The reconnect inside the cooldown is refused before the lane, with the wait in the message.
    let (mut again, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
    again.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
    let mut refused = None;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while refused.is_none() {
        match tokio::time::timeout_at(deadline, again.next()).await {
            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                let f: Frame = serde_json::from_str(&text).unwrap();
                if let Frame::Error { code, message } = f {
                    refused = Some((code, message));
                } else if matches!(f, Frame::Welcome { .. }) {
                    panic!("the cooldown let the hello through");
                }
            }
            Ok(Some(Ok(_))) => {}
            _ => break,
        }
    }
    let (code, message) = refused.expect("the reconnect is refused inside the cooldown");
    assert_eq!(code, "slow_consumer");
    assert!(message.contains("retry after"), "the wait is in the message: {message}");
    assert!(
        s.work_slots[WorkLane::Catchup as usize].clone().try_acquire_owned().is_ok(),
        "the refusal took no Catch-up lane permit"
    );
    assert!(s.spools.slots().try_acquire_owned().is_ok(), "and no spool permit");
    s.shutdown();
}

/// I2a2a with D-547: the ops of a unit reach the held ledger one after another inside one
/// savepoint. A replacement and the resolution that selects it are stored whole, and their release
/// reaches the follower once. A refused unit leaves no trace: not in the ledger, not in the
/// projections, not in what waits for a follower.
#[test]
fn a_unit_moves_the_held_ledger_whole_or_not_at_all() {
    use chorus_core::identity::held::{HOLDS_ON, Part, item_id};
    let _g = crate::held::enable_ident3_for_test();
    let fixture = Fixture::new(&[1, 9], &[(1, 2), (9, 4)]);
    let caps = [chorus_core::sync::CAP_IDENT2, chorus_core::sync::CAP_IDENT3, chorus_core::sync::CAP_IDENT4];
    let sess = ingest::Session {
        caps: caps.map(Into::into).to_vec(),
        account_id: id(1),
        device_id: id(2),
        sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
    };
    let base = 1_795_000_000_000i64;
    let make = |n: u64, kind: &str, v: u32, entity: Option<String>, payload: serde_json::Value| Op {
        id: new_id(n, [7; 10]),
        kind: kind.into(),
        v,
        scope: format!("account:{}", id(1)),
        entity_id: entity,
        hlc: Hlc::new(base as u64 + n, 0, 1),
        device_at: base + n as i64,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    };
    let unit = |mut ops: Vec<Op>| {
        let ids: Vec<String> = ops.iter().map(|o| o.id.clone()).collect();
        for o in &mut ops {
            o.unit = ids.clone();
        }
        ops
    };
    let m = |n: u8| new_id(3, [n; 10]);
    let front = |n: u8| json!([{"subject_type": "member", "subject_id": m(n), "layer_id": "front"}]);
    let conn = fixture.s.db.write(Class::Ingest);
    conn.execute(
        "INSERT INTO follow(id,follower_account_id,target_account_id,status,ceiling,prefs,created_at)
         VALUES (?1,?2,?3,'active',?4,'{}',0)",
        rusqlite::params![
            id(50),
            id(9),
            id(1),
            json!({"share_current_front": true, "switch_notifications": true, "levels": ["front"]}).to_string()
        ],
    )
    .unwrap();
    let take = |o: Op| {
        let now = o.device_at;
        let (ack, new) = ingest::accept(&conn, &sess, o, now, false).unwrap();
        assert_eq!(ack.error, None);
        new.unwrap().op
    };
    for n in 1..=3 {
        take(make(u64::from(n), "member.create", 1, Some(m(n)), json!({"name": format!("m{n}")})));
    }
    take(make(10, "pref.set", 1, None, json!({"device": "", "key": HOLDS_ON, "value": true})));
    let entries = json!([{"id": "e1", "from": [m(1)], "to": [m(2), m(3)], "mode": "recreated", "past": "heirs"}]);
    let split = json!({"effective_at": base, "scope": "partial", "entries": entries});
    take(make(11, "remap.create", 1, Some(id(60)), split));
    let switch = json!({"action": "switch", "effective_at": base + 12, "entries": front(1)});
    let held_switch = take(make(12, "front.change", 1, Some(id(1)), switch));
    let item = item_id(&held_switch.id, &Part::Lineage);

    let state = || -> Vec<String> {
        [
            "SELECT group_concat(through_seq || integrity_hash || quarantined) FROM identity_ledger_checkpoint",
            "SELECT group_concat(item_id || applied || coalesce(resolution, '-') || by) FROM front_held",
            "SELECT group_concat(op_id) FROM identity_ledger_win",
            "SELECT group_concat(projection || append_guard || last_front_seq) FROM front_system_cache",
            "SELECT group_concat(config_seq || config_op_id || presence_seq || presence_op_id) FROM identity_cache",
            "SELECT group_concat(id || payload || due_at) FROM notification",
            "SELECT group_concat(id) FROM op",
        ]
        .iter()
        .map(|sql| conn.query_row(sql, [], |r| r.get::<_, Option<String>>(0)).unwrap().unwrap_or_default())
        .collect()
    };
    let replacement = |n: u64, member: u8| {
        let payload = json!({"action": "switch", "history_only": true, "effective_at": base + 12,
            "entries": front(member), "replaces": [item]});
        make(n, "front.change", 2, Some(id(1)), payload)
    };
    let placing = |n: u64, by: &[&Op]| {
        let by: Vec<&str> = by.iter().map(|o| o.id.as_str()).collect();
        make(n, "front.review_resolve", 2, None, json!({"review_id": item, "resolution": "replaced", "by": by}))
    };
    let current = || -> Vec<String> {
        crate::notifier::front_presence(&conn, &id(1), None, "").unwrap().into_iter().map(|p| p.subject_id).collect()
    };
    let mut held = Vec::new();
    let before = state();
    assert!(current().is_empty(), "precondition: the switch waits");

    // refused at its last op, after the replacement and the resolution were folded
    let rep = replacement(20, 2);
    let mut foreign = make(22, "member.create", 1, Some(m(9)), json!({"name": "x"}));
    foreign.scope = format!("account:{}", id(9));
    let run = unit(vec![rep.clone(), placing(21, &[&rep]), foreign]);
    let (answers, fresh, _) = accept_unit(&conn, &sess, run, base + 100_000, &mut held, &Default::default()).unwrap();
    assert!(answers.iter().all(|r| r.error.is_some()) && fresh.is_empty(), "{answers:?}");
    assert_eq!(state(), before, "a refused unit must leave the ledger and everything read from it alone");
    assert!(current().is_empty());
    crate::held::verify_for_backup(&conn, &conn).unwrap();

    // the resolution first: it waits for its replacement inside the unit
    let rep = replacement(30, 2);
    let run = unit(vec![placing(29, &[&rep]), rep]);
    let (answers, fresh, _) = accept_unit(&conn, &sess, run, base + 200_000, &mut held, &Default::default()).unwrap();
    assert!(answers.iter().all(|r| r.error.is_none()), "{answers:?}");
    assert_eq!(fresh.len(), 2);
    assert_eq!(current(), vec![m(2)], "the placement is published once the unit is in");
    let told: i64 =
        conn.query_row("SELECT count(*) FROM notification WHERE cancelled_at IS NULL", [], |r| r.get(0)).unwrap();
    assert_eq!(told, 1, "one release, told once");
    crate::held::verify_for_backup(&conn, &conn).unwrap();
    drop(conn);
    let mut conn = fixture.s.db.write(Class::Ingest);
    let tables = ["front_held", "identity_ledger_win", "front_system_cache", "named_front_presence", "remap"];
    let dump = |conn: &Connection| -> Vec<String> {
        tables.iter().map(|t| crate::held::table_text_for_test(conn, t).unwrap()).collect()
    };
    let live = dump(&conn);
    crate::project::rebuild(&mut conn).unwrap();
    assert_eq!(dump(&conn), live, "a rebuild of what the unit stored agrees");
}

/// An `access1` peer adds no notice query to an ordinary send. The two times are of this revision, with
/// and without such a peer: they say what the peer costs, not what the notice log costs compared with the
/// server before it (the `Batch` around every push is in both), and only bound both.
#[test]
fn sustained_ordinary_sends_with_access1_peer_skip_notice_queries() {
    use chorus_core::sync::CAP_ACCESS1;
    const N: usize = 200;

    let run = |caps: Vec<String>| -> std::time::Duration {
        let mut fixture = Fixture::new(&[1, 2], &[(1, 11), (2, 22)]);
        {
            let conn = fixture.s.db.write(Class::Ingest);
            let scopes = crate::access::scope::scopes_of(&conn, &id(2)).unwrap();
            register(
                &fixture.s,
                &conn,
                &fixture.devices[1].queue,
                &id(2),
                &id(22),
                scopes,
                None,
                caps.clone(),
                &std::sync::atomic::AtomicBool::new(false),
            );
            assert_eq!(!fixture.s.peers.lock().unwrap().access_devices.is_empty(), !caps.is_empty());
        }
        let sp = id(50);
        let sc = scope(50);
        let ch = id(51);
        fixture.grant(1, &sc);
        fixture.grant(2, &sc);
        fixture
            .batch(
                false,
                None,
                vec![
                    (1, 50, "space.create", sp.clone(), serde_json::json!({"kind": "shared", "name": "Club"})),
                    (1, 50, "space.join", sp.clone(), serde_json::json!({"account_id": id(2), "role": "member"})),
                    (
                        1,
                        50,
                        "channel.create",
                        ch.clone(),
                        serde_json::json!({"space_id": sp, "kind": "text", "name": "gen"}),
                    ),
                ],
            )
            .unwrap();
        while fixture.devices[0].rx.try_recv().is_ok() {}
        while fixture.devices[1].rx.try_recv().is_ok() {}

        let sender = ingest::Session {
            caps: Vec::new(),
            account_id: id(1),
            device_id: id(11),
            sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
        };
        let queries_before = crate::access::notices::live_query_count();
        let started = std::time::Instant::now();
        for i in 0..N {
            let msg_id = new_id(10 + i as u64, [i as u8; 10]);
            let op = Op {
                id: new_id(10_000 + i as u64, [i as u8; 10]),
                kind: "message.send".into(),
                v: 1,
                scope: sc.clone(),
                entity_id: Some(msg_id),
                hlc: Hlc::new(1000 + i as u64, 0, 1),
                device_at: 1000 + i as i64,
                tz_offset_min: 0,
                mono: None,
                boot_id: None,
                time_source: TimeSource::Auto,
                seen_seq: 0,
                member_id: None,
                payload: serde_json::json!({"channel_id": ch, "text": format!("msg {i}"), "authors": [], "entities": []}),
                seq: None,
                account_id: None,
                device_id: None,
                occurred_at: None,
                received_at: None,
                unit: Vec::new(),
            };
            push(
                &fixture.s,
                &fixture.devices[0].queue,
                &sender,
                format!("m-{i}"),
                vec![op],
                false,
                None,
                Default::default(),
            )
            .unwrap();
        }
        let elapsed = started.elapsed();
        let queries_after = crate::access::notices::live_query_count();
        assert_eq!(queries_after, queries_before, "ordinary sends must never query access_notice");
        let got = fixture.frames();
        let acks = got.get(&id(11)).expect("sender acks");
        assert_eq!(acks.len(), N);
        for ack in acks {
            assert_eq!(ack["t"], "ack");
            assert!(ack["results"][0]["error"].is_null(), "ordinary send must be accepted: {ack}");
        }
        let peer_frames = got.get(&id(22)).expect("peer 22 frames");
        let mut ops_frames = 0;
        for frame in peer_frames {
            assert_ne!(frame["t"], "access", "ordinary send must not emit Frame::Access");
            if frame["t"] == "ops" {
                ops_frames += 1;
            }
        }
        assert_eq!(ops_frames, N);
        elapsed
    };

    let without_access1 = run(Vec::new());
    let with_access1 = run(vec![CAP_ACCESS1.into()]);
    eprintln!(
        "D-453 B2 sustained {N} ordinary sends (production push): without_access1={without_access1:?}, with_access1={with_access1:?}"
    );
    assert!(without_access1 < std::time::Duration::from_secs(5), "{N} sends without the peer took {without_access1:?}");
    assert!(
        with_access1 < std::time::Duration::from_secs(5),
        "{N} sustained ordinary sends with access1 peer took {with_access1:?}"
    );
}

/// D-453 B2 Round 3 Medium 2: end-to-end 50-member × 200-channel space-wide permission change
/// routed through the production `push`/`ingest` path (validation, write gate, oplog, projection,
/// `Batch`, digest invalidation/recheck, commit, and live `Frame::Access` + `Frame::Caught`
/// delivery), asserting the resulting `Caught` digest matches the independently computed visible set.
#[test]
fn space_wide_permission_change_fifty_by_two_hundred_e2e_budget() {
    use chorus_core::sync::{CAP_ACCESS1, Digest};
    // Account 1 = owner, accounts 2..=51 = 50 non-owner members (50 × 200 = 10,000 affected pairs).
    let accounts: Vec<u8> = (1..=51).collect();
    let mut fixture = Fixture::new(&accounts, &[(1, 101), (2, 102), (3, 103)]);
    let sp = id(200);
    let sc = scope(200);
    for &a in &accounts {
        fixture.grant(a, &sc);
    }
    // Peer 102 (member 2) states `access1`; peer 103 (member 3) is legacy.
    {
        let conn = fixture.s.db.write(Class::Ingest);
        let scopes = crate::access::scope::scopes_of(&conn, &id(2)).unwrap();
        register(
            &fixture.s,
            &conn,
            &fixture.devices[1].queue,
            &id(2),
            &id(102),
            scopes,
            None,
            vec![CAP_ACCESS1.into()],
            &std::sync::atomic::AtomicBool::new(false),
        );
    }

    // Create the space, join 50 members, and create 200 channels.
    let mut setup: Vec<TestOp> = Vec::with_capacity(1 + 50 + 200);
    setup.push((1, 200, "space.create", sp.clone(), serde_json::json!({"kind": "shared", "name": "Club"})));
    for a in 2..=51u8 {
        setup.push((1, 200, "space.join", sp.clone(), serde_json::json!({"account_id": id(a), "role": "member"})));
    }
    for c in 0..200u16 {
        let mut r = [0u8; 10];
        r[0..2].copy_from_slice(&c.to_be_bytes());
        r[9] = 0xCC;
        let ch_id = new_id(20 + c as u64, r);
        setup.push((
            1,
            200,
            "channel.create",
            ch_id,
            serde_json::json!({"space_id": sp, "kind": "text", "name": format!("ch-{c}")}),
        ));
    }
    fixture.batch(false, None, setup).unwrap();
    // Prime digests for member 2 and member 3 so digest invalidation + recompute is exercised.
    {
        let conn = fixture.s.db.write(Class::Ingest);
        let _ = crate::digests::digest_in(&conn, &id(2), &sc, None).unwrap();
        let _ = crate::digests::digest_in(&conn, &id(3), &sc, None).unwrap();
    }
    // Drain setup frames.
    for dev in &mut fixture.devices {
        while dev.rx.try_recv().is_ok() {}
    }

    let owner_session = ingest::Session {
        caps: Vec::new(),
        account_id: id(1),
        device_id: id(101),
        sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
    };
    let make_perm_op = |ts: u64, deny: serde_json::Value| Op {
        id: new_id(ts, [0xEE; 10]),
        kind: "space.set_permission".into(),
        v: 1,
        scope: sc.clone(),
        entity_id: Some(sp.clone()),
        hlc: Hlc::new(ts, 0, 1),
        device_at: ts as i64,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: serde_json::json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": deny}),
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    };
    let visible_set_digest = |s: &AppState, account: &str| -> Digest {
        let conn = s.db.read(Class::Other);
        let all = crate::oplog::scope_after(&conn, &sc, 0, 10_000).unwrap();
        let ids: Vec<String> = all
            .into_iter()
            .filter(|o| crate::access::read::op_visible_to(&conn, account, o).unwrap())
            .map(|o| o.id)
            .collect();
        Digest::of(ids.iter().map(String::as_str))
    };

    // 1. Space-wide deny `view` for `everyone` via production `push`/`ingest`.
    let deny_op = make_perm_op(50_001, serde_json::json!(["view"]));
    let deny_started = std::time::Instant::now();
    push(
        &fixture.s,
        &fixture.devices[0].queue,
        &owner_session,
        "deny".into(),
        vec![deny_op],
        false,
        None,
        Default::default(),
    )
    .unwrap();
    let deny_elapsed = deny_started.elapsed();

    let got_deny = fixture.frames();
    let owner_ack = got_deny.get(&id(101)).expect("owner ack on deny");
    assert_eq!(owner_ack.len(), 1);
    assert!(owner_ack[0]["results"][0]["error"].is_null(), "deny must be accepted: {owner_ack:?}");
    let gone_rows: i64 = fixture
        .s
        .db
        .read(Class::Other)
        .query_row("SELECT count(*) FROM access_notice WHERE kind='gone'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(gone_rows, 10_000, "50 members × 200 channels must persist 10,000 gone notices");

    let access_deny = got_deny.get(&id(102)).expect("access1 peer frames on deny");
    let access_gone_count = access_deny.iter().filter(|f| f["t"] == "access" && f["state"] == "gone").count();
    let caught_pos = access_deny.iter().position(|f| f["t"] == "caught").expect("access1 peer gets Caught");
    let last_access_pos =
        access_deny.iter().rposition(|f| f["t"] == "access").expect("access1 peer gets Access frames");
    assert_eq!(access_gone_count, 200, "access1 peer must receive 200 gone frames");
    assert!(last_access_pos < caught_pos, "all 200 gone frames must arrive before Caught");
    let caught_deny_digest: Digest = serde_json::from_value(access_deny[caught_pos]["digest"].clone()).unwrap();
    let expected_deny_digest = visible_set_digest(&fixture.s, &id(2));
    assert_eq!(caught_deny_digest, expected_deny_digest, "deny Caught digest must match visible set");
    assert_eq!(expected_deny_digest.count, 1 + 50 + 1, "200 hidden channels excluded from member 2 visible set");

    let legacy_deny = got_deny.get(&id(103)).expect("legacy peer frames on deny");
    assert!(legacy_deny.iter().all(|f| f["t"] != "access"), "legacy peer must receive 0 Access frames");
    assert!(legacy_deny.iter().all(|f| f["t"] != "caught"), "legacy peer must receive 0 Caught on view-only change");

    // 2. Reverse: clear the space-wide deny via production `push`/`ingest`.
    let restore_op = make_perm_op(50_002, serde_json::json!([]));
    let restore_started = std::time::Instant::now();
    push(
        &fixture.s,
        &fixture.devices[0].queue,
        &owner_session,
        "restore".into(),
        vec![restore_op],
        false,
        None,
        Default::default(),
    )
    .unwrap();
    let restore_elapsed = restore_started.elapsed();

    let got_restore = fixture.frames();
    let owner_restore_ack = got_restore.get(&id(101)).expect("owner ack on restore");
    assert_eq!(owner_restore_ack.len(), 1);
    assert!(owner_restore_ack[0]["results"][0]["error"].is_null(), "restore must be accepted: {owner_restore_ack:?}");
    let back_rows: i64 = fixture
        .s
        .db
        .read(Class::Other)
        .query_row("SELECT count(*) FROM access_notice WHERE kind='back'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(back_rows, 10_000, "50 members × 200 channels must persist 10,000 back notices");

    let access_restore = got_restore.get(&id(102)).expect("access1 peer frames on restore");
    let access_back_count = access_restore.iter().filter(|f| f["t"] == "access" && f["state"] == "back").count();
    let restore_caught_pos =
        access_restore.iter().position(|f| f["t"] == "caught").expect("access1 peer gets Caught on restore");
    assert_eq!(access_back_count, 200, "access1 peer must receive 200 back frames");
    let caught_restore_digest: Digest =
        serde_json::from_value(access_restore[restore_caught_pos]["digest"].clone()).unwrap();
    let expected_restore_digest = visible_set_digest(&fixture.s, &id(2));
    assert_eq!(caught_restore_digest, expected_restore_digest, "restore Caught digest must match visible set");
    assert_eq!(expected_restore_digest.count, 1 + 50 + 200 + 2, "all 200 channels restored in member 2 visible set");

    eprintln!(
        "D-453 B2 50×200 production push space.set_permission: deny={deny_elapsed:?}, restore={restore_elapsed:?}"
    );
    assert!(deny_elapsed < std::time::Duration::from_secs(10), "50×200 e2e deny took {deny_elapsed:?}");
    assert!(restore_elapsed < std::time::Duration::from_secs(10), "50×200 e2e restore took {restore_elapsed:?}");
}

/// D-453 B2 Round 5 Medium: a loss the log does not know, told in the welcome, and a grant before the socket is
/// a peer (between the welcome and the handoff) or after. The grant goes the way of every route that is no
/// push, and it is no news to the log either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_grant_ends_a_loss_only_the_welcome_told_of_before_and_after_the_handoff() {
    for before_handoff in [true, false] {
        let (s, _, token, device) = socket_server().await;
        let (club, chat) = (scope(50), id(51));
        let everyone = |deny: serde_json::Value| json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": deny});
        let create = {
            let conn = s.db.write(Class::Ingest);
            let member: String =
                conn.query_row("SELECT account_id FROM device WHERE id = ?1", [&device], |r| r.get(0)).unwrap();
            conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [id(1)]).unwrap();
            apply_at(&conn, 1, &club, "space.create", &id(50), json!({"kind": "shared", "name": "Club"}));
            apply_at(&conn, 1, &club, "space.join", &id(50), json!({"account_id": member, "role": "member"}));
            let made = json!({"space_id": id(50), "kind": "text", "name": "mods"});
            let create = apply_at(&conn, 1, &club, "channel.create", &chat, made);
            apply_at(&conn, 1, &club, "channel.set_permission", &chat, everyone(json!(["view"])));
            conn.execute("DELETE FROM access_notice", []).unwrap();
            create.op.id
        };
        let hello = HelloIn {
            epoch: None,
            cursors: BTreeMap::new(),
            clock: chorus_core::sync::ClockReading { wall: now_ms(), mono: None, boot_id: None },
            outbox: 0,
            window: None,
            fence: None,
            caps: vec![chorus_core::sync::CAP_ACCESS1.into()],
            known_channels: [(id(50), [(chat.clone(), vec![create])].into())].into(),
            lost_channels: BTreeMap::new(),
        };

        let (queue, mut rx) = queue::Queue::new(0, 0);
        let mut sent = || {
            let counters = queue.counters();
            let mut out = Vec::new();
            while let Ok(queued) = rx.try_recv() {
                let (item, written) = queued.take(&counters);
                written();
                match item {
                    Outgoing::Sync(f) => out.push(*f),
                    Outgoing::Paged(prefix) => out.extend(prefix.frames()),
                    _ => {}
                }
            }
            out
        };
        let grant = || {
            let conn = s.db.write(Class::Ingest);
            let op = apply_at(&conn, 1, &club, "channel.set_permission", &chat, everyone(json!([])));
            fan_out(&s, &conn, &[op], None).unwrap();
        };
        let mut session = SocketSession::new(
            Unsigned::take(&s, "unlogged-test".into()).unwrap(),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        // as `dispatch` does, which goes straight on with the catch-up
        let started = hello_start(&s, &queue, &token, &hello, &session.gone);
        let Ok(HelloStart::Ready { session: me, catchup, .. }) = started else { panic!("signed in") };
        (session.me, session.catchup) = (Some(me), catchup);
        let welcome = sent();
        let Some(Frame::Welcome { access, reconcile: false, .. }) = welcome.first() else { panic!("{welcome:?}") };
        let told = access.list();
        assert_eq!(told.iter().map(|n| (&*n.channel, &*n.state)).collect::<Vec<_>>(), [(&*chat, "gone")]);
        assert!(!welcome.iter().any(|f| matches!(f, Frame::Caught { .. })), "the catch-up has not run yet");

        if before_handoff {
            grant();
        }
        let mut frames = Vec::new();
        for _ in 0..100 {
            let step = session.advance(&s, &queue).unwrap();
            frames.extend(sent());
            if matches!(step, SocketStep::Continue) {
                break;
            }
        }
        assert!(s.peers.lock().unwrap().get(&device).is_some(), "the handoff ended");
        if !before_handoff {
            assert!(!frames.iter().any(|f| matches!(f, Frame::Access { .. })), "{frames:?}");
            grant();
            frames = sent();
        }
        let back: Vec<usize> = (0..frames.len())
            .filter(|i| {
                matches!(&frames[*i], Frame::Access { channel, state, since, .. }
                if *channel == chat && state == "back" && *since > told[0].since)
            })
            .collect();
        let caught = frames.iter().position(|f| matches!(f, Frame::Caught { scope, .. } if *scope == club));
        assert_eq!(back.len(), 1, "before_handoff={before_handoff}: {frames:?}");
        assert!(back[0] < caught.expect("the digest after it"), "before_handoff={before_handoff}");
        assert!(s.peers.lock().unwrap().get(&device).unwrap().unlogged.is_empty(), "said once");
        let rows: i64 =
            s.db.read(Class::Other).query_row("SELECT count(*) FROM access_notice", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "the log still knows nothing of it");
        s.shutdown();
    }
}
