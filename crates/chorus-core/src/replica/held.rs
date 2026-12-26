//! Held evidence on the account's own devices (IDENTITY §8.3, I2a2a step 4).
//!
//! A device that states `ident3` to a release that enables it is sent its account's held evidence
//! ([`crate::identity::held_wire`]): after each Welcome, before the account scope's `caught`, and
//! ahead of every live batch that moves the ledger. The device keeps it in [`HeldSync`] (saved with
//! the store's metadata), **stages** a snapshot until it holds the account scope up to the seq the
//! snapshot covers, then **adopts** it and folds its own log with the one shared fold
//! ([`held::restore_evidence`]). What the fold holds out leaves the projection like a refused op
//! ([`View::hidden`]); replacements it selects go into the front-system fold ([`View::selected`]).
//!
//! The rules, so that no held switch shows and no op is lost:
//! - evidence of another epoch, another account, or a broken chunk run is dropped, never folded;
//! - **rule 1** ([`kept_out`]): until an adopted snapshot covers it, a ledger-moving op of the
//!   account is kept out of the view (never out of the store) unless it is a genuine local write of
//!   this device. A restore copy never is, also after its ack ([`HeldSync::restored`]). Which ops
//!   this concerns, the newest snapshot's turn-on decides; before any snapshot, all of them (when
//!   unsure, hide); with held review never on, none. It ends when a snapshot covering the op is
//!   adopted, when the op leaves the store, or when held sync ends (a Welcome without `ident3`, or
//!   of another account). The server sends a covering snapshot after every Welcome, before every
//!   own scope's `caught` and ahead of every live batch that moves the ledger, so it lasts at most
//!   until the catch-up ends, or until the device reconnects;
//! - a new epoch or a reconcile forgets the adopted snapshot, and keeps what it held out
//!   ([`HeldSync::stale`]) until a snapshot of the new epoch is adopted **and** no restore copy of a
//!   ledger-moving op is still on its way or above what that snapshot covers;
//! - evidence the device's log cannot bind (an op it lacks) folds fail-closed, as the server folds a
//!   quarantined account;
//! - **what the server purged** ([`Snapshot::erased`], [`Snapshot::purged`]) is folded as the server
//!   folds it, a tombstone ([`Snapshot::tombstone`]), and is out of the view: with its item gone from
//!   the evidence, a held change an operator purged would otherwise show as applied. An op deleted
//!   for good loses its content on this device once the evidence is adopted
//!   ([`MemStore::drop_erased`]); of any other the device keeps its copy (D-463);
//! - without `ident3` on both sides there is no [`HeldSync`] at all: frames, saved data and every
//!   fold are exactly as before.

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::identity::held::{self, Evidence, Ledger, Outcome, Reason};
use crate::identity::held_wire::{self, Assembly, Snapshot};
use crate::identity::lineage::{self, Lineage, Reading, Remap};
use crate::map::Set as BTreeSet;
use crate::op::Op;
use crate::sync::{CAP_IDENT3, ClientEngine, ClientStore, Frame, MemStore, Read};

/// What a device keeps of its account's held evidence.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldSync {
    /// The server epoch of the snapshots below (the last Welcome's).
    pub epoch: String,
    /// The snapshot the device folds with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted: Option<Snapshot>,
    /// A newer snapshot, staged until the device holds the account scope up to its `covered`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<Snapshot>,
    /// What the device held out before a new epoch: kept out until a snapshot of it is adopted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<Overlay>,
    /// Own ledger-moving ops that came back as restore copies (rule 1): never a genuine local
    /// write of this device, also after their ack, until an adopted snapshot covers them.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub restored: BTreeSet<String>,
    /// Chunks of a snapshot still arriving (not saved: the server sends whole ones again).
    #[serde(skip)]
    pub assembling: Option<Assembly>,
}

impl HeldSync {
    /// Whether the adopted evidence says `o` was deleted for good.
    pub(crate) fn erases(&self, o: &Op) -> bool {
        self.adopted.as_ref().is_some_and(|s| s.erases(o))
    }

