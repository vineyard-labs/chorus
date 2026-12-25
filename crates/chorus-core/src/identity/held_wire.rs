//! Held evidence on the wire (IDENTITY §8.3, I2a2a step 4): what the server tells an account's own
//! devices so that their held fold ([`super::held::restore_evidence`]) answers as the server's does.
//!
//! The server keeps an account's held evidence in `identity_ledger_checkpoint`, `front_held`,
//! `identity_ledger_win` and the provenance flags of `op` (DATA_MODEL, 0049). A device cannot derive
//! any of it from the ops it holds: which ops were restored or imported, what was pinned when, the
//! erase fence. So the server sends it as a [`Snapshot`]: ids, enums and numbers only, never content.
//! A snapshot can be larger than one frame may be (`app/queue.rs` refuses a frame past its bound
//! behind other frames), so it travels as [`Frame::HeldEvidence`] chunks ([`to_frames`]), and a device
//! puts them back together with [`Assembly`]. A chunk sequence that breaks off is dropped: the server
//! always sends whole snapshots, and the next one replaces it.

use crate::map::{Map as BTreeMap, Set as BTreeSet};

use serde::{Deserialize, Serialize};

use super::held::{self, Evidence, Pinned};
use crate::op::{self, Op};
use crate::sync::Frame;

/// One account's held evidence, as the server stored it when it read it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub account_id: String,
    /// The epoch of the server's log (`Welcome.epoch`): evidence of another epoch means nothing.
    pub epoch: String,
    /// The account scope's highest seq when the evidence was read, under the same writer hold or
    /// snapshot: a device folds with this evidence only once it holds the scope up to here.
    pub covered: i64,
    /// What the server's readers fold with (`held::inspect_account`): no `judged`, no `before`.
    pub evidence: Evidence,
    /// The account's own ledger-moving ops the person deleted for good ([`op::is_held_erased`], I2a2c
    /// E2). The server's word, and the only one on which a device drops an op's content
    /// ([`crate::sync::MemStore::put_row`]).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub erased: BTreeSet<String>,
    /// The other purged ones (an operator's purge). No digest changes with a purge, so a device would
    /// fold its full copy for good, where the server folds a tombstone. It folds them as purged
    /// ([`Snapshot::tombstone`]) and keeps its copy (D-463).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub purged: BTreeSet<String>,
}

/// The fields of chunk 0 that are not lists.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub account_id: String,
    pub epoch: String,
    pub covered: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through_seq: Option<i64>,
    #[serde(default)]
    pub erase_fence_seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_held_op: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_held: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub t_held_unproven: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quarantined: bool,
    /// The name of the snapshot's purge lists ([`purges_id`]), so that an advance moves the head of
    /// these too. Beside `base`, not in it: a core from before the lists still knows its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purges: Option<String>,
}

/// The smallest budget [`to_frames`] works to: below this every list entry goes in a chunk of its own.
const MIN_BUDGET: usize = 512;

impl Snapshot {
    /// Whether the account has held review on (or is quarantined): only then does a device fold it.
    pub fn active(&self) -> bool {
        self.evidence.t_held_op.is_some() || self.evidence.quarantined
    }

    /// Whether the server says `o` was deleted for good: an own op the held ledger reads, no other.
    pub fn erases(&self, o: &Op) -> bool {
        self.erased.contains(&o.id)
            && held::waits_for_turn_on(o)
            && o.scope.strip_prefix("account:") == Some(self.account_id.as_str())
    }

    /// `o` as the server folds it, where this snapshot names it as purged and the copy here is not.
    pub fn tombstone(&self, o: &Op) -> Option<Op> {
        if op::is_held_erased(&o.payload) {
            return None;
        }
        let payload = if self.erases(o) {
            op::held_erased_payload()
        } else if self.purged.contains(&o.id) && !op::is_purged(&o.payload) {
            let mut p = serde_json::json!({"purged": true});
            if o.kind == "pref.set" {
                p[op::PREF_TOMBSTONE_KEY] = o.payload[op::PREF_TOMBSTONE_KEY].clone();
            }
            p
        } else {
            return None;
        };
        Some(Op { payload, ..o.clone() })
    }

    /// A short name for this exact snapshot, the same on every replica: chunks of different
    /// snapshots never join.
    fn id(&self) -> String {
        name(serde_json::to_string(self))
    }

