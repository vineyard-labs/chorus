//! A device's remaps around their first sync, and what the server made of their plans (D-548, D-551).
//!
//! - **Made before the update** ([`Replica::keep_back_step1`]). A step-1 remap wrote its archives, handles and
//!   moves to Trash as ops of their own beside the header. Under held review the header may wait for the
//!   person while those would not, so a batch still unsent when `ident3` first comes is not sent: it is refused
//!   on the device as one Sync issue. Only its new members go, for what was written as them meanwhile does.
//! - **Undone before it was sent** ([`Replica::withdraw_undone`]). The server judges a header before its
//!   reversal and would make the plan's edits in between. Neither op is sent.
//! - **What the plan became** ([`MemStore::plan_of`], [`MemStore::outcome_issues`]): read from the server's
//!   `remap.unpacked` records, in codes; the hosts have the words.

use serde_json::{Value, json};

use super::{Replica, SyncIssue};
use crate::op::Op;
use crate::sync::{AckError, MemStore};

/// The code of a step-1 remap kept back at the update, and of everything kept back with it.
const MADE_BEFORE_UPDATE: &str = "made_before_update";
const MADE_BEFORE_UPDATE_TEXT: &str = "Made before the update: make this remap again.";

/// A move of a switch to Trash.
fn is_retract(o: &Op) -> bool {
    o.kind == "front.retract" || (o.kind == "front.change" && o.payload["action"] == "retract")
}

/// The header (its op id) whose plan `o` is a record of.
fn record_of(o: &Op) -> Option<&str> {
    o.payload["remap_op_id"].as_str().filter(|_| o.kind == "remap.unpacked")
}

impl MemStore {
    /// What a step-1 sheet wrote beside `header` that stays or goes with it, still held here: the ops it names
    /// but for its new members (they are private, and later switches and messages may name them), then the moves to Trash
    /// right behind it in the outbox, made in the same instant, up to the next op of another kind. Two batches
    /// can share a millisecond, and a move made by hand can come next: it takes both to tell them apart.
    fn step1_batch(&self, header: &Op) -> Vec<String> {
        let mut out = Vec::new();
        for id in header.payload["companion_ids"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !self.ops.get(id).is_some_and(|o| o.kind == "member.create") {
                out.push(id.to_string());
            }
        }
        let mut behind = false;
        for id in &self.local_order {
            if behind {
                if !self.ops.get(id).is_some_and(|o| is_retract(o) && o.device_at == header.device_at) {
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

    /// What the server recorded of each part it has unpacked of the plan of `header` (an op id), its edits
    /// first: `[{part, outcomes}]`.
    fn unpacked(&self, header: &str) -> Vec<Value> {
        let mut out = Vec::new();
        for id in &self.planned {
            let Some(o) = self.shown(id).filter(|o| record_of(o) == Some(header)) else { continue };
            let part = json!({"part": o.payload["part"], "outcomes": o.payload["outcomes"]});
            out.insert(if part["part"] == "edits" { 0 } else { out.len() }, part);
        }
        out
    }

    /// The plan of the remap `entity`, and what the server recorded of it ([`MemStore::unpacked`]).
    pub(crate) fn plan_of(&self, entity: &str) -> Option<(&Value, Vec<Value>)> {
        for id in &self.planned {
            if let Some(o) = self.shown(id).filter(|o| o.kind == "remap.create" && o.entity() == Some(entity)) {
                return Some((o.payload.get("plan")?, self.unpacked(&o.id)));
            }
        }
        None
    }

    /// One issue for each remap with entries the server refused, until it is let go of on this device: its id is
    /// that of a record, its payload what the remap list has too. An entry that was `superseded` is nothing to
    /// tell: the person changed that since.
    pub(super) fn outcome_issues(&self, out: &mut Vec<SyncIssue>) {
        for id in &self.planned {
            let Some(record) = self.shown(id).filter(|o| !self.outcomes_seen.contains(&o.id)) else { continue };
            let Some(header) = record_of(record).and_then(|id| self.shown(id)) else { continue };
            let told = out.iter().any(|i| i.kind == record.kind && i.entity_id == header.entity_id);
            let mut outcomes = record.payload["outcomes"].as_array().into_iter().flatten();
            if told || !outcomes.any(|o| o["result"] == "refused") {
                continue;
            }
            out.push(SyncIssue {
                id: record.id.clone(),
                kind: record.kind.clone(),
                scope: header.scope.clone(),
                entity_id: header.entity_id.clone(),
                member_id: None,
                payload: json!({"unpacked": self.unpacked(&header.id)}),
                at: header.device_at,
                code: "remap_unpacked".into(),
                message: String::new(),
            });
        }
    }

    /// Let go of the issue `id` of [`MemStore::outcome_issues`]: every record of its remap there is now. False
    /// if there was none.
    pub(super) fn see_outcomes(&mut self, id: &str) -> bool {
        let mut open = Vec::new();
        self.outcome_issues(&mut open);
        if !open.iter().any(|i| i.id == id) {
            return false;
        }
        let mut seen = Vec::new();
        let header = self.shown(id).and_then(record_of);
        for id in &self.planned {
            if self.shown(id).and_then(record_of) == header {
                seen.push(id.clone());
            }
        }
        for id in seen {
            self.outcomes_seen.insert(id);
        }
        self.meta_dirty = true;
        true
    }
}

impl Replica {
    /// The first Welcome with `ident3` (owner decision 4): no remap with companions that is still unsent goes to
    /// the server, nor what was written with it ([`MemStore::step1_batch`]). A remap written later is a v2 one, or has only new members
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
        let (mut headers, mut undone) = (Vec::new(), Vec::new());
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
                headers.push(id.clone());
                undone.append(&mut unit);
            }
        }
        for id in headers {
            self.store.cancelled.insert(id);
        }
        for id in undone {
            self.drop_local_op(&id);
        }
    }

    /// Whether `o` is still to go and not on its way.
    fn is_unsent(&self, o: &Op) -> bool {
        self.store.may_still_go(o) && !self.engine.is_in_flight(&o.id)
    }
}

#[cfg(test)]
mod tests;