    /// The ops the evidence says are purged on the server, for good or by an operator: they are out of
    /// the view as if they were not in the log. Until evidence of a new epoch is adopted, the last one's too: what
    /// that held out still is ([`HeldSync::stale`]).
    fn purged_there(&self) -> BTreeSet<String> {
        let last = self.stale.iter().filter(|_| self.adopted.is_none()).flat_map(|s| &s.purged);
        let newest = [&self.adopted, &self.staged].into_iter().flatten();
        newest.flat_map(|s| s.purged.iter().chain(&s.erased)).chain(last).cloned().collect()
    }
}

/// The ops a device's projection leaves out, and the replacements it takes in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overlay {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub selected: BTreeSet<String>,
    /// Which of the ops left out are purged on the server ([`HeldSync::purged_there`]): no held changes.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub purged: BTreeSet<String>,
}

impl Overlay {
    pub fn is_empty(&self) -> bool {
        self.hidden.is_empty() && self.selected.is_empty()
    }
}

/// The device's held answer, recomputed when its own ledger-moving ops or its evidence change.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub overlay: Overlay,
    /// The fold of the adopted snapshot; `None` while none is (a new epoch, or never sent).
    pub ledger: Option<Ledger>,
    /// Ops held out only until the server has them again (restore copies), or until a snapshot of
    /// a new epoch is adopted: while any is, nothing may be erased.
    pub settling: bool,
    /// The ops of held items that never applied, from the whole fold: `None` until asked
    /// ([`complete`]), since an ordinary change folds only the frontier (step 4 review M4).
    pub never_applied: Option<BTreeSet<String>>,
}

/// Whether this device reads held evidence on this connection: it said `ident3` and so did the
/// server's Welcome.
pub fn wanted(engine: &ClientEngine, enabled_caps: &[String]) -> bool {
    engine.caps.iter().any(|c| c == CAP_IDENT3) && enabled_caps.iter().any(|c| c == CAP_IDENT3)
}

/// The account scope this device syncs as.
pub(super) fn own_scope(store: &MemStore) -> Option<String> {
    store.account.as_ref().map(|a| format!("account:{a}"))
}

/// A Welcome, before the engine takes it: start, keep, or end held sync. True when anything changed.
pub fn on_welcome(store: &mut MemStore, wanted: bool, epoch: &str, reconcile: bool, view: Option<&View>) -> bool {
    if !wanted {
        return store.held_sync.take().is_some();
    }
    let hs = store.held_sync.get_or_insert_with(Default::default);
    if hs.epoch == epoch && !reconcile {
        hs.assembling = None;
        return false;
    }
    // seqs of another epoch mean nothing: fold nothing with that evidence, and keep out what was
    if hs.stale.is_none() {
        hs.stale = view.map(|v| v.overlay.clone()).filter(|o| !o.is_empty());
    }
    hs.epoch = epoch.to_string();
    hs.adopted = None;
    hs.staged = None;
    hs.assembling = None;
    true
}

/// A chunk of held evidence: staged once whole, if it is this epoch's and this account's. True when
/// a snapshot was staged.
pub fn on_chunk(store: &mut MemStore, frame: Frame) -> bool {
    let Some(hs) = store.held_sync.as_mut() else { return false };
    let advanced = match &frame {
        // a head-only advance moves the newest snapshot's head; on other lists it is dropped
        Frame::HeldEvidence { base: Some(_), .. } => {
            hs.assembling = None;
            let Some(snap) = hs.staged.as_ref().or(hs.adopted.as_ref()).and_then(|b| held_wire::advance(b, &frame))
            else {
                return false;
            };
            Some(snap)
        }
        _ => None,
    };
    let assembled = match advanced {
        Some(snap) => Some(snap),
        None => held_wire::assemble(&mut hs.assembling, frame),
    };
    let Some(snap) = assembled else { return false };
    if snap.epoch != hs.epoch {
        return false;
    }
    // Within an epoch the covered seq only grows, and the server's two ways to send evidence (the
    // socket's slot, a catch-up's tail) are not ordered against each other: an older snapshot can
    // land last. Taking it would hide what only the newer one covers until the next evidence.
    if hs.staged.as_ref().or(hs.adopted.as_ref()).is_some_and(|newest| snap.covered < newest.covered) {
        return false;
    }
    let own = store.is_own_account(&snap.account_id);
    let hs = store.held_sync.as_mut().expect("checked above");
    if own {
        hs.staged = Some(snap);
    }
    own
}

