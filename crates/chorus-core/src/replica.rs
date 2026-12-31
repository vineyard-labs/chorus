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

pub mod held;
mod remap_batch;
mod turn_on;

/// An op the server asked for again later (slow mode, D-076): it goes out at `until` (device ms).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Held {
    /// The op.
    pub id: String,
    /// Message indicators use the kind independently of the retry deadline.
    pub kind: String,
    /// What it creates or changes (a message's id), for the UI to find it.
    pub entity_id: Option<String>,
    /// It answers a held change, or goes with an answer: a paused server puts it off again each minute, for as long
    /// as it is paused, so a closed phone doesn't wake for it.
    pub review: bool,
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
    /// The held change it answers, or goes with an answer to (its op id): the hosts show one card for each.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<String>,
}

/// The id of the `message.delete` a cancel of `sent` becomes (D-482): a UUIDv7 at the cancelled
/// op's own time, its random part derived from that op's id, so every tab and every rebuild that
/// makes it makes the same op (the server keeps one). `now` only when the id carries no time.
fn cancel_delete_id(sent: &str, now: i64) -> String {
    let ms = crate::id::id_time_ms(sent).unwrap_or(now.max(0) as u64);
    derived_id(ms, &format!("chorus/D-482/cancelled/{sent}"))
}

