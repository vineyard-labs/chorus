//! I2a2a step 4: one of the account's own devices, fed what the server sends it (IDENTITY §8.3).
//!
//! [`Device`] holds a core `Replica` that states `ident3` to a server that enables it. It is fed the
//! account scope's ops and the server's held evidence (`held::evidence`, cut into small chunks) in
//! random batches: the evidence before, between or after the ops it covers, a chunk sometimes lost,
//! the device sometimes saved and opened again in the middle. It writes ops of its own, which reach
//! the server through `ingest` with their acks somewhere among the frames; it reconciles (a new epoch,
//! every op it holds a restore copy, sometimes one the server never had); a purge reaches it as a
//! repair's tombstones half of the time, and otherwise only through the evidence, as from a real server:
//! it then keeps its full copy and must fold a tombstone (D-463); every catch-up ends with a `caught`.
//!
//! After every frame (step 4 fixes, item 5) it never shows as applied an op the server holds out by
//! the newest evidence sent to it, apart from its own writes not yet acked, and never offers to
//! erase what the server would refuse. Once everything has arrived it must show what the server
//! shows: the held items, the own front and the lineage (`identity_held_replay` drives it through
//! its random histories).

use std::collections::{BTreeMap, BTreeSet};

use chorus_core::identity::held::{HeldItem, Ledger};
use chorus_core::op::Op;
use chorus_core::replica::Replica;
use chorus_core::server_auth::Record;
use chorus_core::sync::{CAP_IDENT3, Frame, MemStore};
use rusqlite::{Connection, params};

use chorus_server::held;
use chorus_server::ingest::{self, Session};

/// Small enough that a ledger with a few items travels in several chunks.
const QUEUE_BYTES: usize = 4 * 1024;

pub struct Device {
    account: String,
    pub session: Session,
    replica: Replica,
    epoch: String,
    epochs: u32,
    /// The highest seq of the account scope sent so far.
    sent: i64,
    /// The device's clock, for its held ops' waits.
    now: i64,
    /// What the device saved: its metadata and its rows, as a host keeps them.
    meta: Option<MemStore>,
    rows: BTreeMap<String, Record>,
    hlc: Option<chorus_core::hlc::Hlc>,
    /// The server's ledger when the newest whole evidence was sent: what it held out then, and
    /// (folded whole) what it would have let be erased.
    oracle: Option<Ledger>,
    oracle_whole: Option<Ledger>,
    /// Pushes the device sent that the server has not taken yet.
    outbox: Vec<Frame>,
    /// Ops this device wrote, until they have a `seq`: the only ones it may show unjudged.
    local: BTreeSet<String>,
    /// Ops a purge rewrote, which a repair sends again.
    purged: Vec<String>,
    /// What the checks met, for the replay's coverage counts.
    pub seen: BTreeMap<String, usize>,
}

fn welcome(account: &str, epoch: &str, reconcile: bool) -> Frame {
    Frame::Welcome {
        server_time: 0,
        epoch: epoch.into(),
        account_id: account.into(),
        offset_ms: 0,
        scopes: vec![format!("account:{account}")],
        max_seq: Default::default(),
        reconcile,
        core_min: "0".into(),
        read_only: None,
        enabled_caps: vec![CAP_IDENT3.into()],
        access: Default::default(),
    }
}