/// Adopt the staged snapshot once the device holds the account scope up to what it covers: its
/// cursor reached it, or (live, nothing being pulled) an op at least as high is here **and every op
/// the snapshot names**. The highest seq alone says little (an own op's ack may overtake what other
/// devices wrote below it), and evidence naming an op the log lacks can't be folded: adopted, what
/// it holds would show ([`closed`]). Then forget the restore copies it covers, and end stale mode
/// once none is left on its way or above it. True when anything changed.
pub fn try_adopt(store: &mut MemStore, engine: &ClientEngine) -> bool {
    let Some(scope) = own_scope(store) else { return false };
    let Some(hs) = store.held_sync.as_ref() else { return false };
    let mut changed = false;
    if let Some(covered) = hs.staged.as_ref().map(|s| s.covered) {
        let mut held_to = store.cursor(&scope);
        // the scan is for the pusher (its own op moves no cursor), only while the cursor is short
        if held_to < covered && !engine.is_pulling(&scope) {
            let top = store.visible().filter(|o| o.scope == scope).filter_map(|o| o.seq).max().unwrap_or(0);
            if top >= covered
                && hs.staged.as_ref().is_some_and(|s| {
                    let named = held::evidence_names(&s.evidence);
                    named.iter().all(|id| store.shown(id).is_some_and(|o| o.seq.is_some()))
                })
            {
                held_to = top;
            }
        }
        if held_to >= covered {
            let hs = store.held_sync.as_mut().expect("checked above");
            hs.adopted = hs.staged.take();
            store.drop_erased();
            changed = true;
        }
    }
    changed | settle(store)
}

/// Forget the restore copies an adopted snapshot covers or the store no longer shows, and end stale
/// mode once one is adopted and no restore copy of a ledger-moving op is on its way or above it.
fn settle(store: &mut MemStore) -> bool {
    let Some(hs) = store.held_sync.as_ref() else { return false };
    let Some(covered) = hs.adopted.as_ref().map(|s| s.covered) else { return false };
    let gone: Vec<String> = hs
        .restored
        .iter()
        .filter(|id| match store.shown(id) {
            // a copy given up, refused or gone is on its way nowhere
            None => true,
            Some(o) => o.seq.map_or(!store.restoring.contains(id), |s| s <= covered),
        })
        .cloned()
        .collect();
    let on_way = hs.restored.len() > gone.len();
    let hs = store.held_sync.as_mut().expect("checked above");
    let mut changed = !gone.is_empty();
    for id in gone {
        hs.restored.remove(&id);
    }
    if hs.stale.is_some() && !on_way {
        hs.stale = None;
        changed = true;
    }
    changed
}

/// Remember every restore copy of a ledger-moving op of the account (rule 1): it is never a genuine
/// local write, also once it is acked and leaves the restore queue. Called after the engine took a
/// frame (a reconcile makes copies, an ack or a page takes them off the queue). True when any is new.
pub fn note_restore_copies(store: &mut MemStore) -> bool {
    if store.held_sync.is_none() || store.restoring.is_empty() {
        return false;
    }
    let new: Vec<String> = store
        .restoring
        .iter()
        .filter(|id| store.held_sync.as_ref().is_some_and(|h| !h.restored.contains(*id)))
        .filter(|id| store.shown(id).is_some_and(|o| concerns(store, o)))
        .map(str::to_string)
        .collect();
    let hs = store.held_sync.as_mut().expect("checked above");
    let changed = !new.is_empty();
    hs.restored.extend(new);
    changed
}

