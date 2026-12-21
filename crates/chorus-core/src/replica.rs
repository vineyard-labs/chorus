//! A device's replica: the sync engine, the in-memory store and the HLC clock in one place.
//!
//! Apps keep one `Replica` in memory and persist it write-behind: after each call, take the
//! changes ([`Replica::take_changes`]) and write them to IndexedDB (web) or Room (Android). On
//! start, [`Replica::restore`] rebuilds it from what was persisted. All logic stays here, where
//! the convergence simulator exercises it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hlc::{Hlc, HlcClock};
use crate::model::Projection;
use crate::op::{self, Op, OpError};
use crate::projector::{Delta, Projector};
use crate::server_auth::{CopyChange, Record};
use crate::sync::{
    ClientEngine, ClientState, ClientStore, ClockReading, Egress, Frame, MemStore, Outgoing, Read, legacy,
};
use crate::time::TimeSource;

/// An op the server asked for again later (slow mode, D-076): it goes out at `until` (device ms).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Held {
    /// The op.
    pub id: String,
    /// What it creates or changes (a message's id), for the UI to find it.
    pub entity_id: Option<String>,
    pub until: i64,
}

/// An op the server refused (SYNC §7 "Sync issues").
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct SyncIssue {
    pub id: String,
    pub kind: String,
    pub scope: String,
    pub entity_id: Option<String>,
    /// Who it was written as (the acting member), so a retry keeps it.
    pub member_id: Option<String>,
    pub payload: serde_json::Value,
    /// When it was written (device time).
    pub at: i64,
    pub code: String,
    pub message: String,
}

/// The id of the `message.delete` a cancel of `sent` becomes (D-482): a UUIDv7 at the cancelled
/// op's own time, its random part derived from that op's id, so every tab and every rebuild that
/// makes it makes the same op (the server keeps one). `now` only when the id carries no time.
fn cancel_delete_id(sent: &str, now: i64) -> String {
    use sha2::{Digest as _, Sha256};
    let ms = crate::id::id_time_ms(sent).unwrap_or(now.max(0) as u64);
    let h = Sha256::digest(format!("chorus/D-482/cancelled/{sent}").as_bytes());
    let mut random = [0u8; 10];
    random.copy_from_slice(&h[..10]);
    crate::id::new_id(ms, random)
}

pub struct Replica {
    pub engine: ClientEngine,
    pub store: MemStore,
    pub clock: HlcClock,
    /// Incremental projection of `store.visible()` (projector.rs), refreshed on read.
    projector: Projector,
    /// Opening from a snapshot: the ops still to index, and how far along (see [`Replica::begin`]).
    indexing: Option<(Vec<String>, usize)>,
}

/// What to persist after a call.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Changes<R = Op> {
    /// Ops to upsert (by id).
    pub ops: Vec<R>,
    /// Op ids to delete: confirmed ops the account may no longer see (a repair's sweep, a scope
    /// taken away). The server still has them; this device just stops holding them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    /// The store's metadata (cursors, epoch, scopes, queues, rejected), when it changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<MemStore>,
    /// Last HLC, to persist so clocks never go backwards across restarts.
    pub hlc_last: Hlc,
    /// The `ops` this device wrote itself and has not sent yet ([`MemStore::take_authored`]): the
    /// only rows a same-device journal or tab handoff may carry. Not part of the legacy packet.
    #[serde(skip)]
    pub local_ids: Vec<String>,
}

impl<R> Default for Changes<R> {
    fn default() -> Self {
        Self { ops: Vec::new(), removed: Vec::new(), meta: None, hlc_last: Hlc::default(), local_ids: Vec::new() }
    }
}

/// Parameters for a new local op.
#[derive(Clone, Debug, Deserialize)]
pub struct NewOp {
    pub kind: String,
    pub scope: String,
    #[serde(default)]
    pub entity_id: Option<String>,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub member_id: Option<String>,
    /// A time the user typed ("switched at 13:40"); otherwise `now`.
    #[serde(default)]
    pub user_time: Option<i64>,
}

/// Device facts for a new op.
#[derive(Clone, Debug, Deserialize)]
pub struct DeviceNow {
    pub now: i64,
    #[serde(default)]
    pub tz_offset_min: i32,
    #[serde(default)]
    pub mono: Option<i64>,
    #[serde(default)]
    pub boot_id: Option<String>,
}

impl Replica {
    pub fn new(device_id: &str, node: u32) -> Replica {
        Replica {
            engine: ClientEngine::new(device_id),
            store: MemStore::default(),
            clock: HlcClock::new(node),
            projector: Projector::new(),
            indexing: None,
        }
    }

    /// Rebuild from persisted metadata and ops: [`Replica::begin`], every row through
    /// [`Replica::add_ops`], then [`Replica::settle_saved`] — the one way a replica is built from
    /// what is saved (r9 A), whether it is a cold start, a reload or a tab taking over. Rows are
    /// whole records: a saved receipt stays with its body ([`Replica::take_record_changes`]).
    pub fn restore<R: Into<Record>>(
        device_id: &str,
        node: u32,
        meta: Option<MemStore>,
        ops: Vec<R>,
        hlc_last: Option<Hlc>,
    ) -> Replica {
        let mut r = Replica::begin(device_id, node, meta, hlc_last);
        r.add_ops(ops);
        r.settle_saved();
        r
    }

    /// The end of building a replica from what is saved, once every saved row went through
    /// [`Replica::add_ops`]: what needs all of them. The restore markers are checked against their
    /// rows ([`MemStore::settle_restore_markers`]: one whose op is not held or is confirmed goes, a
    /// demoted receipt-bearing row is a restore copy); ops the saved outbox does not list go back in
    /// it; a retry deadline is kept only for an op still on its way. Nothing of a previous tab's
    /// memory is added: what is saved is the truth (r9 A).
    fn settle_saved(&mut self) {
        self.store.settle_restore_markers();
        self.store.relist_unsent(false);
        let store = &self.store;
        self.engine.held.retain(|id, _| store.ops.get(id).is_some_and(|o| store.wants(o)));
    }

    /// Ops another tab of this browser made (sent over, SYNC §6.1): into this replica's outbox
    /// as if made here, and out to the server when it's connected. Ones it has already are skipped,
    /// and so is anything that is not a local op the server never stamped: a demoted restore copy
    /// keeps the server's stamps without its `seq`, and a journal that still lists one must not make
    /// it a fresh write of this device (D-488).
    pub fn adopt_local(&mut self, ops: Vec<Op>, now: i64) -> Vec<Frame> {
        legacy(self.adopt_local_with(ops, now, Egress::Unsigned))
    }

    /// [`Replica::adopt_local`] with the frames as `egress` may send them.
    pub(crate) fn adopt_local_with(&mut self, ops: Vec<Op>, now: i64, egress: Egress) -> Vec<Outgoing> {
        for o in ops {
            if crate::sync::server_stamped(&o) || !self.store.wants(&o) || self.store.ops.contains_key(&o.id) {
                continue;
            }
            self.clock.observe(o.hlc, now.max(0) as u64);
            self.store.add_local(o);
        }
        self.engine.now = now;
        self.engine.pump_with(&self.store, egress)
    }

    /// The copies of ops the syncing tab wrote (it saved them already), as whole records: what this
    /// tab shows catches up, and ops it evicted leave (SYNC §6.1). Nothing here is saved again.
    pub fn absorb<R: Into<Record>>(&mut self, ops: Vec<R>, removed: Vec<String>) {
        for o in ops {
            let o = o.into();
            // a confirmed copy never goes back to pending here: a broadcast is older than what
            // this tab may have heard since (a takeover does not come through here: it builds the
            // replica again from what is saved, [`Replica::restore`])
            if let Some(mine) = self.store.ops.get(&o.id)
                && mine.seq.is_some()
                && o.seq.is_none()
            {
                continue;
            }
            self.take_copy(o);
        }
        for id in removed {
            if self.store.ops.remove(&id).is_some() {
                self.store.touched.insert(id);
            }
        }
        // a receipt-bearing copy is never this tab's unsent write
        let ops = &self.store.ops;
        self.store
            .local_order
            .retain(|id| ops.get(id).is_some_and(|o| matches!(o, Record::Unsigned(o) if o.seq.is_none())));
    }

    /// Hold `o` as this tab's copy (from another tab, or from disk): the whole record. A proof-free
    /// copy never takes the place of a receipt-bearing one (the legacy handoff has no record
    /// format); canonical Ops or the syncing tab's saved record can. Whether it changed is asked by
    /// representation ([`Record::change_to`]), so a body that differs only in `-0.0` or `1.0`
    /// is taken; a receipt-only change is taken too, and the projector, which compares bodies,
    /// does no work for it unless the read rule's answer changed with it.
    fn take_copy(&mut self, o: Record) {
        match (self.store.ops.get(&o.id), &o) {
            (Some(current), _) if current.change_to(&o) == CopyChange::Same => return,
            (Some(Record::WithEvidence(_)), Record::Unsigned(_)) => return,
            _ => {}
        }
        // the clock must be above anything this tab can see, or an op it makes next can sort
        // before the one it just absorbed (SYNC §6.1)
        self.clock.observe(o.hlc, o.hlc.pt);
        self.store.touched.insert(o.id.clone());
        if self.store.restoring.contains(&o.id) {
            // a restore copy this tab did not hold yet: the engine indexes it again
            self.store.restore_version += 1;
        }
        self.store.ops.insert(o.id.clone(), o);
    }

    /// Open from a snapshot (CLIENTS.md §4.3): start with the persisted metadata only, feed the
    /// ops in slices ([`Replica::add_ops`]), index them a slice at a time
    /// ([`Replica::index_step`]), then [`Replica::adopt`] the snapshot the UI is already showing.
    /// Local ops can be created meanwhile; don't read the projection or sync until adopted.
    ///
    /// The start of the one builder of a replica from what is saved (r9 A): the saved metadata
    /// first, every saved row through [`Replica::add_ops`], and the end in [`Replica::adopt`] (or
    /// [`Replica::restore`], which is all three). A cold start, a reload and a tab taking over all
    /// come this way; nothing else turns saved rows into a replica's state.
    pub fn begin(device_id: &str, node: u32, meta: Option<MemStore>, hlc_last: Option<Hlc>) -> Replica {
        let mut store = meta.unwrap_or_default();
        store.ops = Default::default();
        store.dirty.clear();
        store.touched.clear();
        store.removed.clear();
        store.meta_dirty = false;
        let clock = match hlc_last {
            Some(h) => HlcClock::resume(node, h),
            None => HlcClock::new(node),
        };
        // the saved retry deadlines (D-076): nothing goes before the time the server gave
        let mut engine = ClientEngine::new(device_id);
        engine.held = store.held.clone();
        Replica { engine, store, clock, projector: Projector::new(), indexing: None }
    }

    /// Persisted rows (a slice of them), each a whole record admitted against the saved metadata
    /// ([`MemStore::admit_saved`]: saved tombstones, the saved scope list). A copy this session
    /// already holds (made while opening) wins.
    pub fn add_ops<R: Into<Record>>(&mut self, ops: Vec<R>) {
        for o in ops {
            let o = o.into();
            if self.store.ops.contains_key(&o.id) || !self.store.admit_saved(&o) {
                continue;
            }
            // A new op's HLC must be above everything this device already holds, or a merge can put
            // a dependent before its parent (SYNC §6.1): a missing or stale `hlc_last` does not
            // excuse the pending ops on the disk.
            self.clock.observe(o.hlc, o.hlc.pt);
            if self.store.restoring.contains(&o.id) {
                self.store.restore_version += 1;
            }
            self.store.ops.insert(o.id.clone(), o);
        }
    }

    /// Index up to `n` more ops; true when all are.
    pub fn index_step(&mut self, n: usize) -> bool {
        let (ids, at) = self.indexing.get_or_insert_with(|| {
            let ids = self.store.visible().map(|o| o.id.clone()).collect();
            (ids, 0)
        });
        let end = at.saturating_add(n).min(ids.len());
        for id in &ids[*at..end] {
            if let Some(o) = self.store.shown(id) {
                self.projector.index_op(o);
            }
        }
        *at = end;
        end == ids.len()
    }

    /// Continue from the snapshot the UI shows (made at `snapshot`, a
    /// [`Replica::projection_digest`]) if the ops match it; true if so. Otherwise the whole
    /// projection is computed and the next delta says `full`.
    pub fn adopt(&mut self, snapshot: Option<crate::projector::ProjectionDigest>) -> bool {
        while !self.index_step(usize::MAX) {}
        self.indexing = None;
        // ops created or changed while opening: the snapshot can't include them
        self.settle_saved();
        let fresh = self.store.take_touched();
        let ok = self.projector.adopt(snapshot, &fresh);
        let store = &self.store;
        self.projector.sync_ids(fresh, |id| store.shown(id));
        ok
    }

    /// Identifies the op copies the current projection reflects: save it with a snapshot.
    pub fn projection_digest(&mut self) -> crate::projector::ProjectionDigest {
        self.refresh();
        self.projector.digest()
    }

    pub fn state(&self) -> ClientState {
        self.engine.state
    }

    /// Ops of this device still on their way, new ones and restore copies alike
    /// ([`ClientStore::outbox_len`], the count the hello reports). Rejected ops need user attention,
    /// so they do not keep a bounded background sync worker alive indefinitely.
    pub fn pending_count(&self) -> usize {
        self.store.outbox_len()
    }

    /// Whether a background socket may close (D-467 rule 3): see [`ClientEngine::settled`]. The
    /// host also waits for the new outbox to hold only held ops ([`Replica::pending_count`]).
    pub fn settled(&self) -> bool {
        self.engine.settled(&self.store)
    }

    /// Create a local op (validated here, so the UI can report errors immediately), and the
    /// frames to send if connected.
    pub fn create(&mut self, n: NewOp, d: &DeviceNow, random: [u8; 10]) -> Result<(Op, Vec<Frame>), OpError> {
        let (o, out) = self.create_with(n, d, random, Egress::Unsigned)?;
        Ok((o, legacy(out)))
    }

    /// [`Replica::create`] for a record-aware host: the frames as [`Outgoing`].
    pub fn create_records(
        &mut self,
        n: NewOp,
        d: &DeviceNow,
        random: [u8; 10],
    ) -> Result<(Op, Vec<Outgoing>), OpError> {
        self.create_with(n, d, random, Egress::Records)
    }

    pub(crate) fn create_with(
        &mut self,
        n: NewOp,
        d: &DeviceNow,
        random: [u8; 10],
        egress: Egress,
    ) -> Result<(Op, Vec<Outgoing>), OpError> {
        let id = crate::id::new_id(d.now.max(0) as u64, random);
        let o = self.local_op(id, n, d)?;
        self.engine.now = d.now;
        let out = self.engine.pump_with(&self.store, egress);
        Ok((o, out))
    }

    /// Apply a PluralKit import plan (ids are fixed, so ops this device already has are
    /// skipped; the server does the same for ops other devices already sent).
    pub fn import(&mut self, plan: crate::import::Plan, d: &DeviceNow) -> Result<(usize, Vec<Frame>), OpError> {
        let (added, out) = self.import_with(plan, d, Egress::Unsigned)?;
        Ok((added, legacy(out)))
    }

    /// [`Replica::import`] with the frames as `egress` may send them.
    pub(crate) fn import_with(
        &mut self,
        plan: crate::import::Plan,
        d: &DeviceNow,
        egress: Egress,
    ) -> Result<(usize, Vec<Outgoing>), OpError> {
        let mut added = 0;
        for p in plan.ops {
            if self.store.ops.contains_key(&p.id) {
                continue;
            }
            self.local_op(p.id, p.op, d)?;
            added += 1;
        }
        Ok((added, self.engine.pump_with(&self.store, egress)))
    }

    /// Several ops that stand or fall together, with ids the host made (a remap names its
    /// companions, IDENTITY §4.11): every one is checked before the first is added, so a refusal
    /// leaves this device exactly as it was. They go out in this order, as any local ops.
    pub(crate) fn create_batch_with(
        &mut self,
        batch: Vec<(String, NewOp)>,
        d: &DeviceNow,
        egress: Egress,
    ) -> Result<(Vec<String>, Vec<Outgoing>), OpError> {
        self.add_together(batch, d, egress, false)
    }

    /// [`Replica::create_batch_with`] for ops that must also *arrive* together (SYNC §6.5): each
    /// names the whole unit (`Op::unit`), so they ride in one push batch, wherever the outbox is
    /// handed (a reload, another tab), and the server takes all of them or none. A relationship's
    /// recorded change (IDENTITY §5.5: the old row's end, the new row, its Journal note) is one. At
    /// most [`crate::sync::MAX_UNIT`] ops; a single op needs no unit.
    pub(crate) fn create_unit_with(
        &mut self,
        batch: Vec<(String, NewOp)>,
        d: &DeviceNow,
        egress: Egress,
    ) -> Result<(Vec<String>, Vec<Outgoing>), OpError> {
        if batch.len() > crate::sync::MAX_UNIT {
            return Err(OpError::BadPayload(format!("at most {} changes go together", crate::sync::MAX_UNIT)));
        }
        self.add_together(batch, d, egress, true)
    }

    fn add_together(
        &mut self,
        batch: Vec<(String, NewOp)>,
        d: &DeviceNow,
        egress: Egress,
        unit: bool,
    ) -> Result<(Vec<String>, Vec<Outgoing>), OpError> {
        let mut ids = crate::map::Set::new();
        let stamp: Vec<String> =
            if unit && batch.len() > 1 { batch.iter().map(|(id, _)| id.clone()).collect() } else { Vec::new() };
        let mut ops = Vec::with_capacity(batch.len());
        for (id, n) in batch {
            if id.is_empty() || self.store.holds(&id) || !ids.insert(id.clone()) {
                return Err(OpError::BadPayload("each change needs an id of its own".into()));
            }
            ops.push(self.new_local_in(id, n, d, stamp.clone())?);
        }
        // a unit goes in one push: one too heavy for it is refused here, before anything is added
        // (Astra d547 H3)
        if unit && ops.iter().map(crate::sync::wire_bytes).fold(0, usize::saturating_add) > crate::sync::UNIT_MAX_BYTES
        {
            return Err(OpError::UnitTooLarge);
        }
        let ids = ops.iter().map(|o| o.id.clone()).collect();
        for o in ops {
            self.store.add_local(o);
        }
        self.engine.now = d.now;
        Ok((ids, self.engine.pump_with(&self.store, egress)))
    }

