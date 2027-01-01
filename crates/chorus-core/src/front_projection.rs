//! Current named-front projection and conservative append acceleration.
//!
//! History is read separately. Live clients/server can append a genuinely newest presence or
//! control without reconstructing all intervals; late, corrected, targeted or rejected writes
//! use the reference current-state fold. Neither path changes the source log.

use crate::map::{Map, Set as BTreeSet};

use serde::{Deserialize, Serialize};

use crate::front_history::{self, Action, Change, Event};
use crate::front_system::{Front, ResolvedFront, System};
use crate::hlc::Hlc;
use crate::lww::Clocks;
use crate::op::Op;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Current {
    pub system: System,
    pub resolved: crate::map::Map<String, ResolvedFront>,
}

/// Derived append guards. This is private replica/server cache metadata, never a follower view.
/// It is rebuildable from the original account operations.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppendGuard {
    #[serde(default)]
    pub last_write: Option<(Hlc, String)>,
    #[serde(default)]
    pub latest_presence_at: Option<i64>,
    pub targets: BTreeSet<String>,
    /// I2 (IDENTITY §8.3): per front, the largest acked presence/control seq from each device in
    /// the fold. An op that has not seen another device's maximum on its front (`seen_seq` below
    /// it) is judged by a rebuild, never appended; the map is updated after every op, so a harmless
    /// first op of one offline batch cannot hide a second op's clash.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub device_seq: Map<String, Map<String, i64>>,
    /// The held ledger's watermark (`identity::held::Ledger::through`) when this index was built
    /// under its mask. Such an index takes only [`Index::append_judged`] ops after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<i64>,
}

impl AppendGuard {
    /// Whether `e` has not seen another device's latest write on its front (§8.3).
    fn unseen(&self, e: &Event) -> bool {
        e.seq.is_some()
            && self
                .device_seq
                .get(&e.front_id)
                .is_some_and(|by| by.iter().any(|(device, seq)| *device != e.device_id && *seq > e.seen_seq))
    }

    fn observe(&mut self, e: &Event) {
        let key = (e.hlc, e.id.clone());
        if self.last_write.as_ref().is_none_or(|old| key > *old) {
            self.last_write = Some(key);
        }
        if let (Some(seq), Action::Change(_)) = (e.seq, &e.action) {
            let by = self.device_seq.entry(e.front_id.clone()).or_default();
            let max = by.entry(e.device_id.clone()).or_insert(seq);
            *max = (*max).max(seq);
        }
        let at = match &e.action {
            Action::Change(Change::Amend { target_op_id, occurred_at, .. }) => {
                self.targets.insert(target_op_id.clone());
                *occurred_at
            }
            Action::Change(Change::Retract { target_op_id } | Change::Unretract { target_op_id }) => {
                self.targets.insert(target_op_id.clone());
                None
            }
            Action::Change(change) if change.is_presence() => Some(e.occurred_at),
            _ => None,
        };
        if let Some(at) = at {
            self.latest_presence_at = Some(self.latest_presence_at.map_or(at, |old| old.max(at)));
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    account_id: String,
    pub current: Current,
    pub guard: AppendGuard,
}

impl Index {
    pub fn from_ops<'a>(account: &str, ops: impl IntoIterator<Item = &'a Op>) -> Self {
        Self::from_events(account, front_history::parse_events(account, ops), None)
    }

    /// The index under a held ledger's mask (IDENTITY §8.3): held ops out, selected replacements
    /// in, and `ledger` (the ledger's `through`) as the watermark later appends must pass.
    pub fn from_ops_masked<'a>(
        account: &str,
        ops: impl IntoIterator<Item = &'a Op>,
        mask: &front_history::Mask,
        ledger: Option<i64>,
    ) -> Self {
        Self::from_events(account, front_history::parse_events_masked(account, ops, mask), ledger)
    }

    fn from_events(account: &str, events: Vec<Event>, ledger: Option<i64>) -> Self {
        let mut guard = AppendGuard { ledger, ..AppendGuard::default() };
        for e in &events {
            guard.observe(e);
        }
        Self { account_id: account.into(), current: front_history::current_from_events(account, &events), guard }
    }