/// Whether `o` is in the part of the log the held view depends on.
pub fn concerns(store: &MemStore, o: &Op) -> bool {
    store.held_sync.is_some()
        && o.scope.strip_prefix("account:").is_some_and(|a| store.is_own_account(a))
        && held::is_relevant(o)
}

/// Rule 1, the one answer to "does the device keep this own op out until evidence covers it":
/// a ledger-moving op of the account that no adopted snapshot covers, that is not a genuine local
/// write of `device` (a restore copy never is), and that the newest evidence says could be held.
/// `turn_on` is the lowest seq of a turn-on above that evidence (`Some(None)`: a copy not yet acked).
fn kept_out(store: &MemStore, hs: &HeldSync, device: &str, turn_on: Option<Option<i64>>, o: &Op) -> bool {
    if !held::is_relevant(o) {
        return false;
    }
    let covered = hs.adopted.as_ref().map(|s| s.covered);
    if o.seq.is_some_and(|seq| covered.is_some_and(|c| seq <= c)) {
        // an adopted snapshot covers it: the fold decides (with its unproven ranges for a copy)
        return false;
    }
    let copy = hs.restored.contains(&o.id) || store.restoring.contains(&o.id);
    let genuine = !copy && (o.seq.is_none() || o.device_id.as_deref() == Some(device));
    if genuine {
        return false;
    }
    match hs.staged.as_ref().or(hs.adopted.as_ref()) {
        // no evidence at all yet: unsure, so hidden
        None => true,
        Some(s) if s.evidence.quarantined => true,
        Some(s) if s.evidence.t_held_op.is_some() => o.seq.is_none_or(|seq| s.evidence.t_held.is_none_or(|t| seq > t)),
        // held review was off when the evidence was read: only a later turn-on, below this op, counts
        Some(_) => match turn_on {
            None => false,
            Some(None) => true,
            Some(Some(t)) => o.seq.is_none_or(|seq| seq > t),
        },
    }
}