    fn local_op(&mut self, id: String, n: NewOp, d: &DeviceNow) -> Result<Op, OpError> {
        let o = self.new_local(id, n, d)?;
        self.store.add_local(o.clone());
        Ok(o)
    }

    /// A checked op of this device, not yet stored.
    pub(crate) fn new_local(&mut self, id: String, n: NewOp, d: &DeviceNow) -> Result<Op, OpError> {
        self.new_local_in(id, n, d, Vec::new())
    }

    /// [`Replica::new_local`], as one op of the unit `unit` (empty: on its own).
    fn new_local_in(&mut self, id: String, n: NewOp, d: &DeviceNow, unit: Vec<String>) -> Result<Op, OpError> {
        let hlc = self.clock.tick(d.now.max(0) as u64);
        let seen = self.store.cursor(&n.scope);
        let o = Op {
            id,
            v: op::patch_version(&n.kind, &n.payload),
            kind: n.kind,
            scope: n.scope,
            entity_id: n.entity_id,
            hlc,
            device_at: n.user_time.unwrap_or(d.now),
            tz_offset_min: d.tz_offset_min,
            mono: d.mono,
            boot_id: d.boot_id.clone(),
            time_source: if n.user_time.is_some() { TimeSource::User } else { TimeSource::Auto },
            seen_seq: seen,
            member_id: n.member_id,
            payload: if n.payload.is_null() { Value::Object(Default::default()) } else { n.payload },
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit,
        };
        op::validate_new(&o)?;
        Ok(o)
    }

    pub fn connect(&mut self, clock: ClockReading, token: &str) -> Frame {
        self.engine.on_connect(&mut self.store, clock, token)
    }

    /// A windowed replica (SYNC §6.5): keep message-family ops written since `window` (ms), or
    /// everything (`None`). Takes effect at the next connect, which drops what fell out.
    pub fn set_window(&mut self, window: Option<i64>) {
        self.engine.window = window;
    }

    /// The web tab's lock generation, said in the next hello (D-481): the server refuses an older
    /// one. `None`: not fenced (one process, or a browser without Web Locks).
    pub fn set_fence(&mut self, fence: Option<u64>) {
        self.engine.fence = fence;
    }

    /// What this host can do, said in the next hello (`hello.caps`, IDENTITY §11.2, ENCRYPTION §9.1).
    /// A host states `ident2` only in a build that has the screens for it.
    pub fn set_caps(&mut self, caps: Vec<String>) {
        self.engine.caps = caps;
    }

    /// The account's remaps in §4.2's total order, read by the one reader of their rows
    /// (`lineage::from_projection`, D-443).
    pub fn remaps(&mut self, account: &str) -> Vec<crate::identity::lineage::Remap> {
        crate::identity::lineage::from_projection(self.projection(), account).remaps
    }

    /// The ops of `ids` this device may show and nobody refused ([`MemStore::shown`]), as `{id, kind,
    /// entity_id}`: what a remap's companions did.
    pub fn op_lines(&self, ids: &[String]) -> Vec<Value> {
        ids.iter()
            .filter_map(|id| self.store.shown(id))
            .map(|o| serde_json::json!({"id": o.id, "kind": o.kind, "entity_id": o.entity_id}))
            .collect()
    }

    /// A frame from the server, and the frames to send back. The legacy contract: a
    /// receipt-bearing restore copy is never sent from here ([`ClientEngine::pump`]).
    pub fn on_frame(&mut self, frame: Frame, now: i64) -> Vec<Frame> {
        legacy(self.on_frame_with(frame, now, Egress::Unsigned))
    }

    /// [`Replica::on_frame`] for a record-aware host: a push carries whole records, frozen when
    /// its batch was filled, and [`Outgoing::to_wire`] writes each frame once (D-488).
    pub fn on_frame_records(&mut self, frame: Frame, now: i64) -> Vec<Outgoing> {
        self.on_frame_with(frame, now, Egress::Records)
    }

    pub(crate) fn on_frame_with(&mut self, frame: Frame, now: i64, egress: Egress) -> Vec<Outgoing> {
        if let Frame::Ops { ops, .. } = &frame {
            self.observe_ops(ops.iter(), now);
        }
        self.engine.now = now;
        let out = self.engine.on_frame_with(&mut self.store, frame, egress);
        self.finish_frame(out, now, egress)
    }

    /// Apply a fully decoded page from the authoritative server delivery path.
    /// Consumers must persist the resulting changes with [`Replica::take_record_changes`] and
    /// send the frames as [`Outgoing::to_wire`] gives them.
    pub fn on_records(&mut self, scope: &str, records: Vec<Record>, to: i64, now: i64) -> Vec<Outgoing> {
        self.on_records_with(scope, records, to, now, Egress::Records)
    }

    /// [`Replica::on_records`] with any push it leads to as `egress` may send it (the JSON facade
    /// keeps record pushes off until they are negotiated, D-488).
    pub(crate) fn on_records_with(
        &mut self,
        scope: &str,
        records: Vec<Record>,
        to: i64,
        now: i64,
        egress: Egress,
    ) -> Vec<Outgoing> {
        self.observe_ops(records.iter().map(Record::op), now);
        self.engine.now = now;
        let out = self.engine.on_records(&mut self.store, scope, records, to);
        self.finish_frame(out.into_iter().map(Outgoing::from).collect(), now, egress)
    }

    fn observe_ops<'a>(&mut self, ops: impl IntoIterator<Item = &'a Op>, now: i64) {
        for op in ops {
            self.clock.observe(op.hlc, now.max(0) as u64);
        }
    }

    fn finish_frame(&mut self, mut out: Vec<Outgoing>, now: i64, egress: Egress) -> Vec<Outgoing> {
        // only the syncing tab hears frames: it alone turns a raced cancel into a delete (D-482)
        if self.delete_cancelled_sends(now) {
            out.extend(self.engine.pump_with(&self.store, egress));
        }
        out
    }

    /// Time passing (D-076): send held ops whose wait is over. Call it at the earliest `until` of
    /// [`Replica::held`] (or every second while any are held).
    pub fn tick(&mut self, now: i64) -> Vec<Frame> {
        legacy(self.tick_with(now, Egress::Unsigned))
    }

    /// [`Replica::tick`] for a record-aware host.
    pub fn tick_records(&mut self, now: i64) -> Vec<Outgoing> {
        self.tick_with(now, Egress::Records)
    }

    pub(crate) fn tick_with(&mut self, now: i64, egress: Egress) -> Vec<Outgoing> {
        self.engine.now = now;
        let mut out = self.engine.pump_with(&self.store, egress);
        // a restore window that closed between frames (a held copy given up) is acted on here
        out.extend(self.engine.after_restore(&mut self.store).into_iter().map(Outgoing::from));
        out
    }

    /// Ops waiting to be sent again (slow mode), with the device time they go out, soonest first.
    pub fn held(&self) -> Vec<Held> {
        let mut v: Vec<Held> = self
            .engine
            .held
            .iter()
            .map(|(id, until)| Held {
                id: id.clone(),
                entity_id: self.store.readable(id, Read::Status).and_then(|o| o.entity_id.clone()),
                until: *until,
            })
            .collect();
        crate::sort::by(&mut v, |a, b| (a.until, &a.id).cmp(&(b.until, &b.id)));
        v
    }

    fn drop_local_op(&mut self, id: &str) {
        if let Some(op) = self.store.ops.remove(id)
            && let Some(dep) = crate::sync::created_dep(&op)
        {
            // the one answer to "which entity did this op create" (D-443), so a refused or dismissed
            // upsert-only parent (`list.set`, or a rename of an existing row: a `set` counts as
            // creating there) marks its dependents `Rejected` like a refused send
            self.store.dismissed_parents.insert((dep.table.to_string(), dep.id));
        }
        // given up for good, in every tab (r7 O0): out of both queues, and a tombstone saved with
        // the outbox, so a tab that missed this removal cannot send its copy after taking over
        self.store.local_order.retain(|x| x != id);
        self.store.restoring.remove(id);
        // nor a sync issue for it (a companion an older server refused alone: Helium r3 #4)
        self.store.rejected.remove(id);
        self.store.dropped.insert(id.into());
        self.store.dirty.remove(id);
        self.store.touched.insert(id.into());
        self.store.removed.insert(id.into());
        self.store.meta_dirty = true;
    }

    /// Cancel a held op before it goes out (D-076): it's dropped here and never sent. Only held
    /// ops can be cancelled; one already sent may be on the server.
    ///
    /// A cancelled message (`message.send`) is also remembered as cancelled (D-482, saved with its
    /// tombstone): if another tab of this browser sent it in the same instant, the server's copy
    /// turns the cancel into a delete ([`Replica::delete_cancelled_sends`]).
    pub fn cancel_held(&mut self, id: &str) -> bool {
        if !self.engine.held.contains_key(id) || self.store.ops.get(id).is_none_or(|o| o.seq.is_some()) {
            return false;
        }
        // an op of a unit (D-547) is given up with every op of its unit still here, held or not, so
        // none is left naming one that is gone; while one of them is on its way, none is
        let unit = self.store.ops.get(id).map(|o| o.unit.clone()).unwrap_or_default();
        if unit.iter().any(|u| self.engine.is_in_flight(u)) {
            return false;
        }
        for other in unit.iter().filter(|u| *u != id) {
            self.engine.held.remove(other.as_str());
            if self.store.ops.get(other).is_some_and(|o| o.seq.is_none()) {
                self.cancel_one(other);
            }
        }
        self.engine.held.remove(id);
        self.cancel_one(id);
        true
    }

    fn cancel_one(&mut self, id: &str) {
        if self.store.ops.get(id).is_some_and(|o| o.kind == "message.send" && o.entity_id.is_some()) {
            self.store.cancelled.insert(id.into());
        }
        self.drop_local_op(id);
    }

    /// D-482: every cancelled message whose server copy this replica now holds (another tab sent it
    /// before the cancel could stop it) becomes one ordinary `message.delete` of that message,
    /// written as the acting member of the copy. The entry goes in the same change as the delete op
    /// is made (one save, under the syncing tab's fence), and the delete's id is derived from the
    /// cancelled op's, so a reload, a takeover or a second tab making it again makes the same op —
    /// the server keeps one. Only an op the person cancelled is ever deleted. An entry whose op is
    /// gone with its tombstone (the account lost the space) is forgotten. True when one was made.
    fn delete_cancelled_sends(&mut self, now: i64) -> bool {
        let store = &self.store;
        let gone: Vec<String> = store
            .cancelled
            .iter()
            .filter(|id| !store.dropped.contains(*id) && !store.ops.contains_key(*id))
            .cloned()
            .collect();
        let due: Vec<Op> = store
            .cancelled
            .iter()
            .filter_map(|id| store.ops.get(id))
            .map(Record::op)
            .filter(|o| o.seq.is_some() && o.kind == "message.send" && o.entity_id.is_some())
            .cloned()
            .collect();
        for id in gone {
            self.store.cancelled.remove(&id);
            self.store.meta_dirty = true;
        }
        let mut made = false;
        for sent in due {
            self.store.cancelled.remove(&sent.id);
            self.store.meta_dirty = true;
            let id = cancel_delete_id(&sent.id, now);
            if self.store.ops.contains_key(&id) {
                continue;
            }
            let n = NewOp {
                kind: "message.delete".into(),
                scope: sent.scope.clone(),
                entity_id: sent.entity_id.clone(),
                payload: Value::Object(Default::default()),
                member_id: sent.member_id.clone(),
                user_time: None,
            };
            let d = DeviceNow { now, tz_offset_min: sent.tz_offset_min, mono: None, boot_id: None };
            match self.local_op(id, n, &d) {
                Ok(_) => made = true,
                Err(e) => debug_assert!(false, "a cancel's delete is a valid op: {e:?}"),
            }
        }
        made
    }

    /// Frames asking for every scope again (see [`ClientEngine::recheck`]).
    pub fn recheck(&mut self) -> Vec<Frame> {
        self.engine.recheck(&self.store)
    }

    pub fn disconnect(&mut self) {
        self.engine.on_disconnect();
    }

    /// Ops the server refused, with why (SYNC §7 "Sync issues": shown with the reason, the text of
    /// a refused message can be copied), oldest first.
    pub fn sync_issues(&self) -> Vec<SyncIssue> {
        let mut v: Vec<SyncIssue> = self
            .store
            .issues()
            .map(|(o, e)| SyncIssue {
                id: o.id.clone(),
                kind: o.kind.clone(),
                scope: o.scope.clone(),
                entity_id: o.entity_id.clone(),
                member_id: o.member_id.clone(),
                payload: o.payload.clone(),
                at: o.device_at,
                code: e.code.clone(),
                message: e.message.clone(),
            })
            .collect();
        crate::sort::by(&mut v, |a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
        v
    }

    /// Where one of this device's ops stands, for *Sync issues*' Fixed list (F10.4): `confirmed`
    /// (the server stamped it), `refused`, `pending`, or `unknown` (never here, or dismissed).
    pub fn op_status(&self, id: &str) -> &'static str {
        match self.store.readable(id, Read::Status) {
            None => "unknown",
            Some(_) if self.store.readable(id, Read::Issue).is_some() => "refused",
            // an awaiting copy (D-488) is not confirmed until its canonical record arrives
            Some(o) if o.seq.is_some() && !self.store.is_awaiting(&o.id) => "confirmed",
            Some(_) => "pending",
        }
    }

    /// The refusals *Sync issues* may show, by op id ([`MemStore::issues`]).
    pub fn refusals(&self) -> crate::map::Map<String, crate::sync::AckError> {
        self.store.issues().map(|(o, e)| (o.id.clone(), e.clone())).collect()
    }

    /// The key of what the read rule depends on besides the op copies ([`MemStore::shown_key`]):
    /// saved with a cold-start snapshot, which is not shown under another.
    pub fn shown_key(&self) -> String {
        self.store.shown_key()
    }

    /// Let go of a refused op once the person has seen it (it's deleted from storage too).
    pub fn dismiss_issue(&mut self, id: &str) -> bool {
        if self.store.rejected.remove(id).is_none() {
            return false;
        }
        self.drop_local_op(id);
        true
    }

    /// Every version of an edited message or post, oldest first ([`crate::revisions`]), from the
    /// ops this device has (so it works offline).
    pub fn revisions(&self, entity: &str) -> Vec<crate::revisions::Revision> {
        crate::revisions::revisions(self.store.visible().filter(|o| o.entity() == Some(entity)))
    }

    /// After a reconcile: blobs named by ops the restored server doesn't have yet, being
    /// restored or still waiting to be sent. The device re-uploads the ones it has (SYNC.md
    /// §7.3): the server's files are as old as its backup, and a file uploaded to it since (for
    /// an op sent since, or one still queued) is gone.
    pub fn restoring_blobs(&self) -> Vec<String> {
        // every unsent record, receipt-bearing restore copies included: a parked copy still names
        // the files the restored server needs before it can take it (D-488)
        let mut v: Vec<String> = [true, false]
            .into_iter()
            .flat_map(|restore| self.store.pending_records(restore))
            .flat_map(|o| crate::restore::blob_hashes(o))
            .collect();
        crate::sort::ord(&mut v);
        v.dedup();
        v
    }

    /// Take the legacy unsigned change packet. Panics if any dirty row carries a receipt.
    pub fn take_changes(&mut self) -> Changes {
        self.take_changes_with(MemStore::take_dirty)
    }

    /// Take complete record upserts and their accompanying cursor and queue changes.
    pub fn take_record_changes(&mut self) -> Changes<Record> {
        self.take_changes_with(MemStore::take_dirty_records)
    }

    fn take_changes_with<R>(&mut self, take_dirty: impl FnOnce(&mut MemStore) -> (Vec<R>, bool)) -> Changes<R> {
        self.store.compact();
        // the retry deadlines are saved with the outbox (D-468)
        if self.store.held != self.engine.held {
            self.store.held = self.engine.held.clone();
            self.store.meta_dirty = true;
        }
        let local_ids = self.store.take_authored();
        let (ops, meta) = take_dirty(&mut self.store);
        let removed = self.store.take_removed();
        Changes { ops, removed, meta: meta.then(|| self.store.clone_meta()), hlc_last: self.clock.last, local_ids }
    }

    /// What the UI shows ([`MemStore::shown`]): confirmed + pending ops, minus rejected ones and
    /// another account's restore copies the server has not taken yet. Equal to
    /// `model::project(self.store.visible())`, kept up to date incrementally.
    pub fn projection(&mut self) -> &Projection {
        self.refresh();
        self.projector.materialize();
        self.projector.projection()
    }

    /// Bring the projector up to date with only the ops the store says changed.
    fn refresh(&mut self) {
        let touched = self.store.take_touched();
        if self.projector.is_empty() {
            self.projector.sync(self.store.visible());
            return;
        }
        let store = &self.store;
        self.projector.sync_ids(touched, |id| store.shown(id));
    }

    /// What changed in [`Replica::projection`] since the last call (`full` the first time).
    pub fn projection_delta(&mut self) -> Delta {
        self.refresh();
        self.projector.take_delta()
    }
}

