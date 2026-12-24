//! A device's remaps around their first sync (D-551).
//!
//! - **Made before the update** ([`Replica::keep_back_step1`]). A step-1 remap wrote its archives, handles and
//!   moves to Trash as ops of their own beside the header. Under held review the header may wait for the
//!   person while those would not, so a batch still unsent when `ident3` first comes is not sent at all: it is
//!   refused on the device, whole, as one Sync issue.
//! - **Undone before it was sent** ([`Replica::withdraw_undone`]). The server judges a header before its
//!   reversal and would make the plan's edits in between. Neither op is sent.

use super::Replica;
use crate::op::Op;
use crate::sync::{AckError, MemStore};

/// The code of a step-1 remap kept back at the update, and of everything kept back with it.
const MADE_BEFORE_UPDATE: &str = "made_before_update";
const MADE_BEFORE_UPDATE_TEXT: &str = "Made before the update: make this remap again.";

/// A move of a switch to Trash.
fn is_retract(o: &Op) -> bool {
    o.kind == "front.retract" || (o.kind == "front.change" && o.payload["action"] == "retract")
}

impl MemStore {
    /// What a step-1 sheet wrote beside `header`, still held here: the ops it names, then the moves to Trash
    /// right behind it in the outbox, up to the next op of another kind (two batches of one millisecond stay
    /// two, so their time is not asked).
    fn step1_batch(&self, header: &Op) -> Vec<String> {
        let mut out = Vec::new();
        for id in header.payload["companion_ids"].as_array().into_iter().flatten() {
            out.extend(id.as_str().map(String::from));
        }
        let mut behind = false;
        for id in &self.local_order {
            if behind {
                if !self.ops.get(id).is_some_and(|o| is_retract(o)) {
                    break;
                }
                out.push(id.clone());
            }
            behind |= *id == header.id;
        }
        out
    }

    fn is_kept(&self, id: &str) -> bool {
        self.rejected.get(id).is_some_and(|e| e.code == MADE_BEFORE_UPDATE)
    }

    /// The other ops kept back with the remap `id`; none unless it is one that was.
    pub(super) fn kept_with(&self, id: &str) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(header) = self.ops.get(id).filter(|o| o.kind == "remap.create" && self.is_kept(id)) {
            for id in self.step1_batch(header) {
                if self.is_kept(&id) {
                    out.push(id);
                }
            }
        }
        out
    }

    /// Everything kept back that its remap's one issue stands for.
    pub(super) fn kept_beside_remaps(&self) -> Vec<String> {
        let mut out = Vec::new();
        for id in self.rejected.keys() {
            out.append(&mut self.kept_with(id));
        }
        out
    }

    /// The server had a remap kept back here after all (its ack was lost before the update), and its copy came:
    /// what was kept back with it follows it, as it would have. True when anything may go.
    pub(super) fn let_go_of_arrived(&mut self) -> bool {
        let mut free = Vec::new();
        let beside = self.kept_beside_remaps();
        for id in self.rejected.keys() {
            let header = self.ops.get(id).is_some_and(|o| o.kind == "remap.create");
            if self.is_kept(id) && !header && !beside.contains(id) {
                free.push(id.clone());
            }
        }
        let any = !free.is_empty();
        for id in free {
            self.rejected.remove(&id);
            self.touched.insert(id);
            self.meta_dirty = true;
        }
        any
    }

    /// Whether the server's log here has a reversal of the remap `header` makes, either way round.
    pub(super) fn is_reversed_remap(&self, header: &Op) -> bool {
        self.ops.values().any(|o| o.seq.is_some() && o.kind == "remap.reverse" && o.entity() == header.entity())
    }
}

impl Replica {
    /// The first Welcome with `ident3` (owner decision 4): no remap with companions that is still unsent goes to
    /// the server, nor what was written with it. A remap written later is a v2 one, or has only new members
    /// beside it, and goes as usual. Before the engine takes the Welcome, which sends again what an older
    /// build had refused.
    pub(super) fn keep_back_step1(&mut self) {
        let store = &self.store;
        let mut kept = Vec::new();
        for id in &store.local_order {
            let Some(o) = store.ops.get(id).filter(|o| o.kind == "remap.create" && o.v == 1) else { continue };
            let named = o.payload["companion_ids"].as_array().is_some_and(|c| !c.is_empty());
            if named && store.may_still_go(o) {
                kept.push(id.clone());
                kept.append(&mut store.step1_batch(o));
            }
        }
        for id in kept {
            // what the server has already, or was refused for good, stays as it is
            if !self.store.ops.get(&id).is_some_and(|o| self.store.may_still_go(o)) {
                continue;
            }
            let error = AckError {
                code: MADE_BEFORE_UPDATE.into(),
                message: MADE_BEFORE_UPDATE_TEXT.into(),
                retry: false,
                retry_after_ms: None,
            };
            self.store.rejected.insert(id.clone(), error);
            self.store.touched.insert(id);
            self.store.meta_dirty = true;
        }
    }

    /// Take back every remap with a plan that the person undid before it was sent (owner, 2026-12-24), with
    /// its reversals: nothing is lost, since none of them left and its new members stay. Not one on its way
    /// on this connection, whose reversal goes after it like any other.
    ///
    /// A push of an earlier connection may have carried it all the same, its ack lost. So it is remembered as
    /// cancelled ([`MemStore::cancelled`], D-482's own machinery): should the server's copy ever come, the
    /// device reverses it there.
    pub(super) fn withdraw_undone(&mut self) {
        let store = &self.store;
        let mut undone = Vec::new();
        for id in &store.planned {
            let Some(header) = store.ops.get(id).filter(|o| self.is_unsent(o)) else { continue };
            let (mut unit, mut last) = (vec![id.clone()], None);
            for id in &store.local_order {
                let Some(o) = store.ops.get(id).filter(|o| o.kind == "remap.reverse" && self.is_unsent(o)) else {
                    continue;
                };
                if o.entity() == header.entity() {
                    unit.push(id.clone());
                    last = last.max(Some((o.hlc, o.payload["reversed"] == true)));
                }
            }
            if last.is_some_and(|(_, reversed)| reversed) {
                undone.push(unit);
            }
        }
        for unit in undone {
            self.store.cancelled.insert(unit[0].clone());
            for id in &unit {
                self.drop_local_op(id);
            }
        }
    }

    /// Whether `o` is still to go and not on its way.
    fn is_unsent(&self, o: &Op) -> bool {
        self.store.may_still_go(o) && !self.engine.is_in_flight(&o.id)
    }
}

#[cfg(test)]
mod tests;