#[cfg(test)]
thread_local! {
    /// How many times this thread asked for a held view (the cap-off test: never).
    pub(crate) static VIEWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times it put together what the screens show.
    pub(crate) static ANSWERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The device's held view now; `None` when nothing is held out (and nothing could be).
pub fn view(store: &MemStore, device: &str) -> Option<View> {
    #[cfg(test)]
    VIEWS.with(|n| n.set(n.get() + 1));
    let hs = store.held_sync.as_ref()?;
    let scope = own_scope(store)?;
    let account = store.account.as_deref()?;
    let newest = hs.staged.as_ref().or(hs.adopted.as_ref());
    // a turn-on the newest evidence has not seen (it was read with held review off)
    let turn_on = match newest {
        Some(s) if !s.active() => store
            .visible()
            .filter(|o| o.scope == scope && held::is_turn_on(o))
            .filter(|o| o.seq.is_none_or(|seq| seq > s.covered))
            // a new one still on its way gets a seq above all the evidence covers; one going back as a copy
            // may reach below itself (D-544)
            .map(|o| o.seq.or((!store.is_restoring(&o.id)).then_some(s.covered)))
            // (which may be anywhere, so it hides the most)
            .min_by_key(|seq| seq.unwrap_or(i64::MIN)),
        _ => None,
    };
    let (ops, withheld, restoring) = fold_input(store, hs, device, &scope, turn_on);
    let active = hs.adopted.as_ref().is_some_and(Snapshot::active);
    let staged = hs.staged.as_ref().filter(|s| s.active());
    if !active && staged.is_none() && hs.stale.is_none() && withheld.is_empty() {
        return None;
    }
    let settling = hs.stale.is_some() || hs.staged.is_some() || restoring || !withheld.is_empty();
    let mut v = View { settling, ..View::default() };
    v.overlay.purged = hs.purged_there();
    if let Some(snap) = hs.adopted.as_ref().filter(|s| s.active()) {
        let (ledger, whole) = fold(account, &ops, snap);
        v.overlay.hidden.extend(snap.purged.iter().chain(&snap.erased).cloned());
        v.never_applied = whole.then(|| ledger.never_applied.clone());
        v.overlay.hidden.extend(ledger.mask.out.iter().cloned());
        v.overlay.hidden.extend(ledger.excluded_reversals.iter().cloned());
        v.overlay.selected.extend(ledger.mask.selected.iter().cloned());
        v.ledger = Some(ledger);
    }
    if let Some(stale) = &hs.stale {
        v.overlay.hidden.extend(stale.hidden.iter().cloned());
        v.overlay.selected.extend(stale.selected.iter().cloned());
    }
    // newer evidence, staged until the ops it covers are here: the device holds only part of what
    // it was read from, so a fold of it cannot be trusted either way. Fail closed while the catch-up
    // runs: the op of every item it names stays out (an earlier op a later remap now holds, say),
    // and so does what a fold of it holds out; no replacement is taken.
    if let Some(snap) = staged {
        v.overlay.hidden.extend(snap.evidence.items.values().map(|p| p.op_id.clone()));
        let (ledger, _) = fold(account, &ops, snap);
        v.overlay.hidden.extend(snap.purged.iter().chain(&snap.erased).cloned());
        v.overlay.hidden.extend(ledger.mask.out.iter().cloned());
        v.overlay.hidden.extend(ledger.excluded_reversals.iter().cloned());
        v.overlay.selected.clear();
    }
    v.overlay.hidden.extend(withheld);
    Some(v)
}

/// What the held view folds: the account's own ops the store shows, without what rule 1 keeps out
/// and without restore copies not yet acked; also what rule 1 keeps out, and whether a restore copy
/// of a ledger-moving op is on its way.
fn fold_input<'a>(
    store: &'a MemStore,
    hs: &HeldSync,
    device: &str,
    scope: &str,
    turn_on: Option<Option<i64>>,
) -> (Vec<&'a Op>, BTreeSet<String>, bool) {
    let mut ops: Vec<&Op> = Vec::new();
    let mut withheld: BTreeSet<String> = BTreeSet::new();
    let mut restoring = false;
    for o in store.visible().filter(|o| o.scope == scope) {
        if kept_out(store, hs, device, turn_on, o) {
            withheld.insert(o.id.clone());
            continue;
        }
        // restore copies not yet acked: out of the fold until the server has them
        if o.seq.is_none() && store.restoring.contains(&o.id) {
            restoring |= held::is_relevant(o);
            continue;
        }
        ops.push(o);
    }
    (ops, withheld, restoring)
}

/// The one shared fold, as the server's readers fold: its frontier ([`held::frontier_of`],
/// [`held::restore_frontier_refs`]), the whole log where the frontier cannot answer
/// ([`held::restore_evidence_refs`]). Evidence the log cannot bind folds as the server folds a
/// quarantined account (fail closed). True when the whole log was folded (`never_applied` is then
/// the erase answer; a frontier fold leaves it empty).
fn fold(account: &str, ops: &[&Op], snap: &Snapshot) -> (Ledger, bool) {
    let (none, evidence) = (BTreeSet::new(), &snap.evidence);
    let gone = tombstones(ops, snap);
    let ops = &as_purged(ops, &gone)[..];
    match held::restore_frontier_refs(account, &held::frontier_of(ops, evidence, &none), evidence, &none) {
        Ok(Ok(ledger)) => (ledger, false),
        Ok(Err(held::NeedsWhole)) => (whole(account, ops, evidence), true),
        Err(_) => (closed(account, ops, evidence), true),
    }
}

/// The ops `snap` names as purged of which this device holds a copy that is not, as tombstones.
fn tombstones(ops: &[&Op], snap: &Snapshot) -> Vec<Op> {
    if snap.purged.is_empty() && snap.erased.is_empty() {
        return Vec::new();
    }
    ops.iter().filter_map(|o| snap.tombstone(o)).collect()
}