    /// Restore derived cache state whose owning account is established by the caller's storage
    /// key. The cache is discarded/rebuilt whenever its projection schema or op digest changes.
    pub fn from_cached(account: &str, current: Current, guard: AppendGuard) -> Self {
        Self { account_id: account.into(), current, guard }
    }

    /// The caller establishes that this op ID is new; replacements/removals always rebuild.
    /// False leaves self untouched. Callers then rebuild from the complete surviving op set.
    /// This rejects corrected copies (same write key), backdates and late amendment targets.
    pub fn append(&mut self, op: &Op) -> bool {
        // an index built under a held ledger takes only judged ops (`append_judged`)
        self.guard.ledger.is_none() && self.append_event(op)
    }

    /// Append an op the held ledger has just judged (IDENTITY §8.3), on an index built under its
    /// mask: `held` is the ledger's ingest verdict (out of the fold). The op must be acked and after
    /// the ledger watermark; anything else, and every case [`Index::append`] refuses, returns false
    /// and leaves the index untouched for a rebuild. A held op changes nothing but the watermark.
    pub fn append_judged(&mut self, op: &Op, held: bool) -> bool {
        let (Some(watermark), Some(seq)) = (self.guard.ledger, op.seq) else { return false };
        if seq <= watermark {
            return false;
        }
        if held || self.append_event(op) {
            self.guard.ledger = Some(seq);
            return true;
        }
        false
    }