impl MemStore {
    /// The store without its ops (what `Changes::meta` carries).
    pub fn clone_meta(&self) -> MemStore {
        MemStore {
            epoch: self.epoch.clone(),
            cursors: self.cursors.clone(),
            scopes: self.scopes.clone(),
            ops: Default::default(),
            local_order: self.local_order.clone(),
            rejected: self.rejected.clone(),
            restoring: self.restoring.clone(),
            dirty: Default::default(),
            meta_dirty: false,
            touched: Default::default(),
            removed: Default::default(),
            dismissed_parents: self.dismissed_parents.clone(),
            restore_version: 0,
            dropped: self.dropped.clone(),
            cancelled: self.cancelled.clone(),
            held: self.held.clone(),
            account: self.account.clone(),
            awaiting_canonical: self.awaiting_canonical.clone(),
            authored: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::MemServer;
    use serde_json::json;

    fn now(t: i64) -> DeviceNow {
        DeviceNow { now: t, tz_offset_min: 60, mono: None, boot_id: None }
    }

    #[test]
    fn create_validates_and_persists_round_trip() {
        let acct = crate::id::new_id(1, [1; 10]);
        let scope = format!("account:{acct}");
        let mut r = Replica::new("dev", 7);
        let member = crate::id::new_id(1, [2; 10]);
        let bad = NewOp {
            kind: "member.set".into(),
            scope: scope.clone(),
            entity_id: Some(member.clone()),
            payload: json!({"account_id": "x"}),
            member_id: None,
            user_time: None,
        };
        assert!(r.create(bad, &now(1000), [3; 10]).is_err());
        let good = NewOp {
            kind: "member.create".into(),
            scope: scope.clone(),
            entity_id: Some(member.clone()),
            payload: json!({"name": "Kai"}),
            member_id: None,
            user_time: None,
        };
        let (o, frames) = r.create(good, &now(1000), [4; 10]).unwrap();
        assert!(frames.is_empty(), "not connected yet");
        assert_eq!(r.pending_count(), 1);
        assert_eq!(r.projection().row("member", &member).unwrap().fields["name"], "Kai");
        let ch = r.take_changes();
        assert_eq!(ch.ops.len(), 1);
        assert!(ch.meta.is_some());
        assert!(r.take_changes().ops.is_empty(), "flags cleared");
        // restore from what was persisted
        let r2 = Replica::restore("dev", 7, ch.meta, ch.ops, Some(ch.hlc_last));
        assert_eq!(r2.store.ops[&o.id].op(), &o);
        assert_eq!(r2.store.local_order, vec![o.id.clone()]);
    }

    /// P-5 of the second review (D-167 finding 6): a restart merges the unsent ops the metadata did
    /// not list into the outbox **by their clock**, so a parent is never sent after the op that
    /// names it — the server would refuse that dependent for good. A stale tab can save metadata
    /// that lists a newer op but not the older one another tab made (SYNC §6.1).
    #[test]
    fn a_restart_keeps_an_unsent_parent_before_its_dependent() {
        use crate::sync::ClientStore as _;
        let scope = format!("space:{}", crate::id::new_id(1, [8; 10]));
        let (channel, msg) = (crate::id::new_id(1, [2; 10]), crate::id::new_id(1, [3; 10]));
        let mut r = Replica::new("dev", 7);
        let (parent, _) = r
            .create(
                NewOp {
                    kind: "message.send".into(),
                    scope: scope.clone(),
                    entity_id: Some(msg.clone()),
                    payload: json!({"channel_id": channel, "text": "hi", "authors": []}),
                    member_id: None,
                    user_time: None,
                },
                &now(1000),
                [4; 10],
            )
            .unwrap();
        let (dependent, _) = r
            .create(
                NewOp {
                    kind: "message.edit".into(),
                    scope: scope.clone(),
                    entity_id: Some(msg.clone()),
                    payload: json!({"message_id": msg, "text": "edited", "entities": []}),
                    member_id: None,
                    user_time: None,
                },
                &now(2000),
                [5; 10],
            )
            .unwrap();
        let mut meta = r.take_changes().meta.expect("metadata");
        // what a stale tab saved: the newer op is listed, the older one is not
        meta.local_order = vec![dependent.id.clone()];
        meta.meta_dirty = false;
        let r2 = Replica::restore("dev", 7, Some(meta), vec![parent.clone(), dependent.clone()], None);
        let order: Vec<String> =
            r2.store.pending(&crate::map::Set::new(), 10, false).iter().map(|o| o.id.clone()).collect();
        assert_eq!(order, vec![parent.id.clone(), dependent.id.clone()], "by clock, the parent first");
    }

    /// The second review of the ordering rule (A): safety cannot depend on the outbox order. An
    /// outbox saved by an older build, two tabs in the same millisecond, and a tab adopting another's
    /// ops (`adopt_local` appends) can all leave `[dependent, parent]`. The
    /// engine holds the dependent wherever it sits, so the parent goes first and the dependent after
    /// its ack - otherwise the server would refuse the dependent for good.
    #[test]
    fn a_dependent_before_its_parent_in_the_outbox_still_goes_second() {
        let scope = format!("space:{}", crate::id::new_id(1, [8; 10]));
        let (channel, msg) = (crate::id::new_id(1, [2; 10]), crate::id::new_id(1, [3; 10]));
        let send = |_n: u8| NewOp {
            kind: "message.send".into(),
            scope: scope.clone(),
            entity_id: Some(msg.clone()),
            payload: json!({"channel_id": channel, "text": "hi", "authors": []}),
            member_id: None,
            user_time: None,
        };
        let pin = |_n: u8| NewOp {
            kind: "message.pin".into(),
            scope: scope.clone(),
            entity_id: Some(msg.clone()),
            payload: json!({"message_id": msg}),
            member_id: None,
            user_time: None,
        };
        let pushed = |frames: &[Frame]| -> Vec<String> {
            frames
                .iter()
                .flat_map(|f| match f {
                    Frame::Push { ops, .. } => ops.iter().map(|o| o.id.clone()).collect::<Vec<_>>(),
                    _ => vec![],
                })
                .collect()
        };
        let batch_of = |frame: &Frame| -> (String, Vec<String>) {
            match frame {
                Frame::Push { batch, ops, .. } => (batch.clone(), ops.iter().map(|o| o.id.clone()).collect()),
                other => panic!("not a push: {other:?}"),
            }
        };

        // (A1) the outbox lists the dependent first, whatever put it there
        let mut tab = Replica::new("dev", 9);
        let (parent, _) = tab.create(send(1), &now(1000), [4; 10]).unwrap();
        let (dependent, _) = tab.create(pin(2), &now(2000), [5; 10]).unwrap();
        tab.store.local_order = vec![dependent.id.clone(), parent.id.clone()];
        assert_eq!(tab.store.local_order, vec![dependent.id.clone(), parent.id.clone()], "the order under test");
        tab.engine.state = ClientState::Live;
        let frames = tab.engine.pump(&tab.store);
        assert_eq!(pushed(&frames), vec![parent.id.clone()], "the parent goes, the dependent waits");
        let (batch, ids) = batch_of(&frames[0]);
        let acked = tab.engine.on_frame(&mut tab.store, ack(&batch, &ids, 400));
        let after: Vec<String> = pushed(&acked).into_iter().chain(pushed(&tab.engine.pump(&tab.store))).collect();
        assert_eq!(after, vec![dependent.id.clone()], "and the dependent once its parent is accepted");

        // (A2) a fresh tab holds the dependent, another tab's older parent is adopted after it
        let mut fresh = Replica::new("dev", 9);
        let (dependent, _) = fresh.create(pin(3), &now(2000), [6; 10]).unwrap();
        fresh.engine.state = ClientState::Live;
        let frames = fresh.adopt_local(vec![parent.clone()], 3000);
        assert_eq!(fresh.store.local_order, vec![dependent.id.clone(), parent.id.clone()], "appended, not sorted");
        assert_eq!(pushed(&frames), vec![parent.id.clone()], "the adopted parent goes before the dependent");
    }

    /// (B) HLC order is a clock question: a tab that absorbs an op mints its next one above it, even
    /// in the same millisecond and with a smaller node id, so the outbox order it shows around a
    /// merge is the order the ops were made in.
    #[test]
    fn a_tab_that_absorbed_an_op_mints_its_next_one_above_it() {
        let scope = format!("space:{}", crate::id::new_id(1, [8; 10]));
        let (channel, msg) = (crate::id::new_id(1, [2; 10]), crate::id::new_id(1, [3; 10]));
        let mut leader = Replica::new("dev", 9);
        let (parent, _) = leader
            .create(
                NewOp {
                    kind: "message.send".into(),
                    scope: scope.clone(),
                    entity_id: Some(msg.clone()),
                    payload: json!({"channel_id": channel, "text": "hi", "authors": []}),
                    member_id: None,
                    user_time: None,
                },
                &now(1000),
                [4; 10],
            )
            .unwrap();
        let mut follower = Replica::new("dev", 1);
        follower.absorb(vec![parent.clone()], vec![]);
        let (dependent, _) = follower
            .create(
                NewOp {
                    kind: "message.pin".into(),
                    scope: scope.clone(),
                    entity_id: Some(msg.clone()),
                    payload: json!({"message_id": msg}),
                    member_id: None,
                    user_time: None,
                },
                &now(1000),
                [5; 10],
            )
            .unwrap();
        assert!(dependent.hlc > parent.hlc, "absorbing must move this tab's clock above what it absorbed");
    }

    /// (B) a restore with no saved `hlc_last` still knows the clock of the ops it restored: a new op
    /// must not sort at or below a pending one, or a merge can put a dependent first again.
    #[test]
    fn a_restore_without_a_saved_clock_still_mints_above_its_pending_ops() {
        let scope = format!("space:{}", crate::id::new_id(1, [8; 10]));
        let (channel, msg) = (crate::id::new_id(1, [2; 10]), crate::id::new_id(1, [3; 10]));
        let mut leader = Replica::new("dev", 9);
        let (parent, _) = leader
            .create(
                NewOp {
                    kind: "message.send".into(),
                    scope: scope.clone(),
                    entity_id: Some(msg.clone()),
                    payload: json!({"channel_id": channel, "text": "hi", "authors": []}),
                    member_id: None,
                    user_time: None,
                },
                &now(1000),
                [4; 10],
            )
            .unwrap();
        let mut fresh = Replica::restore("dev", 1, None, vec![parent.clone()], None);
        let (dependent, _) = fresh
            .create(
                NewOp {
                    kind: "message.pin".into(),
                    scope: scope.clone(),
                    entity_id: Some(msg.clone()),
                    payload: json!({"message_id": msg}),
                    member_id: None,
                    user_time: None,
                },
                &now(1000),
                [6; 10],
            )
            .unwrap();
        assert!(dependent.hlc > parent.hlc, "the restored pending op is a clock floor");
    }

    fn ack(batch: &str, ids: &[String], from: i64) -> Frame {
        Frame::Ack {
            batch: batch.into(),
            results: ids
                .iter()
                .enumerate()
                .map(|(i, id)| crate::sync::AckResult {
                    id: id.clone(),
                    seq: Some(from + i as i64),
                    occurred_at: Some(from + i as i64),
                    received_at: Some(from + i as i64),
                    account_id: None,
                    device_id: None,
                    error: None,
                })
                .collect(),
        }
    }

    /// R2d2b r2: ops written as one unit (SYNC §6.5) each name the whole unit, go out in one batch,
    /// and a held unit is cancelled whole: cancelling one never leaves the rest to go alone.
    #[test]
    fn a_unit_is_stamped_sent_together_and_cancelled_whole() {
        let scope = format!("space:{}", crate::id::new_id(1, [1; 10]));
        let send = |n: u8| {
            (
                crate::id::new_id(9, [n; 10]),
                NewOp {
                    kind: "message.send".into(),
                    scope: scope.clone(),
                    entity_id: Some(crate::id::new_id(1, [n; 10])),
                    payload: json!({"channel_id": crate::id::new_id(1, [2; 10]), "text": "hi", "authors": []}),
                    member_id: None,
                    user_time: None,
                },
            )
        };
        let mut r = Replica::new("dev", 7);
        r.engine.state = ClientState::Live;
        let (ids, out) = r.create_unit_with(vec![send(10), send(11), send(12)], &now(1_000), Egress::Unsigned).unwrap();
        for id in &ids {
            assert_eq!(r.store.ops[id].unit, ids, "each op names the whole unit");
        }
        let pushes: Vec<(String, Vec<String>)> = out
            .into_iter()
            .filter_map(|o| match crate::sync::legacy(vec![o]).remove(0) {
                Frame::Push { batch, ops, .. } => Some((batch, ops.iter().map(|o| o.id.clone()).collect())),
                _ => None,
            })
            .collect();
        assert_eq!(pushes.iter().map(|(_, b)| b.clone()).collect::<Vec<_>>(), vec![ids.clone()]);
        let results = ids
            .iter()
            .map(|id| crate::sync::AckResult::later(id.clone(), "slow_mode", "wait".into(), 30_000))
            .collect();
        r.on_frame(Frame::Ack { batch: pushes[0].0.clone(), results }, 2_000);
        assert!(r.cancel_held(&ids[1]));
        assert_eq!(r.pending_count(), 0, "the whole unit is given up");
        assert!(ids.iter().all(|id| !r.store.ops.contains_key(id)));
        // a unit is small: more than MAX_UNIT ops is refused before anything is added
        let many = (0..=crate::sync::MAX_UNIT as u8).map(|n| send(20 + n)).collect();
        assert!(r.create_unit_with(many, &now(3_000), Egress::Unsigned).is_err());
        assert_eq!(r.pending_count(), 0);
        // and a stamp that does not name the op itself, or names it twice, is refused
        let (id, n) = send(90);
        let mut bad = r.new_local(id.clone(), n, &now(4_000)).unwrap();
        bad.unit = vec![crate::id::new_id(9, [91; 10]), crate::id::new_id(9, [92; 10])];
        assert!(crate::op::validate_new(&bad).is_err());
        bad.unit = vec![id.clone(), id.clone()];
        assert!(crate::op::validate_new(&bad).is_err());
        bad.unit = vec![id.clone(), crate::id::new_id(9, [91; 10])];
        assert!(crate::op::validate_new(&bad).is_ok());
    }

    /// Helium r2 H4: cancelling a held op gives up every companion still in the outbox, held or not
    /// (an older server may hold one op and answer another with a plain retry), so none is left
    /// naming an op that is gone.
    /// Astra d547 H3: a unit too heavy to send in one push is refused before anything is added,
    /// with a sentence the person can read.
    #[test]
    fn a_unit_too_heavy_to_send_is_refused_before_anything_is_added() {
        let scope = format!("account:{}", crate::id::new_id(1, [1; 10]));
        let name = "x".repeat(220 * 1024);
        let ops: Vec<(String, NewOp)> = (0..40u8)
            .map(|n| {
                (
                    crate::id::new_id(9, [n; 10]),
                    NewOp {
                        kind: "member.set".into(),
                        scope: scope.clone(),
                        entity_id: Some(crate::id::new_id(2, [n; 10])),
                        payload: json!({"name": name}),
                        member_id: None,
                        user_time: None,
                    },
                )
            })
            .collect();
        let mut r = Replica::new("dev", 7);
        r.engine.state = ClientState::Live;
        let err = r.create_unit_with(ops, &now(1_000), Egress::Unsigned).unwrap_err();
        assert_eq!(err.code(), "too_large");
        let text = err.to_string();
        assert!(text.starts_with("This change is too large") && text.ends_with('.'), "{text}");
        assert_eq!(r.pending_count(), 0);
        assert!(r.store.ops.is_empty(), "nothing was added");
    }

    #[test]
    fn cancelling_a_held_op_gives_up_its_unheld_companions() {
        let scope = format!("space:{}", crate::id::new_id(1, [1; 10]));
        let send = |n: u8| {
            (
                crate::id::new_id(9, [n; 10]),
                NewOp {
                    kind: "message.send".into(),
                    scope: scope.clone(),
                    entity_id: Some(crate::id::new_id(1, [n; 10])),
                    payload: json!({"channel_id": crate::id::new_id(1, [2; 10]), "text": "hi", "authors": []}),
                    member_id: None,
                    user_time: None,
                },
            )
        };
        let mut r = Replica::new("dev", 7);
        r.engine.state = ClientState::Live;
        let (ids, out) = r.create_unit_with(vec![send(10), send(11), send(12)], &now(1_000), Egress::Unsigned).unwrap();
        let batch = crate::sync::legacy(out)
            .into_iter()
            .find_map(|f| match f {
                Frame::Push { batch, .. } => Some(batch),
                _ => None,
            })
            .unwrap();
        let results = vec![
            crate::sync::AckResult::later(ids[0].clone(), "slow_mode", "wait".into(), 30_000),
            crate::sync::AckResult::err(ids[1].clone(), "busy", "again".into(), true),
            // an older server answers one by one: this one is refused already (Helium r3 #4)
            crate::sync::AckResult::err(ids[2].clone(), "forbidden", "no".into(), false),
        ];
        r.on_frame(Frame::Ack { batch, results }, 2_000);
        assert!(r.held().iter().any(|h| h.id == ids[0]) && r.held().iter().all(|h| h.id != ids[1]));
        assert!(r.store.rejected.contains_key(&ids[2]));
        assert!(r.cancel_held(&ids[0]));
        assert_eq!(r.pending_count(), 0, "the unheld companion went with it");
        assert!(r.store.rejected.is_empty(), "no sync issue is left for an op that is gone");
    }

    /// Slow mode (D-076): an op the server wants later is held, not rejected or re-sent at once;
    /// it goes out when its time comes, and a held op can be cancelled instead.
    #[test]
    fn a_held_op_waits_goes_out_later_or_is_cancelled() {
        let scope = format!("space:{}", crate::id::new_id(1, [1; 10]));
        let send = |text: &str, n: u8| NewOp {
            kind: "message.send".into(),
            scope: scope.clone(),
            entity_id: Some(crate::id::new_id(1, [n; 10])),
            payload: json!({"channel_id": crate::id::new_id(1, [2; 10]), "text": text, "authors": []}),
            member_id: None,
            user_time: None,
        };
        let mut r = Replica::new("dev", 7);
        r.engine.state = ClientState::Live;
        let pushed = |frames: &[Frame]| -> Vec<String> {
            frames
                .iter()
                .flat_map(|f| match f {
                    Frame::Push { ops, .. } => ops.iter().map(|o| o.id.clone()).collect(),
                    _ => vec![],
                })
                .collect()
        };
        let (a, f) = r.create(send("one", 10), &now(1_000), [1; 10]).unwrap();
        let (b, g) = r.create(send("two", 11), &now(1_001), [2; 10]).unwrap();
        // the server takes neither for now: both wait 30 s
        let later = |id: &str| crate::sync::AckResult::later(id.into(), "slow_mode", "wait 30 s".into(), 30_000);
        let mut out = Vec::new();
        for frame in f.into_iter().chain(g) {
            if let Frame::Push { batch, ops, .. } = frame {
                let results = ops.iter().map(|o| later(&o.id)).collect();
                out.extend(r.on_frame(Frame::Ack { batch, results }, 2_000));
            }
        }
        assert!(pushed(&out).is_empty(), "held ops aren't re-sent at once");
        assert_eq!(r.held().iter().map(|h| (h.id.clone(), h.until)).collect::<Vec<_>>().len(), 2);
        assert_eq!(r.pending_count(), 2, "still pending, not a sync issue");
        assert!(r.sync_issues().is_empty());
        assert!(pushed(&r.tick(31_999)).is_empty(), "not yet");
        // cancel one; the other goes out when its time comes
        assert!(r.cancel_held(&b.id));
        assert!(!r.cancel_held(&b.id));
        assert!(r.take_changes().removed.contains(&b.id));
        assert!(r.projection().row("message", b.entity().unwrap()).is_none_or(|m| !m.exists));
        assert_eq!(pushed(&r.tick(32_000)), vec![a.id.clone()]);
        assert!(r.held().is_empty());
    }

    /// CLIENTS.md §4.3: open from a snapshot — metadata, ops in slices, a local op created while
    /// opening — and go on from the snapshot without projecting; a stale one projects it all.
    #[test]
    fn opens_from_a_snapshot() {
        let scope = format!("account:{}", crate::id::new_id(1, [1; 10]));
        let member = |name: &str, n: u8| NewOp {
            kind: "member.create".into(),
            scope: scope.clone(),
            entity_id: Some(crate::id::new_id(1, [n; 10])),
            payload: json!({"name": name}),
            member_id: None,
            user_time: None,
        };
        let mut r = Replica::new("dev", 7);
        for n in 0..5u8 {
            r.create(member(&format!("M{n}"), n + 10), &now(1000 + i64::from(n)), [n; 10]).unwrap();
        }
        let snapshot = r.projection().canonical();
        let digest = r.projection_digest();
        let ch = r.take_changes();
        for stale in [false, true] {
            let mut o = Replica::begin("dev", 7, ch.meta.clone(), Some(ch.hlc_last));
            o.add_ops(ch.ops[..2].to_vec());
            o.add_ops(ch.ops[2..].to_vec());
            assert!(!o.index_step(2));
            o.create(member("June", 40), &now(2000), [9; 10]).unwrap();
            let snap = if stale {
                crate::projector::ProjectionDigest::new(crate::sync::Digest::of(["something else"]))
            } else {
                digest
            };
            assert_eq!(o.adopt(Some(snap)), !stale);
            let d = o.projection_delta();
            assert_eq!(d.full, stale);
            if !stale {
                assert_eq!(d.rows["member"].len(), 1, "only the op created while opening");
            }
            let whole = crate::model::project(o.store.visible()).canonical();
            assert_ne!(whole, snapshot);
            assert_eq!(o.projection().canonical(), whole);
        }
    }

    /// SYNC §7: a refused op is listed with its reason until dismissed, then gone for good.
    #[test]
    fn refused_ops_are_listed_until_dismissed() {
        let scope = format!("account:{}", crate::id::new_id(1, [1; 10]));
        let mut r = Replica::new("dev", 7);
        let new = NewOp {
            kind: "member.create".into(),
            scope,
            entity_id: Some(crate::id::new_id(1, [2; 10])),
            payload: json!({"name": "Kai"}),
            member_id: Some(crate::id::new_id(1, [4; 10])),
            user_time: None,
        };
        let (o, _) = r.create(new, &now(1000), [3; 10]).unwrap();
        r.take_changes();
        assert!(r.sync_issues().is_empty());
        assert_eq!(r.op_status(&o.id), "pending");
        r.store.reject(
            &o.id,
            crate::sync::AckError {
                code: "forbidden".into(),
                message: "no".into(),
                retry: false,
                retry_after_ms: None,
            },
        );
        let issues = r.sync_issues();
        assert_eq!(
            (issues.len(), issues[0].code.as_str(), issues[0].payload["name"].as_str()),
            (1, "forbidden", Some("Kai"))
        );
        assert_eq!(issues[0].member_id, o.member_id, "a retry keeps who wrote it");
        assert_eq!(r.op_status(&o.id), "refused");
        assert!(r.dismiss_issue(&o.id));
        assert_eq!(r.op_status(&o.id), "unknown");
        assert!(!r.dismiss_issue(&o.id));
        assert!(r.sync_issues().is_empty() && !r.store.ops.contains_key(&o.id));
        let ch = r.take_changes();
        assert!(ch.removed.contains(&o.id), "storage deletes it too");
    }

    #[test]
    fn op_status_follows_the_server_stamp() {
        let scope = format!("account:{}", crate::id::new_id(1, [1; 10]));
        let mut r = Replica::new("dev", 7);
        let new = NewOp {
            kind: "member.create".into(),
            scope,
            entity_id: Some(crate::id::new_id(1, [2; 10])),
            payload: json!({"name": "Kai"}),
            member_id: None,
            user_time: None,
        };
        let (o, _) = r.create(new, &now(1000), [3; 10]).unwrap();
        assert_eq!((r.op_status(&o.id), r.op_status("nope")), ("pending", "unknown"));
        r.store.ops.get_mut(&o.id).unwrap().set_local_seq(Some(9));
        assert_eq!(r.op_status(&o.id), "confirmed");
    }

    /// SYNC.md §7.3: after a reconcile, the files named by the restoring ops are listed so the
    /// device can upload them again.
    #[test]
    fn restoring_ops_list_their_blobs() {
        let space = format!("space:{}", crate::id::new_id(1, [1; 10]));
        let hash = "ab".repeat(32);
        let thumb = "cd".repeat(32);
        let mut r = Replica::new("dev", 7);
        let payloads = [
            json!({"blob_hash": hash, "thumb_blob_hash": thumb, "filename": "a.png", "mime": "image/png", "size": 3}),
            json!({"blob_hash": hash, "filename": "again.png", "mime": "image/png", "size": 3}),
            json!({"blob_hash": "not a hash", "filename": "b", "mime": "text/plain", "size": 1}),
        ];
        for (n, payload) in payloads.into_iter().enumerate() {
            let n = n as u8;
            let mut o = r
                .create(
                    NewOp {
                        kind: "attachment.create".into(),
                        scope: space.clone(),
                        entity_id: Some(crate::id::new_id(1, [n + 20; 10])),
                        payload,
                        member_id: None,
                        user_time: None,
                    },
                    &now(1000),
                    [n; 10],
                )
                .unwrap()
                .0;
            o.seq = Some(i64::from(n) + 1);
            r.store.put_remote(o);
        }
        assert!(r.restoring_blobs().is_empty(), "nothing is being restored");
        r.store.demote_for_restore(&space);
        assert_eq!(r.restoring_blobs(), vec![hash.clone(), thumb.clone()]);
        // an op still queued names its file too
        let queued = "ef".repeat(32);
        let payload = json!({"blob_hash": queued, "filename": "q.png", "mime": "image/png", "size": 3});
        let new = NewOp {
            kind: "attachment.create".into(),
            scope: space.clone(),
            entity_id: Some(crate::id::new_id(1, [30; 10])),
            payload,
            member_id: None,
            user_time: None,
        };
        r.create(new, &now(2000), [30; 10]).unwrap();
        assert_eq!(r.restoring_blobs(), vec![hash, thumb, queued]);
    }

    /// D-488: a receipt-bearing restore copy names its files too, even while the legacy queue
    /// (which only lists what may go as a bare op) leaves it out.
    #[test]
    fn receipt_bearing_restore_copies_list_their_blobs() {
        let space = format!("space:{}", crate::id::new_id(1, [1; 10]));
        let hash = "12".repeat(32);
        let mut r = Replica::new("dev", 7);
        let new = NewOp {
            kind: "attachment.create".into(),
            scope: space.clone(),
            entity_id: Some(crate::id::new_id(1, [20; 10])),
            payload: json!({"blob_hash": hash, "filename": "a.png", "mime": "image/png", "size": 3}),
            member_id: None,
            user_time: None,
        };
        let mut o = r.create(new, &now(1000), [2; 10]).unwrap().0;
        o.seq = Some(1);
        r.store.local_order.clear();
        r.store.ops.insert(o.id.clone(), crate::server_auth::test_record(o, false));
        r.store.demote_for_restore(&space);
        let none = crate::map::Set::new();
        assert!(r.store.pending(&none, usize::MAX, true).is_empty(), "the legacy queue leaves it out");
        assert_eq!(r.store.pending_records(true).count(), 1);
        assert_eq!(r.restoring_blobs(), vec![hash]);
    }

    #[test]
    fn syncs_against_the_reference_server() {
        let acct = crate::id::new_id(1, [9; 10]);
        let scope = format!("account:{acct}");
        let mut server = MemServer::new("t");
        server.grant(&acct, &scope);
        server.devices.insert("dev".into(), acct.clone());
        let mut r = Replica::new("dev", 1);
        let hello = r.connect(ClockReading { wall: 5000, mono: None, boot_id: None }, "tok");
        let mut inbox: Vec<Frame> = server.on_frame("dev", hello, 5000).into_iter().map(|(_, f)| f).collect();
        let (_, mut outbox) = r
            .create(
                NewOp {
                    kind: "member.create".into(),
                    scope: scope.clone(),
                    entity_id: Some(crate::id::new_id(1, [8; 10])),
                    payload: json!({"name": "June"}),
                    member_id: None,
                    user_time: None,
                },
                &now(5000),
                [5; 10],
            )
            .unwrap();
        for _ in 0..10 {
            for f in std::mem::take(&mut inbox) {
                outbox.extend(r.on_frame(f, 5000));
            }
            for f in std::mem::take(&mut outbox) {
                inbox.extend(server.on_frame("dev", f, 5000).into_iter().map(|(_, f)| f));
            }
        }
        assert_eq!(r.store.confirmed().count(), 1);
        assert_eq!(r.pending_count(), 0);
        let ch = r.take_changes();
        assert!(ch.ops[0].seq.is_some(), "persisted copy carries the server stamp");
        assert!(r.store.local_order.is_empty(), "compacted");
    }

    fn member(scope: &str, n: u8, name: &str) -> NewOp {
        NewOp {
            kind: "member.create".into(),
            scope: scope.into(),
            entity_id: Some(crate::id::new_id(1, [n; 10])),
            payload: json!({"name": name}),
            member_id: None,
            user_time: None,
        }
    }

    /// Run frames between a replica and the reference server until both are quiet.
    fn exchange(r: &mut Replica, server: &mut MemServer, mut outbox: Vec<Frame>) {
        let mut inbox: Vec<Frame> = Vec::new();
        for _ in 0..10 {
            for f in std::mem::take(&mut inbox) {
                outbox.extend(r.on_frame(f, 5000));
            }
            for f in std::mem::take(&mut outbox) {
                inbox.extend(server.on_frame("dev", f, 5000).into_iter().map(|(_, f)| f));
            }
        }
    }

    /// Two tabs of one browser share its store (SYNC §6.1, R29): whichever saves its metadata
    /// last doesn't list the other's new op, yet on the next open that op is sent all the same.
    #[test]
    fn an_op_the_saved_metadata_forgot_is_still_sent() {
        let acct = crate::id::new_id(1, [9; 10]);
        let scope = format!("account:{acct}");
        let mut one = Replica::new("dev", 1);
        let mut two = Replica::new("dev", 1);
        let (a, _) = one.create(member(&scope, 1, "from tab one"), &now(1000), [1; 10]).unwrap();
        let (b, _) = two.create(member(&scope, 2, "from tab two"), &now(1001), [2; 10]).unwrap();
        let (c1, c2) = (one.take_changes(), two.take_changes());
        // the store: both ops, and tab two's metadata (saved last), which knows only its own
        let ops: Vec<Op> = c1.ops.into_iter().chain(c2.ops).collect();
        let mut r = Replica::restore("dev", 1, c2.meta, ops, Some(c2.hlc_last));
        // merged by clock, not "listed first": the forgotten older op goes before the newer
        // listed one (P-5 of the review - a parent must never be sent after its dependent)
        assert_eq!(r.store.local_order, vec![a.id.clone(), b.id.clone()], "by clock");
        let mut server = MemServer::new("t");
        server.grant(&acct, &scope);
        server.devices.insert("dev".into(), acct.clone());
        let hello = r.connect(ClockReading { wall: 5000, mono: None, boot_id: None }, "tok");
        exchange(&mut r, &mut server, vec![hello]);
        assert_eq!(r.pending_count(), 0);
        assert_eq!(r.store.confirmed().count(), 2, "both reached the server");
    }

    /// The same-device handoff (another tab's ops, a pagehide journal replayed on rebuild) carries
    /// only ops this device authored and the server never stamped. A demoted copy keeps the
    /// server's stamps without its `seq`: a journal that still lists it must not turn it into a
    /// fresh write of this device (D-488 phase 2C).
    #[test]
    fn adopt_local_takes_only_unstamped_local_ops() {
        let acct = crate::id::new_id(1, [9; 10]);
        let scope = format!("account:{acct}");
        let mut author = Replica::new("dev", 1);
        let (fresh, _) = author.create(member(&scope, 4, "Ash"), &now(5000), [4; 10]).unwrap();
        let (sent, _) = author.create(member(&scope, 5, "Birch"), &now(5001), [5; 10]).unwrap();
        let mut demoted = sent.clone();
        demoted.account_id = Some(acct.clone());
        demoted.device_id = Some("dev".into());
        demoted.occurred_at = Some(5001);
        demoted.received_at = Some(5002);
        for only in ["account_id", "device_id", "occurred_at", "received_at"] {
            let mut one = sent.clone();
            match only {
                "account_id" => one.account_id = demoted.account_id.clone(),
                "device_id" => one.device_id = demoted.device_id.clone(),
                "occurred_at" => one.occurred_at = demoted.occurred_at,
                _ => one.received_at = demoted.received_at,
            }
            let mut leader = Replica::new("dev", 1);
            leader.adopt_local(vec![one], 5000);
            assert!(leader.store.ops.is_empty(), "{only} is a server stamp");
        }
        let mut leader = Replica::new("dev", 1);
        leader.adopt_local(vec![demoted.clone(), fresh.clone()], 5000);
        assert_eq!(leader.store.local_order, vec![fresh.id.clone()]);
        assert!(!leader.store.ops.contains_key(&demoted.id));
        assert_eq!(leader.pending_count(), 1);
    }

    /// The syncing tab takes another tab's ops, the other tab takes back the confirmed copies, and
    /// when the syncing tab goes away the other one carries on from what it saved.
    #[test]
    fn a_second_tab_hands_its_ops_over_and_takes_over_later() {
        let acct = crate::id::new_id(1, [9; 10]);
        let scope = format!("account:{acct}");
        let mut server = MemServer::new("t");
        server.grant(&acct, &scope);
        server.devices.insert("dev".into(), acct.clone());
        let (mut leader, mut follower) = (Replica::new("dev", 1), Replica::new("dev", 1));
        let hello = leader.connect(ClockReading { wall: 5000, mono: None, boot_id: None }, "tok");
        exchange(&mut leader, &mut server, vec![hello]);
        // the follower writes; the leader sends it
        let (o, _) = follower.create(member(&scope, 3, "Rin"), &now(5000), [3; 10]).unwrap();
        let handed = follower.take_changes();
        let out = leader.adopt_local(handed.ops.clone(), 5000);
        assert!(!out.is_empty(), "sent at once");
        assert!(leader.adopt_local(handed.ops.clone(), 5000).is_empty(), "twice is once");
        exchange(&mut leader, &mut server, out);
        assert_eq!(leader.store.confirmed().count(), 1);
        // the follower takes the leader's saved copies: confirmed, shown
        let saved = leader.take_changes();
        follower.absorb(saved.ops.clone(), saved.removed.clone());
        assert!(follower.store.ops[&o.id].seq.is_some());
        assert_eq!(follower.pending_count(), 0);
        assert_eq!(follower.projection().row("member", o.entity().unwrap()).unwrap().fields["name"], "Rin");
        // the leader writes something of its own, then its tab closes before the follower hears
        let (p, _) = leader.create(member(&scope, 4, "Mo"), &now(5001), [4; 10]).unwrap();
        let last = leader.take_changes();
        let mut store_ops = saved.ops;
        store_ops.extend(last.ops);
        // the follower takes over: built again from what is saved (r9 A), its clock past the saved one
        let mut follower = Replica::restore("dev", 1, last.meta, store_ops, Some(last.hlc_last));
        assert!(follower.clock.last >= last.hlc_last);
        let hello = follower.connect(ClockReading { wall: 5002, mono: None, boot_id: None }, "tok");
        exchange(&mut follower, &mut server, vec![hello]);
        assert_eq!(follower.pending_count(), 0);
        let on_server: Vec<&String> = server.log.iter().map(|o| &o.id).collect();
        assert_eq!(on_server.iter().filter(|id| **id == &o.id).count(), 1, "once");
        assert_eq!(on_server.iter().filter(|id| **id == &p.id).count(), 1, "the closed tab's op too");
    }

    /// Astra r6 finding 2: a tab taking over syncing in the middle of a reconcile. The leader saved
    /// the new epoch, its demoted copy of message M and M's place on the restoring list, then closed
    /// before M reached the server. The follower still held M confirmed (old epoch): `absorb` keeps
    /// a confirmed copy over a pending one (a stale broadcast must not undo a confirmation), so after
    /// r6's `reload_meta` M was on the restoring list with an old `seq` - in neither queue - and with the
    /// epoch already new, the next welcome does not reconcile again. M was never restored, and a
    /// fresh reaction went out at once against a server without M. The saved outbox is the truth on
    /// takeover: M goes first, flagged restore, and the reaction only after M's ack.
    #[test]
    fn takeover_replays_demoted_parent_before_fresh_reaction() {
        let space = format!("space:{}", crate::id::new_id(1, [8; 10]));
        let (channel, msg) = (crate::id::new_id(1, [2; 10]), crate::id::new_id(1, [3; 10]));
        let scopes = vec![space.clone()];
        let welcome = |epoch: &str, reconcile: bool| Frame::Welcome {
            server_time: 5000,
            epoch: epoch.into(),
            account_id: "a".into(),
            offset_ms: 0,
            scopes: scopes.clone(),
            max_seq: Default::default(),
            reconcile,
            core_min: String::new(),
            read_only: None,
            enabled_caps: Vec::new(),
        };
        let clock = ClockReading { wall: 5000, mono: None, boot_id: None };
        // both tabs hold M confirmed under the old epoch
        let mut leader = Replica::new("dev", 1);
        let (mut m, _) = leader
            .create(
                NewOp {
                    kind: "message.send".into(),
                    scope: space.clone(),
                    entity_id: Some(msg.clone()),
                    payload: json!({"channel_id": channel, "text": "hi", "authors": []}),
                    member_id: None,
                    user_time: None,
                },
                &now(1000),
                [4; 10],
            )
            .unwrap();
        m.seq = Some(7);
        m.account_id = Some("a".into());
        m.device_id = Some("dev".into());
        m.received_at = Some(1000);
        m.occurred_at = Some(1000);
        let mut follower = Replica::new("dev", 1);
        for r in [&mut leader, &mut follower] {
            r.store.put_remote(m.clone());
            r.store.compact();
            r.store.set_epoch("e1");
            r.store.set_scopes(&scopes);
        }
        leader.take_changes();
        follower.take_changes();

        // the leader reconciles with a restored server: M demoted and pushed, never answered
        leader.connect(clock.clone(), "tok");
        let out = leader.on_frame(welcome("e2", true), 5000);
        assert!(
            out.iter().any(|f| matches!(f, Frame::Push { restore: true, ops, .. } if ops[0].id == m.id)),
            "the leader pushed M's restore copy"
        );
        let saved = leader.take_changes();
        let saved_meta = saved.meta.clone().expect("the new epoch and restoring list are saved");
        assert_eq!(saved_meta.restoring.iter().collect::<Vec<_>>(), vec![m.id.as_str()]);

        // the leader's tab closes; the follower takes the restore over (D-469): a build from what the
        // leader saved, as a reload is
        let disk: Vec<Op> = leader.store.ops.values().map(Record::op).cloned().collect();
        let mut follower = take_over(follower, disk, saved_meta, saved.hlc_last);
        follower.connect(clock, "tok");
        let out = follower.on_frame(welcome("e2", false), 5001);
        let pushes: Vec<(bool, Vec<String>, String)> = out
            .iter()
            .filter_map(|f| match f {
                Frame::Push { batch, ops, restore } => {
                    Some((*restore, ops.iter().map(|o| o.id.clone()).collect(), batch.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            pushes.iter().map(|(r, ids, _)| (*r, ids.clone())).collect::<Vec<_>>(),
            vec![(true, vec![m.id.clone()])],
            "M goes first, flagged restore"
        );
        let batch = pushes[0].2.clone();

        // a fresh reaction on M waits for M's ack
        let (react, frames) = follower
            .create(
                NewOp {
                    kind: "reaction.add".into(),
                    scope: space.clone(),
                    entity_id: Some(crate::id::new_id(1, [9; 10])),
                    payload: json!({"target_type": "message", "target_id": msg, "emoji": "wave"}),
                    member_id: None,
                    user_time: None,
                },
                &now(5002),
                [6; 10],
            )
            .unwrap();
        assert!(frames.is_empty(), "the reaction waits while M is in flight: {frames:?}");
        let out = follower.on_frame(ack(&batch, std::slice::from_ref(&m.id), 1), 5003);
        let sent: Vec<String> = out
            .iter()
            .flat_map(|f| match f {
                Frame::Push { ops, restore: false, .. } => ops.iter().map(|o| o.id.clone()).collect(),
                _ => Vec::new(),
            })
            .collect();
        assert_eq!(sent, vec![react.id.clone()], "then the reaction");
    }

    /// What `web/src/lib/sync/client.ts` does when the lock comes to a tab that read the disk
    /// before it held the lock (r9 A, D-469): a takeover, with restore copies listed or not, builds
    /// the replica again from what is saved, as a reload does. Nothing of the old tab's memory is
    /// carried over: what it made is on the disk.
    fn take_over(follower: Replica, disk: Vec<Op>, meta: MemStore, hlc: crate::hlc::Hlc) -> Replica {
        drop(follower);
        Replica::restore("dev", 1, Some(meta), disk, Some(hlc))
    }

    /// Astra r7 finding 1, both starting states. The leader reconciles with a restored server and
    /// saves M demoted; the follower either starts after that save (M pending in its memory) or
    /// held M confirmed from before (it keeps its confirmed copy, as a broadcast must). The person
    /// cancels M in the leader, which saves the removal — with a tombstone, or as an older build did,
    /// leaving M on the saved restoring list — and closes before the follower hears of it. The
    /// follower never sends M again and never shows it: not on the next welcome, not after a
    /// repair, not in a second restore.
    #[test]
    fn a_takeover_never_meets_a_restore_copy() {
        #[derive(Clone, Copy, Debug)]
        enum Start {
            Pending,
            Confirmed,
        }
        for start in [Start::Pending, Start::Confirmed] {
            for legacy in [false, true] {
                let at = format!("{start:?}, legacy metadata {legacy}");
                let space = format!("space:{}", crate::id::new_id(1, [8; 10]));
                let channel = crate::id::new_id(1, [2; 10]);
                let scopes = vec![space.clone()];
                let welcome = |epoch: &str, reconcile: bool| Frame::Welcome {
                    server_time: 5000,
                    epoch: epoch.into(),
                    account_id: "a".into(),
                    offset_ms: 0,
                    scopes: scopes.clone(),
                    max_seq: Default::default(),
                    reconcile,
                    core_min: String::new(),
                    read_only: None,
                    enabled_caps: Vec::new(),
                };
                let clock = ClockReading { wall: 5000, mono: None, boot_id: None };
                let pushed = |frames: &[Frame]| -> Vec<String> {
                    frames
                        .iter()
                        .flat_map(|f| match f {
                            Frame::Push { ops, .. } => ops.iter().map(|o| o.id.clone()).collect(),
                            _ => vec![],
                        })
                        .collect()
                };
                let mut leader = Replica::new("dev", 1);
                let (mut m, _) = leader
                    .create(
                        NewOp {
                            kind: "message.send".into(),
                            scope: space.clone(),
                            entity_id: Some(crate::id::new_id(1, [3; 10])),
                            payload: json!({"channel_id": channel, "text": "hi", "authors": []}),
                            member_id: None,
                            user_time: None,
                        },
                        &now(1000),
                        [4; 10],
                    )
                    .unwrap();
                m.seq = Some(7);
                m.account_id = Some("a".into());
                m.device_id = Some("dev".into());
                m.received_at = Some(1000);
                m.occurred_at = Some(1000);
                leader.store.put_remote(m.clone());
                leader.store.compact();
                leader.store.set_epoch("e1");
                leader.store.set_scopes(&scopes);
                leader.take_changes();
                let mut follower = Replica::new("dev", 1);
                follower.store.put_remote(m.clone());
                follower.store.compact();
                follower.store.set_epoch("e1");
                follower.store.set_scopes(&scopes);
                follower.take_changes();
                // the leader reconciles: M demoted and pushed, and saved
                leader.connect(clock.clone(), "tok");
                let out = leader.on_frame(welcome("e2", true), 5000);
                let Some(Frame::Push { batch, restore: true, .. }) = out.into_iter().next() else {
                    panic!("{at}: M's restore copy goes out")
                };
                let demoted = leader.take_changes();
                match start {
                    // a tab opened now reads M pending and the saved restoring list
                    Start::Pending => {
                        let disk: Vec<Op> = leader.store.ops.values().map(Record::op).cloned().collect();
                        follower = Replica::restore("dev", 1, demoted.meta.clone(), disk, Some(demoted.hlc_last));
                        assert!(follower.store.unaccepted(&m.id), "{at}: the follower holds M pending");
                    }
                    Start::Confirmed => {
                        follower.absorb(demoted.ops.clone(), demoted.removed.clone());
                        assert!(follower.store.ops[&m.id].seq.is_some(), "{at}: the follower keeps M confirmed");
                    }
                }
                // held, then cancelled in the leader, which saves and closes
                let later = crate::sync::AckResult::later(m.id.clone(), "suspended", "wait".into(), 30_000);
                leader.on_frame(Frame::Ack { batch, results: vec![later] }, 5001);
                assert!(leader.cancel_held(&m.id), "{at}: cancelled");
                let saved = leader.take_changes();
                let mut meta = saved.meta.clone().expect("the outbox is saved");
                if legacy {
                    meta.restoring.push(m.id.clone());
                    meta.dropped.clear();
                }
                let disk: Vec<Op> = leader.store.ops.values().map(Record::op).cloned().collect();
                assert!(!disk.iter().any(|o| o.id == m.id), "{at}: M is not on disk");
                // a restore copy may be listed: the takeover goes ahead all the same (D-469)
                let mut tab = take_over(follower, disk, meta, saved.hlc_last);
                let gone = |tab: &Replica, when: &str| {
                    assert!(!tab.store.ops.contains_key(&m.id), "{at}: M is shown {when}");
                    assert_eq!(tab.pending_count(), 0, "{at}: nothing is on its way {when}");
                };
                gone(&tab, "after the takeover");
                tab.connect(clock.clone(), "tok");
                let out = tab.on_frame(welcome("e2", false), 5003);
                assert!(!pushed(&out).contains(&m.id), "{at}: the welcome sends M: {out:?}");
                // a repair of the scope
                let out = tab.on_frame(
                    Frame::Caught { scope: space.clone(), to: 0, digest: crate::sync::Digest::of(["x"]) },
                    5004,
                );
                assert!(out.iter().any(|f| matches!(f, Frame::Pull { after: 0, .. })), "{at}: a repair: {out:?}");
                let out = tab.on_frame(
                    Frame::Caught { scope: space.clone(), to: 0, digest: crate::sync::Digest::default() },
                    5005,
                );
                assert!(!pushed(&out).contains(&m.id), "{at}: the repair sends M");
                gone(&tab, "after a repair");
                assert!(!pushed(&tab.tick(60_000)).contains(&m.id), "{at}: a tick sends M");
                // a second restore of the server
                tab.disconnect();
                tab.connect(clock.clone(), "tok");
                let out = tab.on_frame(welcome("e3", true), 70_000);
                assert!(!pushed(&out).contains(&m.id), "{at}: the second restore sends M: {out:?}");
                gone(&tab, "after a second restore");
            }
        }
    }

    /// How the person gave up an op in [`takeover_does_not_replay_what_was_given_up`].
    #[derive(Clone, Copy, Debug)]
    enum GiveUp {
        /// a held restore copy, cancelled (D-076)
        Cancel,
        /// a refused restore copy, dismissed from *Sync issues*
        Dismiss,
        /// cancelled by a build that left the id on the saved restoring list, without a tombstone
        Legacy,
        /// a held new op made in the other tab, cancelled
        CancelNew,
    }

    /// Astra r6 finding 1: a tab taking over must not send what the person gave up in the tab that
    /// synced before it. Two tabs hold M; the leader restores it, the person cancels (or dismisses)
    /// it there, the leader saves the removal and closes before the follower hears of it. The
    /// follower takes over from what is on disk (no M) and the saved outbox, and the next welcome
    /// sends nothing: no M, flagged or not. Also with metadata saved by a build that left M's id on
    /// the restoring list, and for a new op the follower made and the leader cancelled.
    #[test]
    fn takeover_does_not_replay_what_was_given_up() {
        let failed: Vec<GiveUp> = [GiveUp::Cancel, GiveUp::Dismiss, GiveUp::Legacy, GiveUp::CancelNew]
            .into_iter()
            .filter(|how| std::panic::catch_unwind(|| takeover_after_giving_up(*how)).is_err())
            .collect();
        assert!(failed.is_empty(), "replayed after a takeover: {failed:?}");
    }

    fn takeover_after_giving_up(how: GiveUp) {
        let space = format!("space:{}", crate::id::new_id(1, [8; 10]));
        let channel = crate::id::new_id(1, [2; 10]);
        let scopes = vec![space.clone()];
        let welcome = |epoch: &str, reconcile: bool| Frame::Welcome {
            server_time: 5000,
            epoch: epoch.into(),
            account_id: "a".into(),
            offset_ms: 0,
            scopes: scopes.clone(),
            max_seq: Default::default(),
            reconcile,
            core_min: String::new(),
            read_only: None,
            enabled_caps: Vec::new(),
        };
        let clock = ClockReading { wall: 5000, mono: None, boot_id: None };
        let send = |n: u8| NewOp {
            kind: "message.send".into(),
            scope: space.clone(),
            entity_id: Some(crate::id::new_id(1, [n; 10])),
            payload: json!({"channel_id": channel, "text": "hi", "authors": []}),
            member_id: None,
            user_time: None,
        };
        let pushed = |frames: &[Frame]| -> Vec<String> {
            frames
                .iter()
                .flat_map(|f| match f {
                    Frame::Push { ops, .. } => ops.iter().map(|o| o.id.clone()).collect(),
                    _ => vec![],
                })
                .collect()
        };
        let mut leader = Replica::new("dev", 1);
        let mut follower = Replica::new("dev", 1);
        let given_up = if let GiveUp::CancelNew = how {
            for r in [&mut leader, &mut follower] {
                r.store.set_epoch("e1");
                r.store.set_scopes(&scopes);
            }
            leader.take_changes();
            leader.connect(clock.clone(), "tok");
            leader.on_frame(welcome("e1", false), 5000);
            // the follower writes F and hands it over; the server holds it; the person cancels
            let (f, _) = follower.create(send(5), &now(5000), [5; 10]).unwrap();
            let handed = follower.take_changes();
            let out = leader.adopt_local(handed.ops, 5000);
            let Some(Frame::Push { batch, .. }) = out.into_iter().next() else { panic!("F goes out") };
            let later = crate::sync::AckResult::later(f.id.clone(), "slow_mode", "wait".into(), 30_000);
            leader.on_frame(Frame::Ack { batch, results: vec![later] }, 5001);
            assert!(leader.cancel_held(&f.id));
            f.id
        } else {
            // both tabs hold M confirmed under the old epoch
            let (mut m, _) = leader.create(send(3), &now(1000), [4; 10]).unwrap();
            m.seq = Some(7);
            m.account_id = Some("a".into());
            m.device_id = Some("dev".into());
            m.received_at = Some(1000);
            m.occurred_at = Some(1000);
            for r in [&mut leader, &mut follower] {
                r.store.put_remote(m.clone());
                r.store.compact();
                r.store.set_epoch("e1");
                r.store.set_scopes(&scopes);
            }
            leader.take_changes();
            follower.take_changes();
            // the leader reconciles with a restored server and pushes M's restore copy
            leader.connect(clock.clone(), "tok");
            let out = leader.on_frame(welcome("e2", true), 5000);
            let Some(Frame::Push { batch, restore: true, .. }) = out.into_iter().next() else {
                panic!("M's restore copy goes out")
            };
            // the follower hears of the demotion (and keeps its confirmed copy, as a broadcast must)
            let demoted = leader.take_changes();
            follower.absorb(demoted.ops.clone(), demoted.removed.clone());
            let result = match how {
                GiveUp::Dismiss => crate::sync::AckResult::err(m.id.clone(), "forbidden", "no".into(), false),
                _ => crate::sync::AckResult::later(m.id.clone(), "suspended", "wait".into(), 30_000),
            };
            leader.on_frame(Frame::Ack { batch, results: vec![result] }, 5001);
            match how {
                GiveUp::Dismiss => assert!(leader.dismiss_issue(&m.id)),
                _ => assert!(leader.cancel_held(&m.id)),
            }
            m.id
        };
        // the leader saves the removal and closes before the follower hears of it
        let saved = leader.take_changes();
        assert!(saved.removed.contains(&given_up), "{how:?}: deleted from the device");
        let mut meta = saved.meta.clone().expect("the outbox is saved");
        if let GiveUp::Legacy = how {
            meta.restoring.push(given_up.clone());
            meta.dropped.clear();
        }
        // the disk holds no copy of it; the takeover, a restore copy listed or not (D-469), is a
        // fresh start from the disk
        let disk: Vec<Op> = leader.store.ops.values().map(Record::op).cloned().collect();
        let mut follower = take_over(follower, disk, meta, saved.hlc_last);
        assert_eq!(follower.pending_count(), 0, "{how:?}: nothing is on its way");
        follower.connect(clock, "tok");
        let out = follower.on_frame(welcome("e2", false), 5003);
        assert!(!pushed(&out).contains(&given_up), "{how:?}: the next welcome sends what was given up: {out:?}");
        assert!(pushed(&follower.tick(60_000)).is_empty(), "{how:?}: nor does a later tick");
    }

    /// A tab taking over reads the dismissed parents the last syncing tab saved.
    #[test]
    fn a_takeover_preserves_dismissed_parents() {
        let acct = crate::id::new_id(1, [70; 10]);
        let acct_scope = format!("account:{acct}");
        let space = crate::id::new_id(2, [71; 10]);
        let space_scope = format!("space:{space}");
        let msg_id = crate::id::new_id(3, [72; 10]);
        let now_in = |t| DeviceNow { now: t, tz_offset_min: 0, mono: None, boot_id: None };

        let mut leader = Replica::new("dev", 1);
        leader.on_frame(
            Frame::Welcome {
                server_time: 1000,
                epoch: "1".into(),
                account_id: acct.clone(),
                offset_ms: 0,
                scopes: vec![acct_scope, space_scope.clone()],
                max_seq: Default::default(),
                reconcile: false,
                core_min: String::new(),
                read_only: None,
                enabled_caps: Vec::new(),
            },
            1000,
        );
        let (send, batch_frames) = leader
            .create(
                NewOp {
                    kind: "message.send".into(),
                    scope: space_scope.clone(),
                    entity_id: Some(msg_id.clone()),
                    payload: serde_json::json!({"channel_id": crate::id::new_id(4, [73; 10]), "text": "denied"}),
                    member_id: None,
                    user_time: None,
                },
                &now_in(1001),
                [1; 10],
            )
            .unwrap();
        let batch = match &batch_frames[0] {
            Frame::Push { batch, .. } => batch.clone(),
            other => panic!("expected Push, got {other:?}"),
        };
        leader.on_frame(
            Frame::Ack {
                batch,
                results: vec![crate::sync::AckResult::err(send.id.clone(), "forbidden", "denied".into(), false)],
            },
            1002,
        );
        assert!(leader.dismiss_issue(&send.id));
        let changes = leader.take_changes();

        let mut follower = Replica::restore("dev", 1, changes.meta, Vec::<Op>::new(), Some(changes.hlc_last));
        let (edit, _) = follower
            .create(
                NewOp {
                    kind: "message.edit".into(),
                    scope: space_scope,
                    entity_id: Some(msg_id.clone()),
                    payload: serde_json::json!({"text": "orphan"}),
                    member_id: None,
                    user_time: None,
                },
                &now_in(1004),
                [2; 10],
            )
            .unwrap();
        assert_eq!(
            follower.store.parent_state(&edit.id),
            crate::sync::ParentState::Rejected,
            "the saved dismissed_parents are read, so a sibling edit sees Rejected"
        );
    }

    #[test]
    fn cancel_held_records_dismissed_parent_with_table_namespace() {
        let acct = crate::id::new_id(1, [80; 10]);
        let acct_scope = format!("account:{acct}");
        let space = crate::id::new_id(2, [81; 10]);
        let space_scope = format!("space:{space}");
        let general = crate::id::new_id(3, [82; 10]);
        let shared_id = crate::id::new_id(4, [83; 10]);
        let doomed_msg = crate::id::new_id(5, [84; 10]);
        let now_in = |t| DeviceNow { now: t, tz_offset_min: 0, mono: None, boot_id: None };

        let mut replica = Replica::new("dev", 1);
        replica.on_frame(
            Frame::Welcome {
                server_time: 1000,
                epoch: "1".into(),
                account_id: acct,
                offset_ms: 0,
                scopes: vec![acct_scope, space_scope.clone()],
                max_seq: Default::default(),
                reconcile: false,
                core_min: String::new(),
                read_only: None,
                enabled_caps: Vec::new(),
            },
            1000,
        );
        // Existing confirmed M1 sharing UUID `shared_id`, and pending/held creating T1 sharing `shared_id` + M2.
        let m1 = Op {
            id: crate::id::new_id(10, [85; 10]),
            kind: "message.send".into(),
            v: 1,
            scope: space_scope.clone(),
            entity_id: Some(shared_id.clone()),
            hlc: Hlc::new(900, 0, 1),
            device_at: 900,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload: serde_json::json!({"channel_id": general, "text": "confirmed"}),
            seq: Some(1),
            account_id: None,
            device_id: None,
            occurred_at: Some(900),
            received_at: Some(900),
            unit: Vec::new(),
        };
        replica.store.put_remote(m1);

        let (t1, frames1) = replica
            .create(
                NewOp {
                    kind: "channel.create".into(),
                    scope: space_scope.clone(),
                    entity_id: Some(shared_id.clone()),
                    payload: serde_json::json!({"space_id": space, "kind": "thread", "parent_message_id": shared_id}),
                    member_id: None,
                    user_time: None,
                },
                &now_in(1001),
                [3; 10],
            )
            .unwrap();
        let (m2, frames2) = replica
            .create(
                NewOp {
                    kind: "message.send".into(),
                    scope: space_scope.clone(),
                    entity_id: Some(doomed_msg.clone()),
                    payload: serde_json::json!({"channel_id": general, "text": "doomed"}),
                    member_id: None,
                    user_time: None,
                },
                &now_in(1002),
                [4; 10],
            )
            .unwrap();
        let hold = |replica: &mut Replica, id: &str, frames: Vec<Frame>| {
            let batch = match &frames[0] {
                Frame::Push { batch, .. } => batch.clone(),
                other => panic!("expected Push, got {other:?}"),
            };
            replica.on_frame(
                Frame::Ack {
                    batch,
                    results: vec![crate::sync::AckResult::later(
                        id.to_string(),
                        "slow_mode",
                        "Slow mode".into(),
                        30_000,
                    )],
                },
                1003,
            );
        };
        hold(&mut replica, &t1.id, frames1);
        hold(&mut replica, &m2.id, frames2);

        // Dependent ops added while parents are held.
        let (ch_set, _) = replica
            .create(
                NewOp {
                    kind: "channel.set".into(),
                    scope: space_scope.clone(),
                    entity_id: Some(shared_id.clone()),
                    payload: serde_json::json!({"name": "never sent"}),
                    member_id: None,
                    user_time: None,
                },
                &now_in(1004),
                [5; 10],
            )
            .unwrap();
        let (edit_doomed, _) = replica
            .create(
                NewOp {
                    kind: "message.edit".into(),
                    scope: space_scope.clone(),
                    entity_id: Some(doomed_msg),
                    payload: serde_json::json!({"text": "never sent"}),
                    member_id: None,
                    user_time: None,
                },
                &now_in(1005),
                [6; 10],
            )
            .unwrap();
        let (edit_m1, _) = replica
            .create(
                NewOp {
                    kind: "message.edit".into(),
                    scope: space_scope,
                    entity_id: Some(shared_id.clone()),
                    payload: serde_json::json!({"text": "valid"}),
                    member_id: None,
                    user_time: None,
                },
                &now_in(1006),
                [7; 10],
            )
            .unwrap();

        assert!(replica.cancel_held(&t1.id));
        assert!(replica.cancel_held(&m2.id));
        assert_eq!(
            replica.store.parent_state(&ch_set.id),
            crate::sync::ParentState::Rejected,
            "cancelling held T1 records (\"channel\", shared_id) so channel.set sees Rejected"
        );
        assert_eq!(
            replica.store.parent_state(&edit_doomed.id),
            crate::sync::ParentState::Rejected,
            "cancelling held M2 records (\"message\", doomed_msg) so edit sees Rejected"
        );
        assert_eq!(
            replica.store.parent_state(&edit_m1.id),
            crate::sync::ParentState::Confirmed,
            "cancelling held T1 on shared_id must NOT poison confirmed M1 sharing the same UUID"
        );
    }

    // ── r9: one builder of a tab's state from what is saved (SYNC §6.5) ─────────────────────────

    fn r9_welcome(scopes: &[String], epoch: &str, reconcile: bool) -> Frame {
        Frame::Welcome {
            server_time: 5000,
            epoch: epoch.into(),
            account_id: "a".into(),
            offset_ms: 0,
            scopes: scopes.to_vec(),
            max_seq: Default::default(),
            reconcile,
            core_min: String::new(),
            read_only: None,
            enabled_caps: Vec::new(),
        }
    }

    fn r9_clock() -> ClockReading {
        ClockReading { wall: 5000, mono: None, boot_id: None }
    }

    fn r9_pushed(frames: &[Frame]) -> Vec<String> {
        frames
            .iter()
            .flat_map(|f| match f {
                Frame::Push { ops, .. } => ops.iter().map(|o| o.id.clone()).collect::<Vec<_>>(),
                _ => vec![],
            })
            .collect()
    }

    fn r9_send(space: &str, n: u8) -> NewOp {
        NewOp {
            kind: "message.send".into(),
            scope: space.into(),
            entity_id: Some(crate::id::new_id(1, [n; 10])),
            payload: json!({"channel_id": crate::id::new_id(1, [2; 10]), "text": "hi", "authors": []}),
            member_id: None,
            user_time: None,
        }
    }

    fn r9_stamped(mut o: Op, seq: i64, account: &str) -> Op {
        o.seq = Some(seq);
        o.account_id = Some(account.into());
        o.device_id = Some("dev".into());
        o.received_at = Some(1000);
        o.occurred_at = Some(1000);
        o
    }

    fn r9_readable(tab: &mut Replica, o: &Op) -> bool {
        let entity = o.entity().unwrap().to_string();
        tab.projection().row("message", &entity).is_some_and(|m| m.exists) || !tab.revisions(&entity).is_empty()
    }

    /// The leader sends `o`, the server holds it (`code`, 30 s from `at`).
    fn r9_hold(leader: &mut Replica, frames: Vec<Frame>, id: &str, code: &str, at: i64) {
        let Some(Frame::Push { batch, .. }) = frames.into_iter().next() else { panic!("{id} goes out") };
        let later = crate::sync::AckResult::later(id.into(), code, "wait".into(), 30_000);
        leader.on_frame(Frame::Ack { batch, results: vec![later] }, at);
    }

    /// Astra r7 #3: the syncing tab heard the account lose a space, forgot it (confirmed history H, a
    /// demoted copy D) and saved, then closed before this tab heard the removal. Taking over must
    /// not keep the lost space readable: what is saved is the truth, and the scope list it names is
    /// the current one. The tab's own fresh write F in that space stays, to be refused with a reason.
    #[test]
    fn a_takeover_forgets_a_scope_the_last_syncing_tab_lost() {
        let account = format!("account:{}", crate::id::new_id(1, [60; 10]));
        let space = format!("space:{}", crate::id::new_id(1, [61; 10]));
        let scopes = vec![account.clone(), space.clone()];
        let mut leader = Replica::new("dev", 1);
        let h = r9_stamped(leader.create(r9_send(&space, 62), &now(1000), [1; 10]).unwrap().0, 7, "a");
        let d = r9_stamped(leader.create(r9_send(&space, 63), &now(1001), [2; 10]).unwrap().0, 8, "a");
        for o in [&h, &d] {
            leader.store.put_remote(o.clone());
        }
        leader.store.compact();
        leader.store.set_epoch("e1");
        leader.store.set_scopes(&scopes);
        let first = leader.take_changes();
        let mut follower = Replica::restore("dev", 1, first.meta.clone(), first.ops.clone(), Some(first.hlc_last));
        // the follower writes F in the space and hands it over
        let (f, _) = follower.create(r9_send(&space, 64), &now(2000), [3; 10]).unwrap();
        let handed = follower.take_changes();
        leader.adopt_local(handed.ops.clone(), 2000);
        // the leader reconciles (H and D demoted), then the account loses the space
        leader.connect(r9_clock(), "tok");
        leader.on_frame(r9_welcome(&scopes, "e2", true), 3000);
        leader.on_frame(Frame::Scope { add: vec![], remove: vec![space.clone()] }, 3001);
        let saved = leader.take_changes();
        assert!(saved.removed.contains(&h.id) && saved.removed.contains(&d.id), "the leader forgot the space");
        let disk: Vec<Op> = leader.store.ops.values().map(Record::op).cloned().collect();
        let mut tab = take_over(follower, disk, saved.meta.expect("saved"), saved.hlc_last);
        for (o, name) in [(&h, "H"), (&d, "D")] {
            assert!(!tab.store.ops.contains_key(&o.id), "{name} is held after the takeover");
            assert!(!r9_readable(&mut tab, o), "{name} is readable after the takeover");
        }
        assert!(tab.store.unaccepted(&f.id), "the tab's own fresh write stays on its way");
        tab.connect(r9_clock(), "tok");
        let out = tab.on_frame(r9_welcome(std::slice::from_ref(&account), "e2", false), 4000);
        assert!(r9_pushed(&out).contains(&f.id), "F goes, to be answered: {out:?}");
        for (o, name) in [(&h, "H"), (&d, "D")] {
            assert!(!tab.store.ops.contains_key(&o.id), "{name} is held after the welcome");
            assert!(!r9_readable(&mut tab, o), "{name} is readable after the welcome");
            assert!(!r9_pushed(&out).contains(&o.id), "{name} is sent");
        }
    }

    /// Astra r7 #7: this tab started from a saved cancellation of M (the tombstone is in its memory).
    /// Since then the server sent M (another device restored it), and the syncing tab saved that
    /// confirmed copy and cleared the tombstone. Taking over must keep the saved copy — an old
    /// tombstone in memory never deletes a newer saved copy — and a second restore of the server
    /// offers M exactly once.
    #[test]
    fn an_old_tombstone_never_deletes_a_newer_saved_copy() {
        let space = format!("space:{}", crate::id::new_id(1, [70; 10]));
        let scopes = vec![space.clone()];
        let mut leader = Replica::new("dev", 1);
        leader.connect(r9_clock(), "tok");
        leader.on_frame(r9_welcome(&scopes, "e1", false), 1000);
        let (m, frames) = leader.create(r9_send(&space, 71), &now(1000), [1; 10]).unwrap();
        r9_hold(&mut leader, frames, &m.id, "slow_mode", 1000);
        assert!(leader.cancel_held(&m.id));
        let cancelled = leader.take_changes();
        assert!(cancelled.meta.as_ref().is_some_and(|meta| meta.dropped.contains(&m.id)), "a saved tombstone");
        let disk: Vec<Op> = leader.store.ops.values().map(Record::op).cloned().collect();
        let follower = Replica::restore("dev", 1, cancelled.meta.clone(), disk, Some(cancelled.hlc_last));
        assert!(follower.store.dropped.contains(&m.id), "the follower started from the tombstone");
        // the server sends M: another device restored it
        let server_copy = r9_stamped(m.clone(), 9, "a");
        leader.on_frame(Frame::Ops { scope: space.clone(), ops: vec![server_copy], to: 9 }, 2000);
        let saved = leader.take_changes();
        let meta = saved.meta.expect("the tombstone's removal is saved");
        assert!(!meta.dropped.contains(&m.id));
        let disk: Vec<Op> = leader.store.ops.values().map(Record::op).cloned().collect();
        assert!(disk.iter().any(|o| o.id == m.id && o.seq == Some(9)), "M is saved confirmed");
        let mut tab = take_over(follower, disk, meta, saved.hlc_last);
        assert_eq!(tab.store.ops.get(&m.id).and_then(|o| o.seq), Some(9), "the saved copy is kept");
        assert!(!tab.take_changes().removed.contains(&m.id), "and not deleted from the disk");
        // a second restore of the server: M is offered, once
        tab.connect(r9_clock(), "tok");
        let mut sent = r9_pushed(&tab.on_frame(r9_welcome(&scopes, "e2", true), 3000));
        sent.extend(r9_pushed(&tab.tick(4000)));
        assert_eq!(sent.iter().filter(|id| **id == m.id).count(), 1, "M offered once: {sent:?}");
    }

    /// Astra r7 #9: the journal of the last page put an unstamped row of M back on the disk after the
    /// person cancelled M (its tombstone is saved). A cold start — the web's sliced open and the
    /// Android restore alike — applies the saved tombstones: M is not shown, not sent, and leaves
    /// the disk.
    #[test]
    fn a_cold_start_never_shows_or_sends_a_row_its_tombstone_names() {
        let space = format!("space:{}", crate::id::new_id(1, [80; 10]));
        let scopes = vec![space.clone()];
        let mut leader = Replica::new("dev", 1);
        leader.connect(r9_clock(), "tok");
        leader.on_frame(r9_welcome(&scopes, "e1", false), 1000);
        let (m, frames) = leader.create(r9_send(&space, 81), &now(1000), [1; 10]).unwrap();
        r9_hold(&mut leader, frames, &m.id, "slow_mode", 1000);
        assert!(leader.cancel_held(&m.id));
        let saved = leader.take_changes();
        let mut disk: Vec<Op> = leader.store.ops.values().map(Record::op).cloned().collect();
        disk.push(m.clone()); // the journal's copy
        for sliced in [true, false] {
            let mut tab = if sliced {
                let mut tab = Replica::begin("dev", 1, saved.meta.clone(), Some(saved.hlc_last));
                tab.add_ops(disk.clone());
                while !tab.index_step(100) {}
                tab.adopt(None);
                tab
            } else {
                Replica::restore("dev", 1, saved.meta.clone(), disk.clone(), Some(saved.hlc_last))
            };
            assert!(!tab.store.ops.contains_key(&m.id), "sliced {sliced}: M is held");
            assert!(!r9_readable(&mut tab, &m), "sliced {sliced}: M is shown");
            assert!(tab.take_changes().removed.contains(&m.id), "sliced {sliced}: M stays on the disk");
            tab.connect(r9_clock(), "tok");
            let out = tab.on_frame(r9_welcome(&scopes, "e1", false), 2000);
            assert!(!r9_pushed(&out).contains(&m.id), "sliced {sliced}: M is sent");
        }
    }

    /// The `message.delete` ops `frames` push, by the message they delete.
    fn d482_deletes(frames: &[Frame]) -> Vec<(String, String)> {
        frames
            .iter()
            .flat_map(|f| match f {
                Frame::Push { ops, .. } => ops
                    .iter()
                    .filter(|o| o.kind == "message.delete")
                    .map(|o| (o.id.clone(), o.entity_id.clone().unwrap_or_default()))
                    .collect::<Vec<_>>(),
                _ => vec![],
            })
            .collect()
    }

    /// D-482 (answers Q58): a tab that lost the lock sent held M in the very instant the new syncing
    /// tab cancelled it. The cancel is saved (the intent, with the tombstone); once the server's copy
    /// of M reaches the syncing tab, the cancel becomes one ordinary `message.delete` of M — in the
    /// same save that clears the intent, so a reload or a takeover between the cancel and the copy,
    /// or between the delete and its ack, sends exactly one delete. A copy heard again, a restore of
    /// the server, and a message the person did not cancel bring no other delete.
    #[test]
    fn a_cancel_that_raced_a_sent_copy_deletes_it_once() {
        let space = format!("space:{}", crate::id::new_id(1, [100; 10]));
        let scopes = vec![space.clone()];
        for reload in [None, Some("after the cancel"), Some("after the delete")] {
            let mut leader = Replica::new("dev", 1);
            leader.connect(r9_clock(), "tok");
            leader.on_frame(r9_welcome(&scopes, "e1", false), 1000);
            let (m, frames) = leader.create(r9_send(&space, 101), &now(1000), [1; 10]).unwrap();
            let (other, other_frames) = leader.create(r9_send(&space, 102), &now(1000), [2; 10]).unwrap();
            r9_hold(&mut leader, frames, &m.id, "slow_mode", 1000);
            r9_hold(&mut leader, other_frames, &other.id, "slow_mode", 1000);
            assert!(leader.cancel_held(&m.id), "{reload:?}: M cancelled");
            let mut saved = leader.take_changes();
            let mut disk: Vec<Op> = leader.store.ops.values().map(Record::op).cloned().collect();
            if reload == Some("after the cancel") {
                leader = Replica::restore("dev", 1, saved.meta.clone(), disk.clone(), Some(saved.hlc_last));
                leader.connect(r9_clock(), "tok");
                leader.on_frame(r9_welcome(&scopes, "e1", false), 1500);
            }
            // the server's copy of M (the other tab's send got there) and of the uncancelled other
            let copy = r9_stamped(m.clone(), 9, "a");
            let out = leader.on_frame(Frame::Ops { scope: space.clone(), ops: vec![copy.clone()], to: 9 }, 2000);
            let mut deletes = d482_deletes(&out);
            assert_eq!(
                deletes.iter().map(|(_, e)| e.as_str()).collect::<Vec<_>>(),
                vec![m.entity().unwrap()],
                "{reload:?}: one delete of M: {out:?}"
            );
            let entity = m.entity().unwrap().to_string();
            assert!(
                leader.projection().row("message", &entity).is_some_and(|r| r
                    .fields
                    .get("deleted_at")
                    .is_some_and(|v| !v.is_null())
                    || !r.exists),
                "{reload:?}: M is shown deleted"
            );
            saved = leader.take_changes();
            assert!(saved.ops.iter().any(|o| o.kind == "message.delete"), "{reload:?}: the delete is saved");
            assert!(
                saved.meta.as_ref().is_some_and(|meta| serde_json::to_value(meta).unwrap().get("cancelled").is_none()),
                "{reload:?}: the intent is gone with it"
            );
            disk = leader.store.ops.values().map(Record::op).cloned().collect();
            if reload == Some("after the delete") {
                leader = Replica::restore("dev", 1, saved.meta.clone(), disk.clone(), Some(saved.hlc_last));
                leader.connect(r9_clock(), "tok");
                deletes.extend(d482_deletes(&leader.on_frame(r9_welcome(&scopes, "e1", false), 2500)));
            }
            // the copy again, the other message's copy, time passing, a restore of the server
            let other_copy = r9_stamped(other.clone(), 10, "a");
            deletes.extend(d482_deletes(
                &leader
                    .on_frame(Frame::Ops { scope: space.clone(), ops: vec![copy.clone(), other_copy], to: 10 }, 3000),
            ));
            deletes.extend(d482_deletes(&leader.tick(60_000)));
            deletes.extend(d482_deletes(&leader.on_frame(r9_welcome(&scopes, "e2", true), 61_000)));
            deletes.extend(d482_deletes(&leader.tick(120_000)));
            let ids: crate::map::Set<&str> = deletes.iter().map(|(id, _)| id.as_str()).collect();
            assert_eq!(ids.len(), 1, "{reload:?}: one delete op, never a second: {deletes:?}");
            assert!(deletes.iter().all(|(_, e)| *e == entity), "{reload:?}: only M is deleted: {deletes:?}");
        }
    }

    /// Astra r7 #10: the server asked for M again in 30 s. The deadline is saved with the outbox: a
    /// tab taking over one second in, and a restart, send nothing early and M once when it is due.
    #[test]
    fn a_retry_deadline_survives_a_takeover_and_a_restart() {
        let space = format!("space:{}", crate::id::new_id(1, [90; 10]));
        let scopes = vec![space.clone()];
        let mut leader = Replica::new("dev", 1);
        leader.connect(r9_clock(), "tok");
        leader.on_frame(r9_welcome(&scopes, "e1", false), 1000);
        let (m, frames) = leader.create(r9_send(&space, 91), &now(1000), [1; 10]).unwrap();
        r9_hold(&mut leader, frames, &m.id, "slow_mode", 1000);
        assert_eq!(leader.held().first().map(|h| h.until), Some(31_000));
        let saved = leader.take_changes();
        let disk: Vec<Op> = leader.store.ops.values().map(Record::op).cloned().collect();
        for takeover in [true, false] {
            let mut tab = if takeover {
                take_over(Replica::new("dev", 1), disk.clone(), saved.meta.clone().expect("saved"), saved.hlc_last)
            } else {
                Replica::restore("dev", 1, saved.meta.clone(), disk.clone(), Some(saved.hlc_last))
            };
            assert_eq!(tab.held().first().map(|h| h.until), Some(31_000), "takeover {takeover}: the deadline");
            tab.connect(r9_clock(), "tok");
            let mut early = r9_pushed(&tab.on_frame(r9_welcome(&scopes, "e1", false), 2000));
            early.extend(r9_pushed(&tab.tick(30_999)));
            assert!(early.is_empty(), "takeover {takeover}: sent before its time: {early:?}");
            assert_eq!(r9_pushed(&tab.tick(31_000)), vec![m.id.clone()], "takeover {takeover}: then once");
        }
    }

    /// Astra r7 #6 (r9 C): hidden is not deleted. U, written by another account, was lost by the
    /// server's backup; this device restores it, and the server holds it (the account is suspended)
    /// through every catch-up. While it is held U is not readable here — not in the projection, not
    /// in its revisions — yet it stays on the device (D-467 rule 2), and once the server accepts it
    /// it is shown again. The device's own message O stays readable throughout.
    #[test]
    fn a_held_restore_copy_of_another_account_is_not_readable_until_confirmed() {
        let space = format!("space:{}", crate::id::new_id(1, [100; 10]));
        let scopes = vec![space.clone()];
        let mut tab = Replica::new("dev", 1);
        let u = r9_stamped(tab.create(r9_send(&space, 101), &now(1000), [1; 10]).unwrap().0, 5, "b");
        let o = r9_stamped(tab.create(r9_send(&space, 102), &now(1001), [2; 10]).unwrap().0, 6, "a");
        for op in [&u, &o] {
            tab.store.put_remote(op.clone());
        }
        tab.store.compact();
        tab.store.set_epoch("e1");
        tab.store.set_scopes(&scopes);
        tab.take_changes();
        assert!(r9_readable(&mut tab, &u) && r9_readable(&mut tab, &o));
        tab.connect(r9_clock(), "tok");
        let out = tab.on_frame(r9_welcome(&scopes, "e2", true), 2000);
        let batch = out
            .iter()
            .find_map(|f| match f {
                Frame::Push { batch, restore: true, .. } => Some(batch.clone()),
                _ => None,
            })
            .expect("the restore copies go out");
        let later = |id: &str| crate::sync::AckResult::later(id.into(), "suspended", "wait".into(), 30_000);
        let own = crate::sync::AckResult {
            id: o.id.clone(),
            seq: Some(1),
            occurred_at: Some(1000),
            received_at: Some(1000),
            account_id: Some("a".into()),
            device_id: Some("dev".into()),
            error: None,
        };
        tab.on_frame(Frame::Ack { batch, results: vec![later(&u.id), own] }, 2001);
        for n in 0..3 {
            tab.on_frame(
                Frame::Caught { scope: space.clone(), to: 1, digest: crate::sync::Digest::of([o.id.as_str()]) },
                2002 + n,
            );
        }
        assert!(!r9_readable(&mut tab, &u), "U is readable while held");
        assert!(r9_readable(&mut tab, &o), "the device's own O stays readable");
        assert!(tab.store.ops.contains_key(&u.id), "U stays on the device");
        assert!(!tab.take_changes().removed.contains(&u.id), "U is not deleted from the disk");
        // the server takes U after all: shown again
        let out = tab.tick(40_000);
        let Some(Frame::Push { batch, .. }) = out.into_iter().find(|f| matches!(f, Frame::Push { .. })) else {
            panic!("U goes again")
        };
        tab.on_frame(ack(&batch, std::slice::from_ref(&u.id), 2), 40_001);
        assert!(r9_readable(&mut tab, &u), "U is readable once confirmed");
    }

    /// Kimi r8–r10 finding 4: one device-side read rule ([`MemStore::shown`]). Another account's
    /// restore copy U that the server refuses for good is never confirmed: it must not reach the
    /// person through *Sync issues* (its text could be read and copied there) any more than through
    /// the projection or the revision list. This account's own refused copy O is listed, as before.
    /// U stays on the device (hidden is not deleted, D-468 C).
    #[test]
    fn a_refused_restore_copy_of_another_account_is_not_in_sync_issues() {
        let space = format!("space:{}", crate::id::new_id(1, [110; 10]));
        let scopes = vec![space.clone()];
        let mut tab = Replica::new("dev", 1);
        let mut u = r9_stamped(tab.create(r9_send(&space, 111), &now(1000), [1; 10]).unwrap().0, 5, "b");
        u.payload["text"] = json!("another account's words");
        let o = r9_stamped(tab.create(r9_send(&space, 112), &now(1001), [2; 10]).unwrap().0, 6, "a");
        for op in [&u, &o] {
            tab.store.put_remote(op.clone());
        }
        tab.store.compact();
        tab.store.set_epoch("e1");
        tab.store.set_scopes(&scopes);
        tab.take_changes();
        tab.connect(r9_clock(), "tok");
        let out = tab.on_frame(r9_welcome(&scopes, "e2", true), 2000);
        let batch = out
            .iter()
            .find_map(|f| match f {
                Frame::Push { batch, restore: true, .. } => Some(batch.clone()),
                _ => None,
            })
            .expect("the restore copies go out");
        let no = |id: &str| crate::sync::AckResult {
            id: id.into(),
            seq: None,
            occurred_at: None,
            received_at: None,
            account_id: None,
            device_id: None,
            error: Some(crate::sync::AckError {
                code: "forbidden".into(),
                message: "not yours to restore".into(),
                retry: false,
                retry_after_ms: None,
            }),
        };
        tab.on_frame(Frame::Ack { batch, results: vec![no(&u.id), no(&o.id)] }, 2001);
        let issues = tab.sync_issues();
        assert!(issues.iter().any(|i| i.id == o.id), "this account's own refusal is listed: {issues:?}");
        assert!(!issues.iter().any(|i| i.id == u.id), "another account's refused copy is not: {issues:?}");
        assert!(!serde_json::to_string(&issues).unwrap().contains("another account's words"));
        assert!(!r9_readable(&mut tab, &u), "nor readable anywhere else");
        assert_eq!(tab.op_status(&u.id), "unknown", "nor named in the Fixed list");
        assert!(tab.op_lines(&[u.id.clone(), o.id.clone()]).is_empty(), "nor is either something a remap did");
        assert!(tab.held().iter().all(|h| h.id != u.id || h.entity_id.is_none()));
        assert!(tab.store.ops.contains_key(&u.id), "U stays on the device");
        assert!(!tab.take_changes().removed.contains(&u.id), "U is not deleted from the disk");
    }

    // ── D-488 phase 2C item 3: awaiting the canonical record ───────────────────────────────────

    /// Another account's receipt-bearing copy F and this account's own server-device copy O (a
    /// legacy protected row without a receipt), confirmed, then demoted by a reconcile and pushed in
    /// one restore batch. Returns the tab, the batch and the two copies.
    fn d488_restoring(space: &str) -> (Replica, String, Op, Op) {
        let scopes = vec![space.to_string()];
        let mut tab = Replica::new("dev", 1);
        let foreign = r9_stamped(tab.create(r9_send(space, 121), &now(1000), [1; 10]).unwrap().0, 5, "b");
        let mut own = r9_stamped(tab.create(r9_send(space, 122), &now(1001), [2; 10]).unwrap().0, 6, "a");
        own.device_id = Some(crate::access::reference::SERVER_DEVICE.into());
        tab.store.ops.insert(foreign.id.clone(), crate::server_auth::test_record(foreign.clone(), false));
        tab.store.ops.insert(own.id.clone(), Record::Unsigned(own.clone()));
        tab.store.compact();
        tab.store.set_epoch("e1");
        tab.store.set_scopes(&scopes);
        tab.connect(r9_clock(), "tok");
        let out = tab.on_frame_records(r9_welcome(&scopes, "e2", true), 2000);
        let batch = out
            .iter()
            .find_map(|o| match o {
                crate::sync::Outgoing::Push(p) if p.restore => Some(p.batch.clone()),
                _ => None,
            })
            .expect("the restore copies go out");
        (tab, batch, foreign, own)
    }

    /// A stamp-only ack of `ids`, from seq `from`, with stamps of somebody else.
    fn d488_ack(batch: &str, ids: &[&str], from: i64) -> Frame {
        Frame::Ack {
            batch: batch.into(),
            results: ids
                .iter()
                .enumerate()
                .map(|(i, id)| crate::sync::AckResult {
                    id: id.to_string(),
                    seq: Some(from + i as i64),
                    occurred_at: Some(1),
                    received_at: Some(2),
                    account_id: Some("x".into()),
                    device_id: Some("y".into()),
                    error: None,
                })
                .collect(),
        }
    }

    fn d488_status(tab: &mut Replica, o: &Op) -> (bool, &'static str, [bool; 3]) {
        let reads = [Read::Content, Read::Issue, Read::Status].map(|read| tab.store.readable(&o.id, read).is_some());
        (r9_readable(tab, o), tab.op_status(&o.id), reads)
    }

    /// D-488 phase 2C: an awaiting copy keeps the read rule's pre-ack ceiling. Another account's
    /// copy F stays hidden from the projection, revisions, *Sync issues* and the status list, as
    /// it was while pending; this account's own copy O stays readable and reads "pending", not
    /// "confirmed". The marker is part of the snapshot key. The canonical delivery settles both.
    #[test]
    fn an_awaiting_copy_keeps_the_pre_ack_read_ceiling() {
        let space = format!("space:{}", crate::id::new_id(1, [120; 10]));
        let (mut tab, batch, foreign, own) = d488_restoring(&space);
        let hidden = (false, "unknown", [false; 3]);
        let pending = (true, "pending", [true, false, true]);
        assert_eq!(d488_status(&mut tab, &foreign), hidden);
        assert_eq!(d488_status(&mut tab, &own), pending);

        tab.on_frame_records(d488_ack(&batch, &[&foreign.id, &own.id], 30), 2001);
        assert!(tab.store.is_awaiting(&foreign.id) && tab.store.is_awaiting(&own.id));
        assert_eq!(tab.pending_count(), 0);
        assert_eq!(d488_status(&mut tab, &foreign), hidden, "the ack does not show F");
        assert_eq!(d488_status(&mut tab, &own), pending, "nor confirm O");
        let key = tab.shown_key();
        let mut unmarked = tab.store.clone_meta();
        unmarked.awaiting_canonical.clear();
        assert_ne!(unmarked.shown_key(), key, "a snapshot taken under another ceiling is stale");

        let mut f = foreign.clone();
        f.seq = Some(30);
        f.payload["text"] = json!("the server's words");
        let mut o = own.clone();
        o.seq = Some(31);
        tab.on_records(
            &space,
            vec![crate::server_auth::test_record(f.clone(), true), Record::Unsigned(o.clone())],
            31,
            2002,
        );
        assert!(tab.store.awaiting_canonical.is_empty());
        assert_eq!(d488_status(&mut tab, &f), (true, "confirmed", [true, false, true]));
        assert_eq!(d488_status(&mut tab, &o), (true, "confirmed", [true, false, true]));
    }

    /// The awaiting markers are saved with the outbox and checked when what is saved is read back:
    /// a restart keeps them (and the ceiling and the snapshot key); a marker of a row the disk does
    /// not hold, or of a row with no `seq`, goes — that row is a restore copy again; a lost scope
    /// takes rows and markers together.
    #[test]
    fn awaiting_markers_survive_a_restart_and_are_checked() {
        let space = format!("space:{}", crate::id::new_id(1, [130; 10]));
        let (mut tab, batch, foreign, own) = d488_restoring(&space);
        tab.on_frame_records(d488_ack(&batch, &[&foreign.id, &own.id], 30), 2001);
        let saved = tab.take_record_changes();
        let meta: MemStore =
            serde_json::from_str(&serde_json::to_string(saved.meta.as_ref().unwrap()).unwrap()).unwrap();
        let rows: Vec<Record> = saved
            .ops
            .iter()
            .map(|r| {
                crate::server_auth::parse_record(&serde_json::to_string(r).unwrap(), serde_json::from_str).unwrap()
            })
            .collect();
        assert_eq!(meta.awaiting_canonical, crate::map::Set::from([foreign.id.clone(), own.id.clone()]));

        let mut reopened = Replica::restore("dev", 1, Some(meta.clone()), rows.clone(), Some(saved.hlc_last));
        assert_eq!(reopened.store.awaiting_canonical, meta.awaiting_canonical);
        assert_eq!(reopened.shown_key(), tab.shown_key());
        assert_eq!(d488_status(&mut reopened, &foreign), (false, "unknown", [false; 3]));
        assert_eq!(reopened.pending_count(), 0);
        let again = reopened.take_record_changes();
        assert!(again.ops.is_empty() && again.removed.is_empty() && again.meta.is_none(), "nothing is saved again");

        // a dangling marker, and O's row saved without its seq
        let mut broken = meta.clone();
        broken.awaiting_canonical.insert("gone-op".into());
        let disk: Vec<Record> = rows
            .iter()
            .map(|r| {
                let mut r = r.clone();
                if r.id == own.id {
                    r.set_local_seq(None);
                }
                r
            })
            .collect();
        let mut reopened = Replica::restore("dev", 1, Some(broken), disk, Some(saved.hlc_last));
        assert_eq!(reopened.store.awaiting_canonical, crate::map::Set::from([foreign.id.clone()]));
        assert_eq!(reopened.store.restoring.iter().collect::<Vec<_>>(), vec![own.id.as_str()]);
        assert!(reopened.store.local_order.is_empty(), "a protected copy is never a fresh write");
        assert!(reopened.take_record_changes().meta.is_some(), "the checked markers are saved");

        // the account lost the space: rows and markers go together
        let mut lost = meta;
        lost.scopes = vec!["space:another".into()];
        let mut reopened = Replica::restore("dev", 1, Some(lost), rows, Some(saved.hlc_last));
        assert!(reopened.store.ops.is_empty() && reopened.store.awaiting_canonical.is_empty());
        let gone = reopened.take_record_changes();
        assert_eq!(gone.removed.len(), 2);
        assert!(gone.meta.unwrap().awaiting_canonical.is_empty());
    }

    /// A legacy protected copy (a server-device row without a receipt) whose restore marker was
    /// lost — or that an older build relisted as a fresh write — is a restore copy again when what
    /// is saved is read back, never a write of this device. An ordinary demoted copy and a local
    /// op keep the old rule: back in the outbox.
    #[test]
    fn a_protected_legacy_copy_that_lost_its_marker_is_a_restore_copy_again() {
        let space = format!("space:{}", crate::id::new_id(1, [140; 10]));
        let mut scratch = Replica::new("dev", 9);
        let mut server = r9_stamped(scratch.create(r9_send(&space, 141), &now(1000), [1; 10]).unwrap().0, 5, "a");
        server.device_id = Some(crate::access::reference::SERVER_DEVICE.into());
        server.seq = None;
        let mut ordinary = r9_stamped(scratch.create(r9_send(&space, 142), &now(1001), [2; 10]).unwrap().0, 6, "a");
        ordinary.seq = None;
        // a local op of a server-only kind is not protected: the server refuses it with a reason
        let mut follow = scratch.create(r9_send(&space, 143), &now(1002), [3; 10]).unwrap().0;
        follow.kind = "follow.request".into();
        let meta = MemStore {
            scopes: vec![space.clone()],
            local_order: vec![server.id.clone()],
            epoch: Some("e2".into()),
            ..Default::default()
        };
        let rows = vec![server.clone(), ordinary.clone(), follow.clone()];
        let r = Replica::restore("dev", 1, Some(meta), rows, None);
        assert_eq!(r.store.restoring.iter().collect::<Vec<_>>(), vec![server.id.as_str()]);
        assert_eq!(r.store.local_order, vec![ordinary.id.clone(), follow.id.clone()]);
    }

    // ── D-488 phase 2C item 4: same-id body and receipt changes ───────────────────────────────

    /// The words a search over the message rows of `tab`'s projection can find (what the web
    /// SearchIndex and Android's search cards index from the rows the deltas carry).
    fn d488_words(tab: &mut Replica) -> crate::map::Set<String> {
        let rows = tab.projection().rows.get("message").cloned().unwrap_or_default();
        rows.values()
            .filter(|m| m.exists)
            .flat_map(|m| crate::search::words(m.fields.get("text").and_then(Value::as_str).unwrap_or("")))
            .collect()
    }

    /// The text the next delta carries for message `entity`: `Some(None)` when it says "gone".
    fn d488_delta_text(tab: &mut Replica, entity: &str) -> Option<Option<String>> {
        let d = tab.projection_delta();
        assert!(!d.full);
        d.rows.get("message")?.get(entity).map(|row| {
            row.as_ref().filter(|m| m.exists).and_then(|m| m.fields.get("text")?.as_str().map(str::to_string))
        })
    }

    fn d488_matches_a_clean_rebuild(tab: &mut Replica) {
        let whole = crate::model::project(tab.store.visible()).canonical();
        assert_eq!(tab.projection().canonical(), whole, "the incremental view equals a clean rebuild");
    }

    /// r16 medium: a demoted protected unsigned row (this account's server-device copy, no receipt,
    /// no seq) whose restore marker the saved list lost, in a scope the saved list no longer names,
    /// is forgotten when opened, like a receipt-bearing one; before, it was neither confirmed nor
    /// evidenced, survived, and marker repair queued it for restore into a scope already lost. With
    /// the scope still named it is a restore copy again, as before.
    #[test]
    fn a_demoted_protected_row_of_a_scope_already_lost_is_not_restored() {
        let space = format!("space:{}", crate::id::new_id(1, [190; 10]));
        let other = format!("space:{}", crate::id::new_id(1, [191; 10]));
        let mut scratch = Replica::new("dev", 9);
        let mut own = r9_stamped(scratch.create(r9_send(&space, 192), &now(1000), [1; 10]).unwrap().0, 6, "a");
        own.device_id = Some(crate::access::reference::SERVER_DEVICE.into());
        own.seq = None;
        assert!(crate::sync::protected_record(&Record::Unsigned(own.clone())));
        let open = |scopes: &[String]| {
            let mut meta = MemStore::default();
            meta.set_scopes(scopes);
            meta.set_account("a");
            Replica::restore("dev", 1, Some(meta), vec![Record::Unsigned(own.clone())], None)
        };
        let lost = open(std::slice::from_ref(&other));
        assert!(!lost.store.ops.contains_key(&own.id));
        assert!(!lost.store.is_restoring(&own.id) && !lost.store.local_order.contains(&own.id));
        assert!(lost.store.removed.contains(&own.id), "it leaves the disk too");
        let kept = open(std::slice::from_ref(&space));
        assert!(kept.store.ops.contains_key(&own.id) && kept.store.is_restoring(&own.id));
    }

    /// r17 (Astra's re-check of 0f05949b): a saved dismissal of a demoted unsigned protected row, and
    /// a stale copy of that row on the disk, in a scope still granted. The copy's server stamps
    /// predate the person's decision: reopening keeps the dismissal and takes the row off the disk,
    /// never queues it for restore again. Only a confirmed copy (a `seq`) or a receipt retires it.
    #[test]
    fn reopening_keeps_the_dismissal_of_a_stale_unsigned_protected_copy() {
        let space = format!("space:{}", crate::id::new_id(1, [193; 10]));
        let mut scratch = Replica::new("dev", 9);
        let mut own = r9_stamped(scratch.create(r9_send(&space, 194), &now(1000), [1; 10]).unwrap().0, 6, "a");
        own.device_id = Some(crate::access::reference::SERVER_DEVICE.into());
        own.seq = None;
        assert!(crate::sync::protected_record(&Record::Unsigned(own.clone())));
        let open = |row: Op| {
            let mut meta = MemStore::default();
            meta.set_scopes(std::slice::from_ref(&space));
            meta.set_account("a");
            meta.dropped.insert(own.id.clone());
            Replica::restore("dev", 1, Some(meta), vec![Record::Unsigned(row)], None)
        };
        let r = open(own.clone());
        assert!(!r.store.ops.contains_key(&own.id), "the dismissed copy is not loaded");
        assert!(!r.store.is_restoring(&own.id) && !r.store.local_order.contains(&own.id), "nor queued again");
        assert!(r.store.dropped.contains(&own.id), "the dismissal stays");
        assert!(r.store.removed.contains(&own.id), "the stale copy leaves the disk");

        // a confirmed copy is newer than the dismissal: it retires it, as before
        let mut confirmed = own.clone();
        confirmed.seq = Some(6);
        let r = open(confirmed);
        assert!(r.store.ops.contains_key(&own.id) && !r.store.dropped.contains(&own.id));
    }

    /// r16 medium: a scope is lost (its row R leaves, a removal to save), then granted again and R
    /// delivered again, all before the host takes the changes. The packet puts R and does not delete
    /// it: both hosts delete after they put, so a removal left beside the upsert lost the row on disk
    /// while memory held it.
    #[test]
    fn a_later_upsert_cancels_an_undrained_removal_of_the_same_id() {
        let space = format!("space:{}", crate::id::new_id(1, [180; 10]));
        let mut scratch = Replica::new("dev", 9);
        let r = r9_stamped(scratch.create(r9_send(&space, 181), &now(1000), [1; 10]).unwrap().0, 5, "a");
        let mut tab = Replica::new("dev", 1);
        tab.store.set_scopes(std::slice::from_ref(&space));
        tab.on_records(&space, vec![Record::Unsigned(r.clone())], 5, 2000);
        tab.take_record_changes();

        tab.on_frame_records(Frame::Scope { add: vec![], remove: vec![space.clone()] }, 2001);
        assert!(!tab.store.ops.contains_key(&r.id) && tab.store.removed.contains(&r.id));
        tab.on_frame_records(Frame::Scope { add: vec![space.clone()], remove: vec![] }, 2002);
        tab.on_records(&space, vec![Record::Unsigned(r.clone())], 5, 2003);
        let changes = tab.take_record_changes();
        assert_eq!(changes.ops, vec![Record::Unsigned(r.clone())]);
        assert!(!changes.removed.contains(&r.id), "{:?}", changes.removed);

        // a removal after the upsert still wins, as before
        tab.on_frame_records(Frame::Scope { add: vec![], remove: vec![space.clone()] }, 2004);
        let changes = tab.take_record_changes();
        assert!(changes.ops.is_empty() && changes.removed.contains(&r.id));
    }

    /// r16 finding 5: account A's own awaiting copy O shows in the projection. A welcome then changes
    /// the saved account to B, the space still granted and no reconcile: O is another account's now.
    /// The incremental projection, its delta (and so a mounted search) hide it as a cold rebuild does;
    /// before, only ids still in the restore queue were touched, and O had left it.
    #[test]
    fn an_account_change_hides_a_newly_foreign_awaiting_copy_everywhere() {
        let space = format!("space:{}", crate::id::new_id(1, [170; 10]));
        let (mut tab, batch, foreign, own) = d488_restoring(&space);
        tab.on_frame_records(d488_ack(&batch, &[&foreign.id, &own.id], 30), 2001);
        assert!(tab.store.is_awaiting(&own.id) && !tab.store.is_restoring(&own.id));
        let entity = own.entity().unwrap().to_string();
        tab.projection_delta();
        assert!(r9_readable(&mut tab, &own));

        tab.disconnect();
        tab.connect(r9_clock(), "tok");
        let mut welcome = r9_welcome(std::slice::from_ref(&space), "e2", false);
        if let Frame::Welcome { account_id, .. } = &mut welcome {
            *account_id = "b".into();
        }
        tab.on_frame_records(welcome, 2002);
        assert!(tab.store.is_awaiting(&own.id));
        assert_eq!(d488_delta_text(&mut tab, &entity), Some(None), "the delta says O is gone");
        assert!(!tab.projection().row("message", &entity).is_some_and(|m| m.exists));
        d488_matches_a_clean_rebuild(&mut tab);
    }

    /// An awaiting copy's canonical record arrives under the same id, seq and stamps with another
    /// body. The projection, its delta (and so a mounted search), the snapshot digest and a cold
    /// open all see the new body; before, the projector compared stamps only and kept the old one.
    #[test]
    fn a_same_stamp_canonical_body_replaces_an_awaiting_copy_everywhere() {
        let space = format!("space:{}", crate::id::new_id(1, [150; 10]));
        let (mut tab, batch, foreign, own) = d488_restoring(&space);
        tab.on_frame_records(d488_ack(&batch, &[&foreign.id, &own.id], 30), 2001);
        assert!(tab.store.is_awaiting(&own.id));
        let entity = own.entity().unwrap().to_string();
        tab.projection_delta();
        assert!(d488_words(&mut tab).contains("hi"));
        let before = tab.projection_digest();
        let saved = tab.take_record_changes();

        // the canonical row: the seq the ack gave and the stamps the copy already held
        let mut canonical = tab.store.ops[&own.id].op().clone();
        assert_eq!(canonical.seq, Some(31));
        canonical.payload["text"] = json!("lunch with the server");
        tab.on_records(&space, vec![Record::Unsigned(canonical.clone())], 31, 2002);
        assert!(!tab.store.is_awaiting(&own.id));
        assert_eq!(tab.op_status(&own.id), "confirmed");
        assert_eq!(d488_delta_text(&mut tab, &entity), Some(Some("lunch with the server".into())));
        let words = d488_words(&mut tab);
        assert!(words.contains("lunch") && !words.contains("hi"), "{words:?}");
        d488_matches_a_clean_rebuild(&mut tab);
        let after = tab.projection_digest();
        assert_ne!(after, before, "the snapshot of the old body is stale");

        // a cold open from the disk: the old snapshot is not adopted, the new one is
        let changes = tab.take_record_changes();
        let mut rows: crate::map::Map<String, Record> = saved.ops.into_iter().map(|r| (r.id.clone(), r)).collect();
        rows.extend(changes.ops.into_iter().map(|r| (r.id.clone(), r)));
        let meta = changes.meta.or(saved.meta);
        for (snapshot, adopted) in [(before, false), (after, true)] {
            let mut reopened = Replica::begin("dev", 1, meta.clone(), Some(changes.hlc_last));
            reopened.add_ops(rows.values().cloned().collect());
            assert_eq!(reopened.adopt(Some(snapshot)), adopted);
            assert_eq!(reopened.projection_delta().full, !adopted);
            assert!(d488_words(&mut reopened).contains("lunch"));
            d488_matches_a_clean_rebuild(&mut reopened);
        }
    }

    /// A purge reaches a device as its tombstone under the same id, seq and stamps (a repair or a
    /// pull from zero re-delivers it). The message leaves the projection, the delta says "gone" (a
    /// mounted search drops its words) and a snapshot taken before the purge is not adopted.
    #[test]
    fn a_purge_under_the_same_id_and_stamp_leaves_projection_search_and_snapshot() {
        let space = format!("space:{}", crate::id::new_id(1, [160; 10]));
        let mut scratch = Replica::new("dev", 9);
        let mut send = r9_send(&space, 161);
        send.payload["text"] = json!("secret lunch plans");
        let original = r9_stamped(scratch.create(send, &now(1000), [1; 10]).unwrap().0, 5, "a");
        let entity = original.entity().unwrap().to_string();
        let mut tab = Replica::new("dev", 1);
        tab.store.set_scopes(std::slice::from_ref(&space));
        tab.on_records(&space, vec![Record::Unsigned(original.clone())], 5, 2000);
        tab.projection_delta();
        assert!(d488_words(&mut tab).contains("lunch"));
        let before = tab.projection_digest();
        let saved = tab.take_record_changes();

        let mut tombstone = original.clone();
        tombstone.payload = json!({"purged": true, "channel_id": original.payload["channel_id"].clone()});
        tab.on_records(&space, vec![Record::Unsigned(tombstone.clone())], 5, 2001);
        assert_eq!(d488_delta_text(&mut tab, &entity), Some(None), "the delta says the message is gone");
        assert!(d488_words(&mut tab).is_empty());
        assert!(!serde_json::to_string(&tab.revisions(&entity)).unwrap().contains("lunch"), "nor in its revisions");
        d488_matches_a_clean_rebuild(&mut tab);
        assert_ne!(tab.projection_digest(), before);
        let changes = tab.take_record_changes();
        assert_eq!(changes.ops, vec![Record::Unsigned(tombstone.clone())], "the tombstone is saved");

        let mut reopened = Replica::begin("dev", 1, changes.meta.or(saved.meta), Some(changes.hlc_last));
        reopened.add_ops(changes.ops);
        assert!(!reopened.adopt(Some(before)), "a snapshot that still shows the purged words is stale");
        assert!(reopened.projection_delta().full);
        assert!(d488_words(&mut reopened).is_empty());
    }

    /// Copies from another tab (`absorb`, through `take_copy`) are compared by representation: a
    /// body that differs only in a numeric tag or the float bits is taken and shown; a receipt-only
    /// change is taken and saved but costs the projection nothing; a proof-free copy still never
    /// replaces a receipt.
    #[test]
    fn take_copy_tells_numeric_tags_and_float_bits_from_a_receipt_only_change() {
        let scope = format!("account:{}", crate::id::new_id(1, [170; 10]));
        let mut scratch = Replica::new("dev", 9);
        let zoom = NewOp {
            kind: "pref.set".into(),
            scope: scope.clone(),
            entity_id: None,
            payload: json!({"key": "zoom", "value": 1}),
            member_id: None,
            user_time: None,
        };
        let base = r9_stamped(scratch.create(zoom, &now(1000), [1; 10]).unwrap().0, 5, "a");
        let with = |value: &str| {
            let mut o = base.clone();
            o.payload["value"] = serde_json::from_str(value).unwrap();
            o
        };
        let shown = |tab: &mut Replica| {
            let rows = &tab.projection().rows["pref"];
            serde_json::to_string(&rows.values().next().unwrap().fields["value"]).unwrap()
        };
        let mut tab = Replica::new("dev", 1);
        tab.absorb(vec![with("0.0")], vec![]);
        assert_eq!(shown(&mut tab), "0.0");
        tab.projection_delta();
        for value in ["-0.0", "0", "0.0", "1.0", "1", "18446744073709551615", "18446744073709551614"] {
            let digest = tab.projection_digest();
            tab.absorb(vec![with(value)], vec![]);
            assert_eq!(serde_json::to_string(&tab.store.ops[&base.id].op().payload["value"]).unwrap(), value);
            assert_eq!(shown(&mut tab), value, "the projection shows the copy held now");
            assert_eq!(tab.projection_delta().rows["pref"].len(), 1, "{value}: the row is in the delta");
            assert_ne!(tab.projection_digest(), digest, "{value}");
        }
        // the same copy again: nothing touched
        tab.absorb(vec![with("18446744073709551614")], vec![]);
        assert!(tab.store.take_touched().is_empty(), "an identical copy is not taken");

        // a receipt-only change: the row is held with its receipt, the projection does no work
        let body = with("18446744073709551614");
        let digest = tab.projection_digest();
        for refreshed in [false, true] {
            tab.absorb(vec![crate::server_auth::test_record(body.clone(), refreshed)], vec![]);
            assert_eq!(tab.store.ops[&base.id], crate::server_auth::test_record(body.clone(), refreshed));
            let d = tab.projection_delta();
            assert!(d.rows.is_empty() && !d.full, "a receipt-only change costs the projection nothing");
            assert_eq!(tab.projection_digest(), digest);
        }
        // a proof-free copy, even of another body, never replaces the receipt
        tab.absorb(vec![with("-0.0")], vec![]);
        assert!(tab.store.ops[&base.id].evidence().is_some());
        assert_eq!(shown(&mut tab), "18446744073709551614");
        // a receipt-bearing copy with another body is a body change
        tab.absorb(vec![crate::server_auth::test_record(with("-0.0"), true)], vec![]);
        assert_eq!(shown(&mut tab), "-0.0");
        d488_matches_a_clean_rebuild(&mut tab);
    }
}