/// `ops` with `gone` ([`tombstones`] of them, so in their order) in the place of the copies they stand for.
fn as_purged<'a>(ops: &[&'a Op], gone: &'a [Op]) -> Vec<&'a Op> {
    let (mut out, mut gone) = (ops.to_vec(), gone.iter());
    let mut next = gone.next();
    for o in &mut out {
        if let Some(t) = next.filter(|t| t.id == o.id) {
            *o = t;
            next = gone.next();
        }
    }
    out
}

fn whole(account: &str, ops: &[&Op], evidence: &Evidence) -> Ledger {
    held::restore_evidence_refs(account, ops, evidence, &BTreeSet::new())
        .unwrap_or_else(|_| closed(account, ops, evidence))
}

fn closed(account: &str, ops: &[&Op], evidence: &Evidence) -> Ledger {
    let closed = Evidence {
        quarantined: true,
        erase_fence_seq: evidence.erase_fence_seq,
        unproven_ranges: evidence.unproven_ranges.clone(),
        ..Evidence::default()
    };
    held::fold_with_unproven(account, ops.iter().copied(), &closed, &BTreeSet::new())
}

/// Fill `view.never_applied` from the whole fold, for an erase question: the only reader that needs
/// every op of the log.
pub fn complete(store: &MemStore, device: &str, view: &mut View) {
    if view.never_applied.is_some() || view.ledger.is_none() {
        return;
    }
    view.never_applied = folded(store, device, |account, ops, snap| whole(account, ops, &snap.evidence).never_applied);
}

/// `read` of the account's ops as the adopted, active snapshot folds them ([`view`]); `None` without one.
fn folded<T>(store: &MemStore, device: &str, read: impl FnOnce(&str, &[&Op], &Snapshot) -> T) -> Option<T> {
    let hs = store.held_sync.as_ref()?;
    let snap = hs.adopted.as_ref().filter(|s| s.active())?;
    let turn_on = None; // an active snapshot decides alone
    let (ops, ..) = fold_input(store, hs, device, &own_scope(store)?, turn_on);
    let gone = tombstones(&ops, snap);
    Some(read(store.account.as_deref()?, &as_purged(&ops, &gone), snap))
}

/// The account's remaps as this device shows them, read as its projection reads them but from their own ops alone:
/// a host asks for the answer at a start from a snapshot, which exists so that nothing projects the whole log
/// (D-070).
fn remaps_shown(store: &MemStore, view: &View) -> Lineage {
    let (Some(account), Some(scope)) = (store.account.as_deref(), own_scope(store)) else { return Lineage::default() };
    let theirs = |o: &&Op| o.scope == scope && matches!(o.kind.as_str(), "remap.create" | "remap.reverse");
    let ops: Vec<&Op> = store.visible().filter(theirs).filter(|o| !view.overlay.hidden.contains(&o.id)).collect();
    lineage::from_projection(&crate::model::project_indexed(ops.iter().copied()).0, account)
}

fn remap_of(store: &MemStore, id: &str) -> Option<Remap> {
    let o = store.shown(id).filter(|o| o.kind == "remap.create")?;
    serde_json::from_value(o.payload.clone()).ok()
}

/// The held change (its op id) that `o` answers or was to take the place of, by what it says itself.
fn names(o: &Op) -> Option<&str> {
    let item = match o.kind.as_str() {
        "front.review_resolve" => &o.payload["review_id"],
        "front.change" => &o.payload["replaces"][0],
        _ => return None,
    };
    held::parse_item(item.as_str()?).map(|i| i.op_id)
}

/// The held change `o` is about: the one it [`names`], or an op of its unit does. Placing one can bring Body's
/// `front.define` along (§8.2), which names none.
pub(super) fn change_of<'a>(store: &'a MemStore, o: &'a Op) -> Option<&'a str> {
    names(o).or_else(|| o.unit.iter().find_map(|id| names(store.readable(id, Read::Status)?)))
}