/// The id of an op core makes by itself (it has no randomness of its own): a UUIDv7 at `ms`, its random part
/// the hash of what it is for.
fn derived_id(ms: u64, what: &str) -> String {
    use sha2::{Digest as _, Sha256};
    let h = Sha256::digest(what.as_bytes());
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
    /// The account's held view ([`held::view`]), when held evidence is synced and holds anything
    /// out; recomputed in [`Replica::refresh`] when [`Replica::held_dirty`] says so.
    held_view: Option<held::View>,
    /// The held view must be recomputed: evidence was adopted, or an op it depends on changed.
    held_dirty: bool,
    /// The last [`Replica::held_answer`], and the pulling and pause flags then: until the held view
    /// is folded again. All it shows is of ops the view depends on ([`held::concerns`]), what the server made of a plan
    /// too.
    held_screen: Option<((bool, bool), String)>,
    /// The [`MemStore::restore_version`] whose files were asked for ([`Replica::restoring_blobs`]).
    blobs_asked: u64,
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
            held_view: None,
            held_dirty: false,
            held_screen: None,
            blobs_asked: 0,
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
        self.store.hide_lost(1);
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
            if crate::sync::server_stamped(&o) || !self.store.wants(&o) || self.store.holds(&o.id) {
                continue;
            }
            self.clock.observe(o.hlc, now.max(0) as u64);
            self.store.add_local(o);
        }
        self.engine.now = now;
        self.pump(egress)
    }

    /// Send what may go, but for a remap that was undone before it ever left
    /// ([`Replica::withdraw_undone`]).
    fn pump(&mut self, egress: Egress) -> Vec<Outgoing> {
        if self.engine.state == ClientState::Live {
            self.withdraw_undone();
        }
        self.engine.pump_with(&self.store, egress)
    }

    /// The copies of ops the syncing tab wrote (it saved them already), as whole records: what this
    /// tab shows catches up, and ops it evicted leave (SYNC §6.1). Nothing here is saved again.
    pub fn absorb<R: Into<Record>>(&mut self, ops: Vec<R>, removed: Vec<String>) {
        for o in ops {
            let mut o = o.into();
            // a confirmed copy never goes back to pending here: a broadcast is older than what
            // this tab may have heard since (a takeover does not come through here: it builds the
            // replica again from what is saved, [`Replica::restore`])
            if let Some(mine) = self.store.ops.get(&o.id)
                && mine.seq.is_some()
                && o.seq.is_none()
            {
                // but a change deleted for good is, whatever its seq
                if !self.store.erased_for_good(&o) {
                    continue;
                }
                o.set_local_seq(mine.seq);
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
            (Some(Record::WithEvidence(_)), Record::Unsigned(new)) if !self.store.erased_for_good(new) => return,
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
        self.store.put_row(o);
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
        let held_dirty = store.held_sync.is_some();
        Replica {
            engine,
            store,
            clock,
            projector: Projector::new(),
            indexing: None,
            held_view: None,
            held_dirty,
            held_screen: None,
            blobs_asked: 0,
        }
    }

    /// Persisted rows (a slice of them), each a whole record admitted against the saved metadata
    /// ([`MemStore::admit_saved`]: saved tombstones, the saved scope list). A copy this session
    /// already holds (made while opening) wins.
    pub fn add_ops<R: Into<Record>>(&mut self, ops: Vec<R>) {
        for o in ops {
            let o = o.into();
            if self.store.holds(&o.id) || !self.store.admit_saved(&o) {
                continue;
            }
            // A new op's HLC must be above everything this device already holds, or a merge can put
            // a dependent before its parent (SYNC §6.1): a missing or stale `hlc_last` does not
            // excuse the pending ops on the disk.
            self.clock.observe(o.hlc, o.hlc.pt);
            if self.store.restoring.contains(&o.id) {
                self.store.restore_version += 1;
            }
            self.store.put_row(o);
        }
    }

    /// Index up to `n` more ops; true when all are.
    pub fn index_step(&mut self, n: usize) -> bool {
        if self.indexing.is_none() {
            self.store.hide_lost(1);
            self.refresh_held();
        }
        let (ids, at) = self.indexing.get_or_insert_with(|| {
            let ids = self.store.visible().map(|o| o.id.clone()).collect();
            (ids, 0)
        });
        let end = at.saturating_add(n).min(ids.len());
        for id in &ids[*at..end] {
            if let Some(o) = shown_unheld(&self.store, self.held_view.as_ref(), id) {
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
        let mut fresh = self.store.take_touched();
        fresh.extend(self.refresh_held());
        let ok = self.projector.adopt(snapshot, &fresh);
        let (store, view) = (&self.store, self.held_view.as_ref());
        self.projector.sync_ids(fresh, |id| shown_unheld(store, view, id));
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

    /// How many of [`Replica::pending_count`] wait for a later time or another connection
    /// ([`ClientEngine::deferred_count`]): a background socket need not stay open for them.
    pub fn deferred_count(&self) -> usize {
        self.engine.deferred_count(&self.store)
    }

    /// Whether a background socket may close (D-467 rule 3): see [`ClientEngine::settled`]. The host also
    /// waits for the outbox to hold only what is deferred ([`Replica::deferred_count`]).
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
        let out = self.pump(egress);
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
        Ok((added, self.pump(egress)))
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
        Ok((ids, self.pump(egress)))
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
        match &frame {
            Frame::Ops { ops, .. } => self.observe_ops(ops.iter(), now),
            Frame::Welcome { epoch, enabled_caps, reconcile, account_id, .. } => {
                let wanted = held::wanted(&self.engine, enabled_caps);
                // the view of the account the evidence was of, before a new epoch forgets it
                self.refresh_held();
                let same = self.store.is_own_account(account_id);
                let view = self.held_view.as_ref().filter(|_| same);
                // another account's evidence is never this one's
                let dropped = !same && self.store.held_sync.take().is_some();
                let first = wanted && self.store.held_sync.is_none();
                if held::on_welcome(&mut self.store, wanted, epoch, *reconcile, view) || dropped {
                    self.held_changed();
                }
                if first {
                    self.keep_back_step1();
                }
                self.withdraw_undone();
                self.ask_turn_on(wanted);
            }
            Frame::HeldEvidence { .. } => {
                if held::on_chunk(&mut self.store, frame) {
                    self.held_changed();
                    if held::try_adopt(&mut self.store, &self.engine) {
                        self.held_changed();
                    }
                }
                return if self.settle_turn_on(now) { self.pump(egress) } else { Vec::new() };
            }
            _ => {}
        }
        self.engine.now = now;
        let out = self.engine.on_frame_with(&mut self.store, frame, egress);
        self.after_engine();
        self.finish_frame(out, now, egress)
    }

    /// After the engine took a frame: remember new restore copies (rule 1 of [`held`]), and adopt a
    /// staged snapshot the device now holds the ops of.
    fn after_engine(&mut self) {
        let noted = held::note_restore_copies(&mut self.store);
        if held::try_adopt(&mut self.store, &self.engine) || noted {
            self.held_changed();
        }
    }

    /// The held evidence changed: saved with the metadata, and the view is folded again.
    fn held_changed(&mut self) {
        self.store.meta_dirty = true;
        self.held_dirty = true;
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
        self.after_engine();
        self.finish_frame(out.into_iter().map(Outgoing::from).collect(), now, egress)
    }

    fn observe_ops<'a>(&mut self, ops: impl IntoIterator<Item = &'a Op>, now: i64) {
        for op in ops {
            self.clock.observe(op.hlc, now.max(0) as u64);
        }
    }

    fn finish_frame(&mut self, mut out: Vec<Outgoing>, now: i64, egress: Egress) -> Vec<Outgoing> {
        // only the syncing tab hears frames: it alone turns a raced cancel into a delete (D-482)
        let deleted = self.delete_cancelled_sends(now);
        let let_go = self.store.let_go_of_arrived();
        if self.settle_turn_on(now) || deleted || let_go {
            out.extend(self.pump(egress));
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
        let mut out = self.pump(egress);
        // a restore window that closed between frames (a held copy given up) is acted on here
        out.extend(self.engine.after_restore(&mut self.store).into_iter().map(Outgoing::from));
        self.after_engine();
        out
    }

    /// Ops waiting to be sent again (slow mode), with the device time they go out, soonest first.
    pub fn held(&self) -> Vec<Held> {
        let mut v: Vec<Held> = self
            .engine
            .held
            .iter()
            .map(|(id, until)| {
                let op = self.store.readable(id, Read::Status);
                Held {
                    id: id.clone(),
                    kind: op.map(|o| o.kind.clone()).unwrap_or_default(),
                    entity_id: op.and_then(|o| o.entity_id.clone()),
                    review: op.is_some_and(|o| held::change_of(&self.store, o).is_some()),
                    until: *until,
                }
            })
            .collect();
        crate::sort::by(&mut v, |a, b| (a.until, &a.id).cmp(&(b.until, &b.id)));
        v
    }

    fn drop_local_op(&mut self, id: &str) {
        if let Some(op) = self.store.ops.get(id)
            && let Some(dep) = crate::sync::created_dep(op)
        {
            // the one answer to "which entity did this op create" (D-443), so a refused or dismissed
            // upsert-only parent (`list.set`, or a rename of an existing row: a `set` counts as
            // creating there) marks its dependents `Rejected` like a refused send
            self.store.dismissed_parents.insert((dep.table.to_string(), dep.id));
        }
        self.withdraw_local_op(id);
    }

    /// [`Replica::drop_local_op`], but what names the entity it would have made still goes.
    fn withdraw_local_op(&mut self, id: &str) {
        self.store.give_up(id);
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
        let gone: Vec<String> =
            store.cancelled.iter().filter(|id| !store.dropped.contains(*id) && !store.holds(id)).cloned().collect();
        let due: Vec<Op> = store
            .cancelled
            .iter()
            .filter_map(|id| store.ops.get(id))
            .map(Record::op)
            .filter(|o| o.seq.is_some() && o.entity_id.is_some())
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
    /// a refused message can be copied), oldest first. A remap made before the update is one issue
    /// ([`Replica::keep_back_step1`]), and so is what the server could not make of a remap's plan.
    pub fn sync_issues(&self) -> Vec<SyncIssue> {
        let beside = self.store.kept_beside_remaps();
        let mut v: Vec<SyncIssue> = self
            .store
            .issues()
            .filter(|(o, _)| !beside.contains(&o.id))
            .map(|(o, e)| SyncIssue {
                id: o.id.clone(),
                kind: o.kind.clone(),
                scope: o.scope.clone(),
                entity_id: o.entity_id.clone(),
                member_id: o.member_id.clone(),
                payload: self.store.issue_payload(o, e),
                at: o.device_at,
                code: e.code.clone(),
                message: e.message.clone(),
                held: held::change_of(&self.store, o).map(String::from),
            })
            .collect();
        self.store.outcome_issues(&mut v);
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
        if !self.store.rejected.contains_key(id) {
            return self.store.see_outcomes(id);
        }
        for other in self.store.kept_with(id) {
            self.drop_local_op(&other);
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
    ///
    /// Asked after every `welcome` and `caught`: it answers once each time restore copies were added, which is
    /// not only at a reconcile. A chat that comes back (D-453) brings its own later, and an app closed before
    /// it had queued the files finds the copies in its saved outbox.
    pub fn restoring_blobs(&mut self) -> Vec<String> {
        let version = self.store.restore_version;
        if std::mem::replace(&mut self.blobs_asked, version) == version {
            return Vec::new();
        }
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
        let mut touched = self.store.take_touched();
        if self.store.held_sync.is_some() || self.held_view.is_some() {
            let store = &self.store;
            // an op of the account's held ledger changed, or one left the store
            if !self.held_dirty
                && touched.iter().any(|id| store.readable(id, Read::Status).is_none_or(|o| held::concerns(store, o)))
            {
                self.held_dirty = true;
            }
            touched.extend(self.refresh_held());
        }
        if self.projector.is_empty() {
            let view = self.held_view.as_ref();
            let store = &self.store;
            self.projector.sync(store.visible().filter(|o| !view.is_some_and(|v| v.overlay.hidden.contains(&o.id))));
            return;
        }
        let (store, view) = (&self.store, self.held_view.as_ref());
        self.projector.sync_ids(touched, |id| shown_unheld(store, view, id));
    }

    /// Fold the held view again if it may have changed ([`Replica::held_dirty`]), and tell the
    /// projector which replacements it selects. The ids whose being held out changed.
    fn refresh_held(&mut self) -> Vec<String> {
        if !std::mem::take(&mut self.held_dirty) {
            return Vec::new();
        }
        self.held_screen = None;
        let before = self.held_view.take().map(|v| v.overlay).unwrap_or_default();
        self.held_view = held::view(&self.store, &self.engine.device_id);
        let after = self.held_view.as_ref().map(|v| v.overlay.clone()).unwrap_or_default();
        // an account this device no longer syncs as keeps no held selection (step 4 review L5)
        for old in self.projector.held_accounts() {
            if self.store.account.as_deref() != Some(old.as_str()) {
                self.projector.set_selected(&old, Default::default(), false);
            }
        }
        if let Some(account) = self.store.account.clone() {
            // (a purged op is no held change, so it gives the account no front system either)
            let named = after.hidden.difference(&after.purged).any(|id| {
                self.store.shown(id).is_some_and(|o| {
                    o.scope.strip_prefix("account:") == Some(account.as_str())
                        && crate::front_history::is_named_kind(&o.kind)
                })
            });
            self.projector.set_selected(&account, after.selected.clone(), named);
        }
        before.hidden.difference(&after.hidden).chain(after.hidden.difference(&before.hidden)).cloned().collect()
    }

    /// The account's held view, up to date: what [`crate::api`] reads for held items and erasing,
    /// and the mask the on-demand front histories fold under.
    pub fn held_view(&mut self) -> Option<&held::View> {
        self.refresh();
        self.held_view.as_ref()
    }

    /// All the held-changes screens show ([`held::answer`]), as JSON. Without held evidence nothing is folded.
    pub(crate) fn held_answer(&mut self) -> String {
        let pulling = self.own_scope_pulling();
        let paused = self.engine.review_paused(&self.store);
        if self.store.held_sync.is_some() {
            self.refresh();
            if let Some((was, text)) = &self.held_screen
                && *was == (pulling, paused)
            {
                return text.clone();
            }
        }
        let view = self.held_view.as_ref().filter(|_| self.store.held_sync.is_some());
        let text = held::answer(&self.store, &self.engine.device_id, view, pulling, paused).to_string();
        self.held_screen = Some(((pulling, paused), text.clone()));
        text
    }

    /// [`Replica::held_view`] with the whole fold's erase answer in it ([`held::complete`]): what
    /// `canEraseHeld` reads. The one reader that folds every op of the account.
    pub fn held_view_for_erase(&mut self) -> Option<&held::View> {
        self.refresh();
        if let Some(v) = self.held_view.as_mut() {
            held::complete(&self.store, &self.engine.device_id, v);
        }
        self.held_view.as_ref()
    }

    /// Whether this device keeps or shows anything of held evidence: without it, no reader needs a
    /// held mask, and none folds a view (step 4 review L4: the cap-off path stays today's).
    pub fn has_held(&self) -> bool {
        self.store.held_sync.is_some() || self.held_view.is_some()
    }

    /// Whether the account scope this device syncs as is not caught up on a live connection: offline
    /// or not welcomed yet, or being pulled or repaired. Until its `caught`, the device may not hold
    /// what the server holds there (an operator's purge while it was away), so nothing is erasable.
    pub fn own_scope_pulling(&self) -> bool {
        self.engine.state != ClientState::Live
            || self.store.account.as_ref().is_some_and(|a| self.engine.is_pulling(&format!("account:{a}")))
    }

    /// What changed in [`Replica::projection`] since the last call (`full` the first time).
    pub fn projection_delta(&mut self) -> Delta {
        self.refresh();
        self.projector.take_delta()
    }
}

/// The op `id` as the projection shows it: [`MemStore::shown`], unless the held view holds it out.
fn shown_unheld<'a>(store: &'a MemStore, view: Option<&held::View>, id: &str) -> Option<&'a Op> {
    store.shown(id).filter(|_| !view.is_some_and(|v| v.overlay.hidden.contains(id)))
}

impl MemStore {
    /// The store without its ops (what `Changes::meta` carries).
    pub fn clone_meta(&self) -> MemStore {
        MemStore {
            epoch: self.epoch.clone(),
            cursors: self.cursors.clone(),
            scopes: self.scopes.clone(),
            ops: Default::default(),
            access: self.access.clone(),
            kept: Default::default(),
            lost: Default::default(),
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
            held_sync: self.held_sync.clone(),
            outcomes_seen: self.outcomes_seen.clone(),
            planned: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests;