    fn append_event(&mut self, op: &Op) -> bool {
        let Ok(Some(e)) = Event::from_op(&self.account_id, op) else { return false };
        // a replacement folds only when a resolution selects it, and an op that has not seen
        // another device's latest write on its front is judged by the rebuild (§8.3)
        if !e.replaces.is_empty() || self.guard.unseen(&e) {
            return false;
        }
        // Equal HLCs can still differ by op ID, but strict field LWW keeps the first same-clock
        // field write. Rebuild that exceptional case rather than treating all fields as new.
        if self.guard.last_write.as_ref().is_some_and(|last| e.hlc <= last.0) {
            return false;
        }
        if let Action::Change(change) = &e.action {
            if matches!(change, Change::Amend { .. } | Change::Retract { .. } | Change::Unretract { .. }) {
                return false;
            }
            if change.is_presence()
                && (self.guard.targets.contains(&e.id)
                    || self.guard.latest_presence_at.is_some_and(|at| e.occurred_at < at))
            {
                return false;
            }
        }
        match &e.action {
            Action::Layer(p) => front_history::apply_layer(&mut self.current.system, &mut Clocks::default(), p, e.hlc),
            _ => {
                let front = self
                    .current
                    .system
                    .fronts
                    .entry(e.front_id.clone())
                    .or_insert_with(|| Front::new(e.front_id.clone(), "Front".into()));
                front_history::apply_control(front, &mut Clocks::default(), &e);
                if let Action::Change(change) = &e.action
                    && change.is_presence()
                {
                    front_history::apply_presence(&mut front.own, &e);
                }
            }
        }
        self.current.resolved = self.current.system.resolve();
        self.guard.observe(&e);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use serde_json::{Value, json};

    const BODY: &str = "0192f8c2-0000-7000-8000-0000000000a1";
    const CHORUS: &str = "0192f8c2-0000-7000-8000-0000000000a2";

    fn op(i: u64, kind: &str, front: &str, payload: Value) -> Op {
        serde_json::from_value(json!({"id":crate::id::new_id(i,[i as u8;10]),"scope":format!("account:{BODY}"),
            "kind":kind,"entity_id":front,"hlc":Hlc::new(i*1000,0,1),"device_at":i*1000,"payload":payload}))
        .unwrap()
    }
    fn switch(i: u64, front: &str, member: &str) -> Op {
        op(
            i,
            "front.change",
            front,
            json!({"action":"switch","entries":[{"subject_type":"member","subject_id":member,"layer_id":"quiet"}]}),
        )
    }
    fn reference(ops: &[Op]) -> Current {
        let full = front_history::fold(BODY, ops);
        Current { system: full.system, resolved: full.resolved }
    }

    #[test]
    fn append_preserves_following_legacy_deltas_and_sparse_configuration() {
        let mut index = Index::from_ops(BODY, []);
        let mut ops = vec![];
        for o in [
            switch(1, BODY, "source"),
            op(2, "front.define", CHORUS, json!({"follow_source":BODY})),
            op(3, "front.layer", BODY, json!({"layer_id":"quiet","name":"Quiet","level":-2})),
            switch(4, CHORUS, "own"),
            op(5, "front.define", CHORUS, json!({"name":"Renamed","authorship_layers":["quiet"]})),
            op(6, "front.change", CHORUS, json!({"action":"resume"})),
            op(
                7,
                "front.add",
                BODY,
                json!({"entry":{"subject_type":"member","subject_id":"legacy","level":"present"}}),
            ),
            op(8, "front.define", BODY, json!({"deleted":true})),
            op(9, "front.define", BODY, json!({"deleted":false})),
        ] {
            assert!(index.append(&o), "{}", o.kind);
            ops.push(o);
            assert_eq!(index.current, reference(&ops));
            assert_eq!(index, Index::from_ops(BODY, &ops));
        }
    }

    #[test]
    fn late_targets_backdates_equal_clocks_and_corrected_copies_require_rebuild() {
        let future = switch(9, CHORUS, "late");
        let target =
            op(1, "front.change", CHORUS, json!({"action":"amend","target_op_id":future.id,"occurred_at":50000}));
        let base = vec![target, switch(2, CHORUS, "current")];
        let index = Index::from_ops(BODY, &base);
        let mut backdated = switch(10, CHORUS, "past");
        backdated.payload["effective_at"] = json!(500);
        let mut same_clock = switch(11, CHORUS, "equal");
        same_clock.hlc = base[1].hlc;
        let mut corrected = base[1].clone();
        corrected.seq = Some(50);
        corrected.occurred_at = Some(2500);
        for o in [
            future,
            backdated,
            same_clock,
            corrected,
            op(12, "front.change", CHORUS, json!({"action":"retract","target_op_id":base[1].id})),
        ] {
            let mut copy = index.clone();
            assert!(!copy.append(&o));
            assert_eq!(copy, index, "failed append must be atomic");
            let mut all = base.clone();
            all.push(o);
            assert_eq!(Index::from_ops(BODY, &all).current, reference(&all));
        }
    }

    #[test]
    fn restored_cache_retains_guards_and_foreign_scopes_cannot_mutate_it() {
        let ops = vec![switch(1, BODY, "source"), op(2, "front.define", CHORUS, json!({"follow_source":BODY}))];
        let index = Index::from_ops(BODY, &ops);
        let guard: AppendGuard = serde_json::from_str(&serde_json::to_string(&index.guard).unwrap()).unwrap();
        let current: Current = serde_json::from_str(&serde_json::to_string(&index.current).unwrap()).unwrap();
        let mut restored = Index::from_cached(BODY, current, guard);
        let mut other = switch(3, CHORUS, "foreign");
        other.scope = format!("account:{CHORUS}");
        assert!(!restored.append(&other));
        assert_eq!(restored, index);
        let mut next = switch(4, CHORUS, "missed");
        next.payload["history_only"] = json!(true);
        assert!(restored.append(&next));
        let mut all = ops;
        all.push(next);
        assert_eq!(restored.current, reference(&all));
        assert_eq!(restored.current.resolved[CHORUS].state, crate::front_system::FollowState::Following);
    }

    #[test]
    fn rebuilding_after_rejection_removes_follow_controls_and_append_high_water() {
        let own = switch(1, CHORUS, "own");
        let follow = op(2, "front.define", CHORUS, json!({"follow_source":BODY}));
        let mut rejected = switch(3, CHORUS, "rejected");
        rejected.payload["effective_at"] = json!(50_000);
        let mut index = Index::from_ops(BODY, [&own, &follow, &rejected]);
        assert_eq!(index.guard.latest_presence_at, Some(50_000));
        let next = switch(4, CHORUS, "next");
        assert!(!index.append(&next));
        index = Index::from_ops(BODY, [&own, &follow]);
        assert_eq!(index.current.resolved[CHORUS].state, crate::front_system::FollowState::Following);
        assert!(index.append(&next));
        let all = vec![own.clone(), follow, next];
        assert_eq!(index.current, reference(&all));
        let independent = Index::from_ops(BODY, [&own]);
        assert_eq!(independent.current.resolved[CHORUS].state, crate::front_system::FollowState::Independent);
    }

    fn acked(mut o: Op, seq: i64, device: &str, seen: i64) -> Op {
        o.seq = Some(seq);
        o.device_id = Some(device.into());
        o.seen_seq = seen;
        o
    }

    /// IDENTITY §8.3: an op that has not seen another device's latest write on its front is judged
    /// by a rebuild, and the per-device map is updated after every op, so the first op of an
    /// offline batch cannot hide the second's.
    #[test]
    fn per_device_guard_rebuilds_unseen_writes_and_a_batch_cannot_hide_its_second_op() {
        let mut ops = vec![acked(switch(1, CHORUS, "a"), 1, "pc", 0), acked(switch(2, CHORUS, "b"), 2, "pc", 1)];
        let mut index = Index::from_ops(BODY, &ops);
        assert_eq!(index.guard.device_seq[CHORUS]["pc"], 2);
        // the phone, offline since seq 1, sends two switches
        for (n, seq) in [(3, 3), (4, 4)] {
            let o = acked(switch(n, CHORUS, "phone"), seq, "phone", 1);
            let before = index.clone();
            assert!(!index.append(&o), "op {n} had not seen the PC's seq 2");
            assert_eq!(index, before);
            ops.push(o);
            index = Index::from_ops(BODY, &ops);
        }
        assert_eq!(
            index.guard.device_seq[CHORUS],
            [("pc".to_string(), 2), ("phone".to_string(), 4)].into_iter().collect()
        );
        // one that has seen everything appends; another front's writes are not this front's
        let seen = acked(switch(5, CHORUS, "pc again"), 5, "pc", 4);
        let elsewhere = acked(switch(6, BODY, "body"), 6, "tablet", 0);
        for o in [seen, elsewhere] {
            assert!(index.append(&o));
            ops.push(o);
            assert_eq!(index, Index::from_ops(BODY, &ops));
        }
        // a replacement is never appended: only a resolution selects it
        let mut placed = acked(switch(7, CHORUS, "placed"), 7, "pc", 6);
        placed.v = 2;
        placed.payload["history_only"] = json!(true);
        placed.payload["replaces"] = json!([format!("held:{}", crate::id::new_id(1, [9; 10]))]);
        assert!(!index.append(&placed));
        ops.push(placed.clone());
        assert_eq!(Index::from_ops(BODY, &ops).current, index.current, "and it stays out of the rebuild");
        let mask = front_history::Mask { selected: [placed.id.clone()].into_iter().collect(), ..Default::default() };
        assert_ne!(Index::from_ops_masked(BODY, &ops, &mask, None).current, index.current, "until selected");
    }

    /// IDENTITY §8.3: an index built under a held ledger's mask takes only judged ops after the
    /// ledger watermark; a held op leaves the state alone and advances the watermark.
    #[test]
    fn a_ledger_index_takes_only_judged_ops_after_its_watermark() {
        let first = acked(switch(1, CHORUS, "a"), 1, "pc", 0);
        let held = acked(switch(2, CHORUS, "held"), 2, "pc", 1);
        let mask = front_history::Mask { out: [held.id.clone()].into_iter().collect(), ..Default::default() };
        let mut index = Index::from_ops_masked(BODY, [&first, &held], &mask, Some(2));
        assert_eq!(index.current, Index::from_ops(BODY, [&first]).current);
        let next = acked(switch(3, CHORUS, "b"), 3, "pc", 2);
        assert!(!index.append(&next), "no plain append on a ledger index");
        assert!(!index.append_judged(&acked(switch(9, CHORUS, "old"), 2, "pc", 1), false), "not after the watermark");
        let mut unacked = next.clone();
        unacked.seq = None;
        assert!(!index.append_judged(&unacked, false));
        assert!(index.append_judged(&next, false));
        assert_eq!(index.guard.ledger, Some(3));
        let late = acked(switch(4, CHORUS, "late"), 4, "pc", 3);
        let current = index.current.clone();
        assert!(index.append_judged(&late, true));
        assert_eq!((index.current.clone(), index.guard.ledger), (current, Some(4)));
        let mut out = mask.clone();
        out.out.insert(late.id.clone());
        let rebuilt = Index::from_ops_masked(BODY, [&first, &held, &next, &late], &out, Some(4));
        assert_eq!(index, rebuilt);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]
        #[test]
        fn append_or_rebuild_matches_the_full_history_fold(
            picks in prop::collection::vec((0u8..11,0u8..2,0u8..4,0u16..70,any::<bool>()),1..90),
        ) {
            let mut ops=Vec::new();
            let mut index=Index::from_ops(BODY,[]);
            for (i,(kind,front,member,at,flag)) in picks.into_iter().enumerate(){
                let i=i as u64+1;
                let front=if front==0{BODY}else{CHORUS};
                let target=crate::id::new_id(1,[1;10]);
                let mut o=match kind {
                    0..=2=>switch(i,front,&format!("m{member}")),
                    3=>op(i,"front.define",front,json!({"follow_source":if flag{Some(if front==BODY{CHORUS}else{BODY})}else{None}})),
                    4=>op(i,"front.change",front,json!({"action":"resume"})),
                    5=>op(i,"front.change",front,json!({"action":"amend","target_op_id":target,"occurred_at":i64::from(at)*1000})),
                    6=>op(i,"front.change",front,json!({"action":if flag{"retract"}else{"unretract"},"target_op_id":target})),
                    7=>op(i,"front.define",front,json!({"deleted":flag,"authorship_layers":if flag{Some(vec!["quiet"])}else{None},"purpose_layers":{"reading":if flag{Some(vec!["quiet"])}else{None}}})),
                    8=>op(i,"front.layer",BODY,json!({"layer_id":"quiet","name":format!("Layer{member}"),"deleted":flag,"level":member})),
                    9=>op(i,"front.add",BODY,json!({"entry":{"subject_type":"member","subject_id":format!("m{member}"),"level":"present"}})),
                    _=>op(i,"front.change",front,json!({"action":"update","subject_type":"member","subject_id":format!("m{member}"),"is_primary":flag,"position":member})),
                };
                o.device_at=i64::from(at)*1000;
                let before=index.clone();
                let appended=index.append(&o);
                ops.push(o);
                if !appended {prop_assert_eq!(&index,&before);index=Index::from_ops(BODY,&ops);}
                prop_assert_eq!(&index.current,&reference(&ops));
                prop_assert_eq!(&index.guard,&Index::from_ops(BODY,&ops).guard);
            }
        }
    }

    #[test]
    #[ignore = "release performance check"]
    fn current_and_live_append_budgets() {
        let mut ops = vec![op(1, "front.define", CHORUS, json!({"follow_source":BODY}))];
        ops.extend((2..=10_001).map(|i| switch(i, BODY, &format!("m{}", i % 500))));
        let start = std::time::Instant::now();
        let mut index = Index::from_ops(BODY, &ops);
        let cold = start.elapsed();
        assert!(cold < std::time::Duration::from_millis(50), "current fold took {cold:?}");
        let live: Vec<_> = (10_002..=11_001).map(|i| switch(i, BODY, &format!("m{}", i % 500))).collect();
        let start = std::time::Instant::now();
        for o in &live {
            assert!(index.append(o));
        }
        let append = start.elapsed();
        eprintln!("current 10,000 switches: {cold:?}; 1,000 live appends: {append:?}");
        assert!(append < std::time::Duration::from_millis(100));
    }
}