/// The ops asked to be deleted for good ("Delete forever"), by this device's own copies of the answers, so also after a
/// restart: `refused` is null while the server hasn't answered, or has and its evidence doesn't say so yet; else why it
/// refused. Asked again, or answered another way since, an old refusal is over. One the evidence covers and still lists the change was no deletion (it
/// was written before the server knew any): it says nothing.
fn erases(store: &MemStore) -> serde_json::Value {
    let erase = |o: &Op| o.payload["resolution"] == "erase";
    let about = |o| names(o).filter(|_| erase(o));
    let mut out = json!({});
    for (o, why) in store.issues() {
        // of a unit, the one refused for its own sake says why
        if let Some(id) = about(o)
            && (out.get(id).is_none() || why.code != crate::sync::UNIT_REFUSED)
            && !store
                .visible()
                .chain(store.issues().map(|i| i.0))
                .any(|a| a.hlc > o.hlc && !erase(a) && names(a) == Some(id))
        {
            out[id] = json!({"refused": why});
        }
    }
    let covered = store.held_sync.as_ref().and_then(|h| h.adopted.as_ref()).map(|s| s.covered);
    for o in store.visible().filter(|o| o.seq.is_none() || o.seq > covered) {
        if let Some(id) = about(o) {
            out[id] = json!({"refused": null});
        }
    }
    out
}