    fn head(&self) -> Head {
        let e = &self.evidence;
        Head {
            account_id: self.account_id.clone(),
            epoch: self.epoch.clone(),
            covered: self.covered,
            through_seq: e.through_seq,
            erase_fence_seq: e.erase_fence_seq,
            t_held_op: e.t_held_op.clone(),
            t_held: e.t_held,
            t_held_unproven: e.t_held_unproven,
            quarantined: e.quarantined,
            purges: purges_id(self),
        }
    }
}

/// One list entry of a snapshot, in the order chunks carry them.
enum Entry<'a> {
    Item(&'a String, &'a Pinned),
    Applied(&'a String),
    Won(&'a String),
    Range((i64, i64)),
    Erased(&'a String),
    Purged(&'a String),
}

fn empty_chunk(snapshot: &str, chunk: u32, head: Option<Head>) -> Frame {
    Frame::HeldEvidence {
        snapshot: snapshot.to_string(),
        chunk,
        more: true,
        head: head.map(Box::new),
        items: BTreeMap::new(),
        applied: Vec::new(),
        ever_won: Vec::new(),
        unproven: Vec::new(),
        erased: Vec::new(),
        purged: Vec::new(),
        base: None,
    }
}

fn entry_bytes(e: &Entry) -> usize {
    let json = match e {
        Entry::Item(id, pin) => serde_json::to_string(&(id, pin)),
        Entry::Applied(id) | Entry::Won(id) | Entry::Erased(id) | Entry::Purged(id) => serde_json::to_string(id),
        Entry::Range(r) => serde_json::to_string(r),
    };
    json.map_or(64, |s| s.len() + 1)
}

/// The chunks of `s`, each at most `budget` bytes of JSON where a single entry allows (one entry
/// larger than the budget goes alone). Chunk 0 carries the [`Head`]; the last has `more: false`.
pub fn to_frames(s: &Snapshot, budget: usize) -> Vec<Frame> {
    let budget = budget.max(MIN_BUDGET);
    let id = s.id();
    let head = s.head();
    let base = |head: Option<&Head>| {
        serde_json::to_string(&empty_chunk(&id, u32::MAX, head.cloned())).map_or(MIN_BUDGET, |t| t.len())
    };
    let e = &s.evidence;
    let entries = e
        .items
        .iter()
        .map(|(k, p)| Entry::Item(k, p))
        .chain(e.applied.iter().map(Entry::Applied))
        .chain(e.ever_won.iter().map(Entry::Won))
        .chain(e.unproven_ranges.iter().copied().map(Entry::Range))
        .chain(s.erased.iter().map(Entry::Erased))
        .chain(s.purged.iter().map(Entry::Purged));
    let mut frames = vec![empty_chunk(&id, 0, Some(head.clone()))];
    let mut used = base(Some(&head));
    for entry in entries {
        let bytes = entry_bytes(&entry) + 16;
        if used + bytes > budget && used > base(None) {
            frames.push(empty_chunk(&id, frames.len() as u32, None));
            used = base(None);
        }
        used += bytes;
        let Some(Frame::HeldEvidence { items, applied, ever_won, unproven, erased, purged, .. }) = frames.last_mut()
        else {
            unreachable!("only held evidence chunks are made here")
        };
        match entry {
            Entry::Item(k, p) => {
                items.insert(k.clone(), p.clone());
            }
            Entry::Applied(x) => applied.push(x.clone()),
            Entry::Won(x) => ever_won.push(x.clone()),
            Entry::Range(r) => unproven.push(r),
            Entry::Erased(x) => erased.push(x.clone()),
            Entry::Purged(x) => purged.push(x.clone()),
        }
    }
    if let Some(Frame::HeldEvidence { more, .. }) = frames.last_mut() {
        *more = false;
    }
    frames
}

/// A short name for a snapshot's lists (items, applied, ever-won, unproven ranges) with its account
/// and epoch: equal names, equal lists. An advance names the lists it moves the head of.
pub fn lists_id(s: &Snapshot) -> String {
    let e = &s.evidence;
    name(serde_json::to_string(&(&s.account_id, &s.epoch, &e.items, &e.applied, &e.ever_won, &e.unproven_ranges)))
}

/// The same for its purge lists ([`Snapshot::erased`], [`Snapshot::purged`]); `None` while both are
/// empty, as in every snapshot from before them.
pub fn purges_id(s: &Snapshot) -> Option<String> {
    let any = !s.erased.is_empty() || !s.purged.is_empty();
    any.then(|| name(serde_json::to_string(&(&s.erased, &s.purged))))
}

fn name(json: serde_json::Result<String>) -> String {
    use sha2::{Digest as _, Sha256};
    let text = json.unwrap_or_default();
    Sha256::digest(text.as_bytes())[..12].iter().map(|b| format!("{b:02x}")).collect()
}

/// `s` as a head-only advance: one frame with its [`Head`] and no lists, naming the lists it keeps
/// ([`lists_id`]). A server sends it instead of [`to_frames`] when the device was last sent a
/// snapshot with the same lists on this connection (I2a2a step 4 review M4).
pub fn advance_frame(s: &Snapshot) -> Frame {
    let mut f = empty_chunk(&s.id(), 0, Some(s.head()));
    if let Frame::HeldEvidence { more, base, .. } = &mut f {
        *more = false;
        *base = Some(lists_id(s));
    }
    f
}

/// The snapshot an advance makes of `base`: its lists, the advance's head. `None` when `frame` is no
/// advance, or names other lists than `base`'s (the device then keeps what it has).
pub fn advance(base: &Snapshot, frame: &Frame) -> Option<Snapshot> {
    let Frame::HeldEvidence { chunk: 0, more: false, head: Some(h), base: Some(lists), .. } = frame else {
        return None;
    };
    if h.account_id != base.account_id
        || h.epoch != base.epoch
        || *lists != lists_id(base)
        || h.purges != purges_id(base)
    {
        return None;
    }
    let e = &base.evidence;
    let evidence = Evidence {
        t_held_op: h.t_held_op.clone(),
        t_held: h.t_held,
        t_held_unproven: h.t_held_unproven,
        through_seq: h.through_seq,
        erase_fence_seq: h.erase_fence_seq,
        quarantined: h.quarantined,
        items: e.items.clone(),
        applied: e.applied.clone(),
        ever_won: e.ever_won.clone(),
        unproven_ranges: e.unproven_ranges.clone(),
        ..Default::default()
    };
    Some(Snapshot {
        account_id: h.account_id.clone(),
        epoch: h.epoch.clone(),
        covered: h.covered,
        evidence,
        erased: base.erased.clone(),
        purged: base.purged.clone(),
    })
}

/// A snapshot being put back together from its chunks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assembly {
    snapshot: String,
    next: u32,
    partial: Snapshot,
}

/// Take one chunk into `slot`: the whole snapshot once its last chunk is in, else `None`. A chunk 0
/// starts again; a chunk of another snapshot or out of order drops what was gathered.
pub fn assemble(slot: &mut Option<Assembly>, frame: Frame) -> Option<Snapshot> {
    let Frame::HeldEvidence { snapshot, chunk, more, head, items, applied, ever_won, unproven, erased, purged, base } =
        frame
    else {
        return None;
    };
    if base.is_some() {
        // an advance is no chunk of a run ([`advance`]); one arriving inside a run breaks it
        *slot = None;
        return None;
    }
    if chunk == 0 {
        let Some(head) = head else {
            *slot = None;
            return None;
        };
        let h = *head;
        let evidence = Evidence {
            t_held_op: h.t_held_op,
            t_held: h.t_held,
            t_held_unproven: h.t_held_unproven,
            through_seq: h.through_seq,
            erase_fence_seq: h.erase_fence_seq,
            quarantined: h.quarantined,
            ..Default::default()
        };
        *slot = Some(Assembly {
            snapshot: snapshot.clone(),
            next: 0,
            partial: Snapshot {
                account_id: h.account_id,
                epoch: h.epoch,
                covered: h.covered,
                evidence,
                ..Default::default()
            },
        });
    }
    let fits = slot.as_ref().is_some_and(|a| a.snapshot == snapshot && a.next == chunk);
    if !fits {
        *slot = None;
        return None;
    }
    let a = slot.as_mut()?;
    let e = &mut a.partial.evidence;
    e.items.extend(items);
    e.applied.extend(applied);
    e.ever_won.extend(ever_won);
    e.unproven_ranges.extend(unproven);
    a.partial.erased.extend(erased);
    a.partial.purged.extend(purged);
    a.next += 1;
    if more {
        return None;
    }
    slot.take().map(|a| a.partial)
}

#[cfg(test)]
mod tests;
