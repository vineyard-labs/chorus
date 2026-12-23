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
//! - a new epoch or a reconcile forgets the adopted snapshot, and keeps what it held out
//!   ([`HeldSync::stale`]) until a snapshot of the new epoch is adopted;
//! - a restore copy of a ledger-moving op (on its way back to a restored server) is held out until
//!   the server has it and a snapshot covers it;
//! - evidence the device's log cannot bind (an op it lacks) folds fail-closed, as the server folds a
//!   quarantined account;
//! - without `ident3` on both sides there is no [`HeldSync`] at all: frames, saved data and every
//!   fold are exactly as before.

use serde::{Deserialize, Serialize};

use crate::identity::held::{self, Evidence, Ledger};
use crate::identity::held_wire::{self, Assembly, Snapshot};
use crate::map::Set as BTreeSet;
use crate::op::Op;
use crate::sync::{CAP_IDENT3, ClientEngine, ClientStore, Frame, MemStore};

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
    /// Chunks of a snapshot still arriving (not saved: the server sends whole ones again).
    #[serde(skip)]
    pub assembling: Option<Assembly>,
}

/// The ops a device's projection leaves out, and the replacements it takes in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overlay {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub selected: BTreeSet<String>,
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
}

/// Whether this device reads held evidence on this connection: it said `ident3` and so did the
/// server's Welcome.
pub fn wanted(engine: &ClientEngine, enabled_caps: &[String]) -> bool {
    engine.caps.iter().any(|c| c == CAP_IDENT3) && enabled_caps.iter().any(|c| c == CAP_IDENT3)
}

/// The account scope this device syncs as.
fn own_scope(store: &MemStore) -> Option<String> {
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
    let Some(snap) = held_wire::assemble(&mut hs.assembling, frame) else { return false };
    if snap.epoch != hs.epoch {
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
/// cursor reached it, or (live, nothing being pulled) the scope's ops up to it are all here, since
/// a live batch's ops reach a device before the evidence that follows them and the pusher holds its
/// own. True when one was adopted.
pub fn try_adopt(store: &mut MemStore, engine: &ClientEngine) -> bool {
    let Some(covered) = store.held_sync.as_ref().and_then(|h| h.staged.as_ref()).map(|s| s.covered) else {
        return false;
    };
    let Some(scope) = own_scope(store) else { return false };
    let mut held_to = store.cursor(&scope);
    if !engine.is_pulling(&scope) {
        let top = store.visible().filter(|o| o.scope == scope).filter_map(|o| o.seq).max().unwrap_or(0);
        held_to = held_to.max(top);
    }
    if held_to < covered {
        return false;
    }
    let hs = store.held_sync.as_mut().expect("checked above");
    hs.adopted = hs.staged.take();
    hs.stale = None;
    true
}

/// Whether `o` is in the part of the log the held view depends on.
pub fn concerns(store: &MemStore, o: &Op) -> bool {
    store.held_sync.is_some()
        && o.scope.strip_prefix("account:").is_some_and(|a| store.is_own_account(a))
        && held::is_relevant(o)
}

#[cfg(test)]
thread_local! {
    /// How many times this thread asked for a held view (the cap-off test: never).
    pub(crate) static VIEWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The device's held view now; `None` when nothing is held out (and nothing could be).
pub fn view(store: &MemStore) -> Option<View> {
    #[cfg(test)]
    VIEWS.with(|n| n.set(n.get() + 1));
    let hs = store.held_sync.as_ref()?;
    let scope = own_scope(store)?;
    let account = store.account.as_deref()?;
    let active = hs.adopted.as_ref().is_some_and(Snapshot::active);
    if !active && hs.stale.is_none() {
        return None;
    }
    // restore copies of ledger-moving ops: out of the fold and the projection until the server has them
    let mut ops: Vec<Op> = Vec::new();
    let mut restoring: BTreeSet<String> = BTreeSet::new();
    for o in store.visible().filter(|o| o.scope == scope) {
        if o.seq.is_none() && store.restoring.contains(&o.id) {
            if held::is_relevant(o) {
                restoring.insert(o.id.clone());
            }
            continue;
        }
        ops.push(o.clone());
    }
    let mut v = View { settling: hs.stale.is_some() || !restoring.is_empty(), ..View::default() };
    if let Some(snap) = hs.adopted.as_ref().filter(|s| s.active()) {
        let ledger = fold(account, &ops, &snap.evidence);
        v.overlay.hidden.extend(ledger.mask.out.iter().cloned());
        v.overlay.hidden.extend(ledger.excluded_reversals.iter().cloned());
        v.overlay.selected.extend(ledger.mask.selected.iter().cloned());
        v.ledger = Some(ledger);
    }
    if let Some(stale) = &hs.stale {
        v.overlay.hidden.extend(stale.hidden.iter().cloned());
        v.overlay.selected.extend(stale.selected.iter().cloned());
    }
    if active || hs.stale.is_some() {
        v.overlay.hidden.extend(restoring);
    }
    Some(v)
}

/// The one shared fold ([`held::restore_evidence`]), as the server's readers fold; evidence the log
/// cannot bind folds as the server folds a quarantined account (fail closed).
fn fold(account: &str, ops: &[Op], evidence: &Evidence) -> Ledger {
    match held::restore_evidence(account, ops, evidence, &BTreeSet::new()) {
        Ok(ledger) => ledger,
        Err(_) => {
            let closed = Evidence {
                quarantined: true,
                erase_fence_seq: evidence.erase_fence_seq,
                unproven_ranges: evidence.unproven_ranges.clone(),
                ..Evidence::default()
            };
            held::fold_with_unproven(account, ops, &closed, &BTreeSet::new())
        }
    }
}

/// `{items, settling}` for the held review screen, and whether one item may be erased: the one
/// reader of a device's held answer ([`crate::api`]'s `heldItems` and `canEraseHeld`).
pub fn items(view: Option<&View>) -> Vec<held::HeldItem> {
    view.and_then(|v| v.ledger.as_ref()).map(|l| l.items.clone()).unwrap_or_default()
}

/// Whether `item_id` may be erased: its op never applied in the whole fold, and nothing is settling.
pub fn can_erase(view: Option<&View>, item_id: &str) -> bool {
    let Some(v) = view.filter(|v| !v.settling) else { return false };
    let Some(l) = v.ledger.as_ref() else { return false };
    l.items.iter().any(|i| i.item_id == item_id && l.never_applied.contains(&i.op_id))
}

#[cfg(test)]
mod tests;