/// All a held-changes screen shows (I2b), `heldView` on the hosts.
/// - `on`: this device has the account's held review (saved, so also offline). Without it nothing is folded and
///   the rest is empty;
/// - `checking`: this device cannot know that `items` is all of it, so an empty list does not mean that nothing
///   waits: it is offline or catching up, or `settling`. When unsure it is true;
/// - `settling`: what is saved here says so by itself, whatever the connection (no evidence of this epoch, newer
///   evidence than its ops, a copy on its way back). For a tab that another one syncs: it has no connection;
/// - `quarantined`: nothing can be decided (D-546);
/// - `waiting_remaps`: how many remaps wait;
/// - `items`: every [`held::HeldItem`], and on an open `lineage` one what placing it needs: `at` and `change`, the
///   switch as it counts ([`held::counted`]), and `heirs`, whom each member to ask about is read as then: those it
///   names with no single heir, and of `detail` (fixed when it was held) those it still names. None: it is placed
///   as corrected. On a `late` one of an op in `ops`, `over`: by the remap or switch it clashed with, whom the two
///   clash over ([`held::touching`], [`held::naming`]), as those read now: nobody, where that is over since;
/// - `outcomes`: what each op's items combine to;
/// - `ops`: the ops that wait or are in Trash, and those they clashed with, by id; one in a `detail` that the server
///   purged since isn't here, whatever this device still holds of it (D-463). A switch has `at` and `change` as
///   it counts, and `retracted`; a remap `unpacked`, what the server made of its plan. One that was to be deleted for
///   good has `erase` ([`erases`]): `refused` is null until the server has answered, then why it was refused.
pub(super) fn answer(store: &MemStore, device: &str, view: Option<&View>, pulling: bool) -> serde_json::Value {
    #[cfg(test)]
    ANSWERS.with(|n| n.set(n.get() + 1));
    let hs = store.held_sync.as_ref();
    let none = Ledger::default();
    let ledger = view.and_then(|v| v.ledger.as_ref()).unwrap_or(&none);
    let settling = hs.is_some_and(|h| h.adopted.is_none()) || view.is_some_and(|v| v.settling);
    let newest = hs.and_then(|h| h.staged.as_ref().or(h.adopted.as_ref()));

    let mut named = BTreeSet::new();
    let mut waiting_remaps = 0;
    for (id, outcome) in &ledger.outcomes {
        if matches!(outcome, Outcome::Waiting | Outcome::Trash) {
            named.insert(id.clone());
            let remap = store.shown(id).is_some_and(|o| o.kind == "remap.create");
            waiting_remaps += usize::from(remap && *outcome == Outcome::Waiting);
        }
    }
    for i in &ledger.items {
        if i.reason == Reason::Late && named.contains(&i.op_id) {
            named.extend(i.detail.iter().cloned());
        }
    }
    if let Some(v) = view {
        named.retain(|id| !v.overlay.purged.contains(id));
    }
    // nothing named, as on almost every ask: the account's ops are not read again
    let counted = (!named.is_empty()).then(|| folded(store, device, |me, ops, _| held::counted(me, ops, &named)));
    let counted = counted.flatten().unwrap_or_default();
    let mut items = Vec::new();
    let mut remaps = None;
    for i in &ledger.items {
        let mut item = json!(i);
        if i.reason == Reason::Lineage
            && let (Some(c), Some(view)) = (counted.get(&i.op_id), view)
        {
            let lineage = remaps.get_or_insert_with(|| remaps_shown(store, view));
            let mut heirs = json!({});
            for id in held::members(&c.change) {
                let h = lineage::resolve(lineage, &id, c.at, c.at, Reading::Current);
                if h.ids.len() != 1 || i.detail.contains(&id) {
                    heirs[&id] = json!({"ids": h.ids, "ended": h.ended});
                }
            }
            item["at"] = json!(c.at);
            item["change"] = json!(c.change);
            item["heirs"] = heirs;
        }
        if i.reason == Reason::Late
            && named.contains(&i.op_id)
            && let (Some(remap), Some(view)) = (remap_of(store, &i.op_id), view)
        {
            let mut over = json!({});
            for id in i.detail.iter().filter(|id| named.contains(*id)) {
                let whom = match counted.get(id) {
                    Some(c) => {
                        let lineage = remaps.get_or_insert_with(|| remaps_shown(store, view));
                        Some(held::naming(&remap, &held::members(&c.change), c.at, lineage))
                    }
                    None => remap_of(store, id).map(|other| held::touching(&remap, &other)),
                };
                if let Some(whom) = whom {
                    over[id] = json!(whom);
                }
            }
            item["over"] = over;
        }
        items.push(item);
    }
    let mut ops = json!({});
    let mut erases = if named.is_empty() { json!({}) } else { erases(store) };
    for o in named.iter().filter_map(|id| store.shown(id)).filter(|o| !crate::op::is_purged(&o.payload)) {
        let mut op = json!({"id": o.id, "kind": o.kind, "entity_id": o.entity_id, "device_id": o.device_id,
            "at": o.time(), "payload": o.payload});
        if let Some(c) = counted.get(&o.id) {
            op["at"] = json!(c.at);
            op["change"] = json!(c.change);
            op["retracted"] = json!(c.retracted);
        }
        if o.kind == "remap.create" {
            op["unpacked"] = json!(store.unpacked(&o.id));
        }
        if let Some(erase) = erases.get_mut(&o.id) {
            op["erase"] = erase.take();
        }
        ops[&o.id] = op;
    }
    json!({
        "on": hs.is_some(),
        "checking": hs.is_some() && (settling || pulling),
        "settling": settling,
        "quarantined": ledger.quarantined || newest.is_some_and(|s| s.evidence.quarantined),
        // the server says so from I2a2c step 10 on
        "paused": false,
        "waiting_remaps": waiting_remaps,
        "items": items,
        "outcomes": ledger.outcomes,
        "ops": ops,
    })
}

/// The held items this device knows, as the ledger has them.
pub fn items(view: Option<&View>) -> Vec<held::HeldItem> {
    view.and_then(|v| v.ledger.as_ref()).map(|l| l.items.clone()).unwrap_or_default()
}

/// Whether `item_id` may be erased: its op never applied in the whole fold, nothing is settling (a
/// snapshot staged, a restore copy on its way, an op kept out by rule 1, stale mode) and the account
/// scope is not being pulled (`pulling`). The answer is advisory: the server decides (I2a2c).
pub fn can_erase(view: Option<&View>, item_id: &str, pulling: bool) -> bool {
    if pulling {
        return false;
    }
    let Some(v) = view.filter(|v| !v.settling) else { return false };
    let (Some(l), Some(never)) = (v.ledger.as_ref(), v.never_applied.as_ref()) else { return false };
    l.items.iter().any(|i| i.item_id == item_id && never.contains(&i.op_id))
}

#[cfg(test)]
pub(super) mod tests;
