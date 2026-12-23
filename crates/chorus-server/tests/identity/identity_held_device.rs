//! I2a2a step 4: one of the account's own devices, fed what the server sends it (IDENTITY §8.3).
//!
//! [`Device`] holds a core `Replica` that states `ident3` to a server that enables it. It is fed the
//! account scope's ops and the server's held evidence (`held::evidence`, cut into small chunks) in
//! random batches: the evidence before, between or after the ops it covers, a chunk sometimes lost,
//! the device sometimes saved and opened again in the middle. Once everything has arrived it must
//! show what the server shows: the held items, the own front and the lineage
//! (`identity_held_replay` drives it through its random histories).

use std::collections::BTreeMap;

use chorus_core::identity::held::HeldItem;
use chorus_core::replica::Replica;
use chorus_core::server_auth::Record;
use chorus_core::sync::{CAP_IDENT3, Frame, MemStore};
use rusqlite::Connection;

use chorus_server::held;

const EPOCH: &str = "i:1";
/// Small enough that a ledger with a few items travels in several chunks.
const QUEUE_BYTES: usize = 4 * 1024;

pub struct Device {
    account: String,
    replica: Replica,
    /// The highest seq of the account scope sent so far.
    sent: i64,
    /// What the device saved: its metadata and its rows, as a host keeps them.
    meta: Option<MemStore>,
    rows: BTreeMap<String, Record>,
    hlc: Option<chorus_core::hlc::Hlc>,
}

fn welcome(account: &str) -> Frame {
    Frame::Welcome {
        server_time: 0,
        epoch: EPOCH.into(),
        account_id: account.into(),
        offset_ms: 0,
        scopes: vec![format!("account:{account}")],
        max_seq: Default::default(),
        reconcile: false,
        core_min: "0".into(),
        read_only: None,
        enabled_caps: vec![CAP_IDENT3.into()],
    }
}

impl Device {
    pub fn new(account: &str) -> Self {
        let mut d = Device {
            account: account.into(),
            replica: Replica::new("held-device", 7),
            sent: 0,
            meta: None,
            rows: BTreeMap::new(),
            hlc: None,
        };
        d.connect();
        d
    }

    fn scope(&self) -> String {
        format!("account:{}", self.account)
    }

    fn connect(&mut self) {
        self.replica.set_caps(vec![CAP_IDENT3.into()]);
        self.replica.on_frame(welcome(&self.account), 0);
    }

    fn evidence(&self, conn: &Connection) -> Vec<Frame> {
        let caps = [CAP_IDENT3.to_string()];
        held::evidence::frames(conn, &self.account, EPOCH, &caps, held::evidence::budget(QUEUE_BYTES)).unwrap()
    }

    /// Save what changed, as a host does after each call.
    fn save(&mut self) {
        let c = self.replica.take_record_changes();
        for r in c.ops {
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
    /// after its Welcome.
    fn reopen(&mut self, conn: &Connection) {
        self.save();
        let rows: Vec<Record> = self.rows.values().cloned().collect();
        self.replica = Replica::restore("held-device", 7, self.meta.clone(), rows, self.hlc);
        self.connect();
        for f in self.evidence(conn) {
            self.replica.on_frame(f, 0);
        }
        self.save();
    }

    /// Everything the server has past what was sent, in random batches with the evidence somewhere
    /// among them. `below(n)` draws in `0..n`.
    pub fn feed(&mut self, conn: &Connection, below: &mut dyn FnMut(u64) -> u64) {
        let ops = chorus_server::oplog::scope_after(conn, &self.scope(), self.sent, 100_000).unwrap();
        let mut batches: Vec<Vec<chorus_core::op::Op>> = Vec::new();
        let mut rest = ops.as_slice();
        while !rest.is_empty() {
            let n = (below(4) as usize + 1).min(rest.len());
            batches.push(rest[..n].to_vec());
            rest = &rest[n..];
        }
        let mut evidence = self.evidence(conn);
        // a lost chunk: the device drops the run, and gets a whole snapshot when it next connects
        let lost = evidence.len() > 1 && below(6) == 0;
        if lost {
            evidence.remove(below(evidence.len() as u64) as usize);
        }
        let at = below(batches.len() as u64 + 1) as usize;
        let reopen_at = (below(4) == 0).then(|| below(batches.len() as u64 + 1) as usize);
        for i in 0..=batches.len() {
            if i == at {
                for f in &evidence {
                    self.replica.on_frame(f.clone(), 0);
                }
            }
            if reopen_at == Some(i) {
                self.reopen(conn);
            }
            if let Some(batch) = batches.get(i) {
                let to = batch.last().and_then(|o| o.seq).unwrap();
                let frame = Frame::Ops { scope: self.scope(), ops: batch.clone(), to };
                self.replica.on_frame(frame, 0);
                self.sent = to;
            }
            self.save();
        }
        if lost {
            self.reopen(conn);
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