impl Device {
    /// A new device `id` of `of`'s account, with a device row of its own: it starts from nothing,
    /// so its first catch-up is a whole history.
    pub fn new(conn: &Connection, of: &Session, id: &str) -> Self {
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at,last_seen_at)
             VALUES (?1,?2,?1,'d','web','pk',1000,1000)",
            params![id, of.account_id],
        )
        .unwrap();
        let mut session = of.clone();
        session.device_id = id.into();
        let mut d = Device {
            account: of.account_id.clone(),
            session,
            replica: Replica::new(id, 7),
            epoch: "i:1".into(),
            epochs: 1,
            sent: 0,
            now: 0,
            meta: None,
            rows: BTreeMap::new(),
            hlc: None,
            oracle: None,
            oracle_whole: None,
            outbox: Vec::new(),
            local: BTreeSet::new(),
            purged: Vec::new(),
            seen: BTreeMap::new(),
        };
        d.connect(false);
        // it has been sent nothing yet: what the server holds out as it connects must stay out
        d.read_oracle(conn);
        d
    }

    fn scope(&self) -> String {
        format!("account:{}", self.account)
    }

    /// A frame into the replica; the pushes it answers with go to the outbox.
    fn take(&mut self, f: Frame) {
        let out = self.replica.on_frame(f, self.now);
        self.outgoing(out);
    }

    fn outgoing(&mut self, out: Vec<Frame>) {
        for f in out {
            match f {
                Frame::Push { .. } => self.outbox.push(f),
                // a repair: the next feed sends from there
                Frame::Pull { after, .. } => self.sent = self.sent.min(after),
                _ => {}
            }
        }
    }

    fn connect(&mut self, reconcile: bool) {
        self.replica.set_caps(vec![CAP_IDENT3.into()]);
        let w = welcome(&self.account, &self.epoch, reconcile);
        self.take(w);
    }

    fn evidence(&self, conn: &Connection) -> Vec<Frame> {
        let caps = [CAP_IDENT3.to_string()];
        held::evidence::frames(conn, &self.account, &self.epoch, &caps, held::evidence::budget(QUEUE_BYTES)).unwrap()
    }

    /// Save what changed, as a host does after each call.
    fn save(&mut self) {
        let c = self.replica.take_record_changes();
        for r in c.ops {
            if r.seq.is_some() {
                self.local.remove(&r.id);
            }
            self.rows.insert(r.id.clone(), r);
        }
        for id in c.removed {
            self.rows.remove(&id);
        }
        if c.meta.is_some() {
            self.meta = c.meta;
        }
        self.hlc = Some(c.hlc_last);
    }

    /// Open the device again from what it saved, and connect: the server sends the evidence again
    /// after its Welcome. The pushes of the old socket are lost with it.
    fn reopen(&mut self, conn: &Connection) {
        self.save();
        let rows: Vec<Record> = self.rows.values().cloned().collect();
        self.replica = Replica::restore(&self.session.device_id, 7, self.meta.clone(), rows, self.hlc);
        self.outbox.clear();
        self.connect(false);
        for f in self.evidence(conn) {
            self.take(f);
        }
        self.read_oracle(conn);
        self.save();
    }

    /// An op this device writes: shown at once, sent with the next feed.
    pub fn write(&mut self, op: Op, now: i64) {
        self.local.insert(op.id.clone());
        let out = self.replica.adopt_local(vec![op], now);
        self.outgoing(out);
        self.save();
    }

    /// The server lost ops: a new epoch with `reconcile`. Every op the device holds becomes a
    /// restore copy; `lost` is one the server never had (written by this device in the old epoch).
    pub fn reconcile(&mut self, lost: Option<Op>, tag: &str) {
        if let Some(mut o) = lost {
            let seq = self.sent + 1;
            o.seq = Some(seq);
            o.account_id = Some(self.account.clone());
            o.device_id = Some(self.session.device_id.clone());
            o.occurred_at = Some(o.device_at);
            o.received_at = Some(o.device_at);
            self.take(Frame::Ops { scope: self.scope(), ops: vec![o], to: seq });
            self.save();
        }
        self.epochs += 1;
        self.epoch = format!("i:{}", self.epochs);
        self.outbox.clear();
        self.connect(true);
        self.sent = 0;
        // no evidence of the new epoch was sent: the last one's is still what the device can know
        self.check_now(&format!("{tag}, reconciled"));
    }

    /// A purge rewrote these ops: a repair sends their tombstones again.
    pub fn purged(&mut self, ids: Vec<String>) {
        self.purged.extend(ids);
    }

    /// Everything the server has past what was sent, in random batches with the evidence, the acks
    /// of the device's pushes and a purge's tombstones somewhere among them, then `caught`; checked
    /// after every frame. `below(n)` draws in `0..n`. The ops the server stored from its pushes, each
    /// with whether it came as a restore copy.
    pub fn feed(
        &mut self,
        conn: &Connection,
        now: i64,
        below: &mut dyn FnMut(u64) -> u64,
        tag: &str,
    ) -> Vec<(Op, bool)> {
        let mut stored = Vec::new();
        let mut acks = Vec::new();
        // held ops whose wait is over go out again
        self.now = now;
        let out = self.replica.tick(now);
        self.outgoing(out);
        for f in std::mem::take(&mut self.outbox) {
            let Frame::Push { batch, ops, restore } = f else { continue };
            let mut results = Vec::new();
            for o in ops {
                let (r, new) = ingest::accept(conn, &self.session, o, now, restore).unwrap();
                if let Some(a) = new {
                    stored.push((a.op, restore));
                }
                results.push(r);
            }
            acks.push(Frame::Ack { batch, results });
        }
        let scope = self.scope();
        let ops = chorus_server::oplog::scope_after(conn, &scope, self.sent, 100_000).unwrap();
        let mut frames: Vec<Frame> = Vec::new();
        let purged = std::mem::take(&mut self.purged);
        if !purged.is_empty() && self.sent > 0 {
            let again: Vec<Op> = chorus_server::oplog::scope_after(conn, &scope, 0, 100_000)
                .unwrap()
                .into_iter()
                .filter(|o| purged.contains(&o.id) && o.seq.is_some_and(|s| s <= self.sent))
                .collect();
            // no digest changes with a purge, so no server sends these unless a device happens to repair
            if !again.is_empty() && below(2) == 0 {
                *self.seen.entry("device kept its copy".into()).or_default() += 1;
            } else if !again.is_empty() {
                *self.seen.entry("device took a purge".into()).or_default() += 1;
                frames.push(Frame::Ops { scope: scope.clone(), ops: again, to: self.sent });
            }
        }
        // a purge's tombstones come first: before them, the device has no evidence read since it
        let first = frames.len();
        let mut rest = ops.as_slice();
        while !rest.is_empty() {
            let n = (below(4) as usize + 1).min(rest.len());
            let to = rest[n - 1].seq.unwrap();
            frames.push(Frame::Ops { scope: scope.clone(), ops: rest[..n].to_vec(), to });
            rest = &rest[n..];
        }
        let after = |below: &mut dyn FnMut(u64) -> u64, len: usize| first + below((len + 1 - first) as u64) as usize;
        for a in acks {
            let at = after(below, frames.len());
            frames.insert(at, a);
        }
        let mut evidence = self.evidence(conn);
        let now_ledger = held::load_ledger(conn, &self.account).unwrap();
        let now_whole = held::load_whole_ledger(conn, &self.account).unwrap();
        // a lost chunk: the device drops the run, and gets a whole snapshot when it next connects
        let lost = evidence.len() > 1 && below(6) == 0;
        if lost {
            evidence.remove(below(evidence.len() as u64) as usize);
        }
        let at = after(below, frames.len());
        let reopen_at = (below(4) == 0).then(|| after(below, frames.len()));
        for i in 0..=frames.len() {
            if i == at {
                let n = evidence.len();
                for (k, f) in evidence.iter().enumerate() {
                    self.take(f.clone());
                    if k + 1 == n && !lost {
                        self.oracle.clone_from(&now_ledger);
                        self.oracle_whole.clone_from(&now_whole);
                    }
                    self.check_now(&format!("{tag}, evidence chunk {k}"));
                }
            }
            if reopen_at == Some(i) {
                self.reopen(conn);
                self.check_now(&format!("{tag}, reopened"));
            }
            if let Some(f) = frames.get(i) {
                if let Frame::Ops { to, .. } = f {
                    self.sent = self.sent.max(*to);
                }
                self.take(f.clone());
                self.check_now(&format!("{tag}, frame {i}"));
            }
        }
        if lost {
            self.reopen(conn);
            self.check_now(&format!("{tag}, reopened after a lost chunk"));
        }
        let digest = chorus_server::oplog::digest(conn, &scope).unwrap();
        self.take(Frame::Caught { scope, to: self.sent, digest });
        self.check_now(&format!("{tag}, caught"));
        stored
    }

    fn read_oracle(&mut self, conn: &Connection) {
        self.oracle = held::load_ledger(conn, &self.account).unwrap();
        self.oracle_whole = held::load_whole_ledger(conn, &self.account).unwrap();
    }

    /// Whether anything the device sent is still unanswered.
    pub fn busy(&self) -> bool {
        !self.outbox.is_empty() || !self.purged.is_empty() || self.replica.pending_count() > 0
    }

    /// The check after every frame: nothing the server held out at the newest evidence sent is
    /// shown as applied (a replacement it did not select included), except this device's own writes
    /// not yet acked; nothing is erasable that the server would have refused then.
    fn check_now(&mut self, tag: &str) {
        self.save();
        let scope = self.scope();
        let refused = self.replica.refusals();
        let pulling = self.replica.own_scope_pulling();
        let view = self.replica.held_view_for_erase().cloned();
        let (hidden, selected) =
            view.as_ref().map(|v| (v.overlay.hidden.clone(), v.overlay.selected.clone())).unwrap_or_default();
        let (out, chosen) = match &self.oracle {
            Some(l) => (
                l.mask.out.iter().chain(&l.excluded_reversals).cloned().collect::<BTreeSet<_>>(),
                l.mask.selected.clone(),
            ),
            None => Default::default(),
        };
        for (id, r) in &self.rows {
            let o = r.op();
            if o.scope != scope || refused.contains_key(id) || chorus_core::op::is_purged(&o.payload) {
                continue;
            }
            if o.seq.is_none() && self.local.contains(id) {
                continue;
            }
            assert!(
                !out.contains(id) || hidden.contains(id),
                "{tag}: the device shows {} {id} (seq {:?}), which the server holds out",
                o.kind,
                o.seq
            );
            assert!(
                !selected.contains(id) || chosen.contains(id),
                "{tag}: the device takes the replacement {id}, which the server did not select"
            );
        }
        let whole = &self.oracle_whole;
        for item in chorus_core::replica::held::items(view.as_ref()) {
            if chorus_core::replica::held::can_erase(view.as_ref(), &item.item_id, pulling) {
                let ok = whole.as_ref().is_some_and(|l| l.never_applied.contains(&item.op_id));
                *self.seen.entry("device could erase".into()).or_default() += 1;
                assert!(ok, "{tag}: the device offers to erase {}, which the server refuses", item.item_id);
            }
        }
    }

    /// The device shows what the server shows.
    pub fn check(&mut self, conn: &Connection, tag: &str) {
        let ledger = held::load_ledger(conn, &self.account).unwrap();
        let want: Vec<HeldItem> = ledger.as_ref().map(|l| l.items.clone()).unwrap_or_default();
        let view = self.replica.held_view().cloned();
        let got = chorus_core::replica::held::items(view.as_ref());
        assert_eq!(got, want, "{tag}: the device's held items");
        let server = chorus_server::fronts::current(conn, &self.account).unwrap();
        let device = self.replica.projection().front_systems.get(&self.account).cloned();
        assert_eq!(
            device.as_ref().map(|c| (&c.system, &c.resolved)),
            server.as_ref().map(|c| (&c.system, &c.resolved)),
            "{tag}: the device's own front"
        );
        let lineage = chorus_server::remap::load(conn, &self.account).unwrap();
        assert_eq!(self.replica.remaps(&self.account), lineage.remaps, "{tag}: the device's lineage");
    }
}
