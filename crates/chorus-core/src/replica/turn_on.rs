//! Turning held review on (IDENTITY §8.2, D-551): the first device of an account that meets a server with
//! `ident3` writes `identity.holds_on = true`, and until the server has it, the account's own front, remap and
//! review ops stay in the outbox. The server judges only what comes after the turn-on, so a switch queued
//! before the update must not outrun it, and a remap with a plan is refused before it (`held::waits_for_held_review`).
//!
//! The wait itself is the send order's ([`crate::sync`]: every one of those ops names the turn-on, as a reaction
//! names its message). This module decides whether there is anything to write:
//!
//! - after a Welcome naming `ident3`, unless this device holds a turn-on of the account already, its own or
//!   another device's (whether its own still has to be acked, the outbox says), the device **asks**
//!   ([`TurnOn::Asking`]): the server sends its evidence right behind the Welcome;
//! - evidence with a turn-on (or of a quarantined account) ends the wait: nothing is written;
//! - evidence without one, or none at all by the time the account's own scope is caught up, and no turn-on in
//!   this device's store: it writes one. Two devices may both do so; the server's first wins, the other
//!   changes nothing.
//!
//! Nothing waits for ever: the wait ends with the turn-on's ack or its final refusal, with its refusal for now
//! ([`TurnOn::Refused`]), or with the connection.

use serde_json::json;

use super::held::own_scope;
use super::{DeviceNow, NewOp, Replica, derived_id};
use crate::identity::held::{self, HOLDS_ON};
use crate::sync::TurnOn;

impl Replica {
    /// At a Welcome, before the engine takes it (and sends): whether the account's turn-on must be asked for.
    pub(super) fn ask_turn_on(&mut self, wanted: bool) {
        let ask = wanted && !self.holds_turn_on();
        self.engine.set_turn_on(if ask { TurnOn::Asking } else { TurnOn::Settled });
    }

    /// Whether held review is on for the account, by the newest evidence of this epoch.
    fn known_on(&self) -> Option<bool> {
        let hs = self.store.held_sync.as_ref()?;
        hs.staged.as_ref().or(hs.adopted.as_ref()).map(|s| s.active())
    }

    /// Whether this device holds a turn-on of the account in any state: acked, on its way, a restore copy, or
    /// refused (it comes back with the upgrade, or the person has yet to see it).
    fn holds_turn_on(&self) -> bool {
        self.store.ops.values().any(|o| held::is_turn_on(o) && own_scope(&self.store).as_ref() == Some(&o.scope))
    }

    /// While asking: decide once the answer is there, and write the turn-on if the account has none. True when
    /// it was decided, so what waited for the answer (or the turn-on itself) can go.
    pub(super) fn settle_turn_on(&mut self, now: i64) -> bool {
        if self.engine.turn_on() != TurnOn::Asking {
            return false;
        }
        let known = self.known_on();
        if known.is_none() && self.own_scope_pulling() {
            return false;
        }
        self.engine.set_turn_on(TurnOn::Settled);
        // another device's may have come with the catch-up
        if known != Some(true) && !self.holds_turn_on() {
            self.write_turn_on(now);
        }
        true
    }

    /// `identity.holds_on = true` for the account, at the head of the outbox.
    fn write_turn_on(&mut self, now: i64) {
        let Some(scope) = own_scope(&self.store) else { return };
        let id = derived_id(now.max(0) as u64, &format!("chorus/D-551/{scope}/{}", self.engine.device_id));
        let n = NewOp {
            kind: "pref.set".into(),
            scope,
            entity_id: None,
            payload: json!({"device": "", "key": HOLDS_ON, "value": true}),
            member_id: None,
            user_time: None,
        };
        match self.local_op(id, n, &DeviceNow { now, tz_offset_min: 0, mono: None, boot_id: None }) {
            Ok(o) => {
                self.store.local_order.pop();
                self.store.local_order.insert(0, o.id);
            }
            Err(e) => debug_assert!(false, "the turn-on is a valid op: {e:?}"),
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
