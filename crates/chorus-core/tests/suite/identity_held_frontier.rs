//! I2a2a S1 (the held ledger folds its frontier): over random logs, for every prefix, the frontier
//! fold equals the whole fold or says `NeedsWhole`, on every field the server reads.
//!
//! The evidence is what the server stores after each op (`front_held`, `identity_ledger_win`, the
//! checkpoint): no `judged`, `through_seq` set. Each step checks the write (the frontier of the log
//! with the new op, under the evidence from before it) and the read after it (under the new evidence).
//! `each_frontier_rule_is_needed` takes the rules of `held::fold_frontier` out one at a time and
//! expects this check to fail; the guard was checked the same way by hand (report, I2a2a S1).
//!
//! `HELD_FRONTIER_CASES=20000` runs more histories; `HELD_FRONTIER_SEED=17` runs one, printing it.

use chorus_core::hlc::Hlc;
use chorus_core::identity::held::{self, Evidence, Ledger, NeedsWhole, Part};
use chorus_core::map::Set;
use chorus_core::op::Op;
use serde_json::{Value, json};

const ACCT: &str = "0192f8c2-0000-7000-8000-0000000000a1";
const FRONT: &str = "0192f8c2-0000-7000-8000-0000000000f1";
const MEMBERS: [&str; 5] = ["m0", "m1", "m2", "m3", "m4"];
const STEPS: u64 = 30;

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }
    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len() as u64) as usize]
    }
}

fn id(n: u64) -> String {
    format!("0192f8c2-0000-7000-8000-{n:012x}")
}

fn remap_entity(k: u64) -> String {
    format!("0192f8c2-0000-7000-8001-{k:012x}")
}

/// Which rule of `held::fold_frontier` the reference selection leaves out (`each_frontier_rule_is_needed`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Without {
    Nothing,
    Rule(u8),
}

/// The frontier as the server's loader chooses it (`held::load_frontier`), written out again from
/// the rules so that the loader can be checked against it.
fn frontier(log: &[Op], ev: &Evidence, unproven: &Set<String>, without: Without) -> Vec<Op> {
    let skip = |r: u8| without == Without::Rule(r);
    let through = ev.through_seq.unwrap_or(i64::MIN);
    let is_unproven =
        |o: &Op| unproven.contains(&o.id) || o.seq.is_some_and(|s| held::in_ranges(&ev.unproven_ranges, s));
    let mut named: Set<String> = Set::new();
    if !skip(1) {
        named.extend(ev.t_held_op.iter().cloned());
        for p in ev.items.values() {
            named.insert(p.op_id.clone());
            named.insert(p.decided_by.clone());
        }
        named.extend(ev.applied.iter().cloned());
        named.extend(ev.ever_won.iter().cloned());
    }
    let mut set: Set<String> = log
        .iter()
        .filter(|o| {
            named.contains(&o.id)
                || (!skip(2)
                    && (matches!(o.kind.as_str(), "remap.create" | "remap.reverse")
                        || o.kind == "pref.set"
                        || (o.kind.starts_with("front.") && (o.v != 1 || is_unproven(o)))))
                || (!skip(3) && o.seq.is_none_or(|s| s > through))
        })
        .map(|o| o.id.clone())
        .collect();
    loop {
        let mut more: Vec<String> = Vec::new();
        for o in log.iter().filter(|o| set.contains(&o.id)) {
            if !skip(4) {
                more.extend(held::frontier_names(o));
            }
        }
        if !skip(5) {
            for o in log {
                let target = o.payload.get("target_op_id").and_then(Value::as_str);
                if o.kind.starts_with("front.")
                    && target.is_some_and(|t| {
                        set.contains(t) && log.iter().any(|x| x.id == t && x.kind.starts_with("front."))
                    })
                {
                    more.push(o.id.clone());
                }
            }
        }
        let before = set.len();
        set.extend(more.into_iter().filter(|m| log.iter().any(|o| o.id == *m)));
        if set.len() == before {
            break;
        }
    }
    log.iter().filter(|o| set.contains(&o.id)).cloned().collect()
}

/// What the server keeps of a ledger, as `held::validate_bindings` reads it back.
fn stored(l: &Ledger, log: &[Op], unproven: &Set<String>, fence: i64) -> Evidence {
    Evidence {
        t_held_op: l.evidence.t_held_op.clone(),
        t_held: l.evidence.t_held,
        t_held_unproven: l.evidence.t_held_unproven,
        through_seq: l.through,
        erase_fence_seq: fence,
        quarantined: false,
        unproven_ranges: held::merge_ranges(log.iter().filter(|o| unproven.contains(&o.id)).filter_map(|o| o.seq)),
        judged: Default::default(),
        before: Default::default(),
        items: l.evidence.items.clone(),
        applied: l.evidence.applied.clone(),
        ever_won: l.evidence.ever_won.clone(),
    }
}

/// Every field of a ledger a reader of the server uses (design §11).
fn same(f: &Ledger, w: &Ledger) -> Result<(), String> {
    let fields: [(&str, Value, Value); 14] = [
        ("t_held", json!(f.t_held), json!(w.t_held)),
        ("items", json!(f.items), json!(w.items)),
        ("outcomes", json!(f.outcomes), json!(w.outcomes)),
        ("mask", json!(f.mask), json!(w.mask)),
        ("publication (a)", json!(f.pub_without_unproven), json!(w.pub_without_unproven)),
        ("publication (b)", json!(f.pub_with_unproven), json!(w.pub_with_unproven)),
        ("remap_out", json!(f.remap_out), json!(w.remap_out)),
        ("excluded_reversals", json!(f.excluded_reversals), json!(w.excluded_reversals)),
        ("reversed_overrides", json!(f.reversed_overrides), json!(w.reversed_overrides)),
        ("applied", json!(f.evidence.applied), json!(w.evidence.applied)),
        ("ever_won", json!(f.evidence.ever_won), json!(w.evidence.ever_won)),
        ("through", json!(f.through), json!(w.through)),
        ("quarantined", json!(f.quarantined), json!(w.quarantined)),
        (
            "turn-on",
            json!([f.evidence.t_held_op, f.evidence.t_held, f.evidence.t_held_unproven, f.evidence.items]),
            json!([w.evidence.t_held_op, w.evidence.t_held, w.evidence.t_held_unproven, w.evidence.items]),
        ),
    ];
    for (name, a, b) in fields {
        if a != b {
            return Err(format!("{name}: frontier {a} whole {b}"));
        }
    }
    if !f.never_applied.is_empty() {
        return Err(format!("a frontier fold let {:?} be erased", f.never_applied));
    }
    Ok(())
}

struct Gen {
    r: Rng,
    n: u64,
    seq: i64,
    log: Vec<Op>,
    unproven: Set<String>,
    /// presence ops: `(id, front, legacy)`, including those not arrived yet
    fronts: Vec<(String, String, bool)>,
    /// v2 replacements, including those not arrived yet
    replacements: Vec<String>,
    remaps: Vec<String>,
    /// ops built, named by something already, still to arrive
    pending: Vec<Op>,
    legacy_only: bool,
    restoring: u64,
}

impl Gen {
    fn op(&mut self, kind: &str, v: u32, entity: Option<&str>, payload: Value) -> Op {
        self.n += 1;
        let n = self.n;
        let back = self.r.below(4) * 3000;
        serde_json::from_value(json!({
            "id": id(n), "kind": kind, "v": v, "scope": format!("account:{ACCT}"), "entity_id": entity,
            "hlc": Hlc::new(n * 1000 - back.min(n * 1000), self.r.below(2) as u16, 1),
            "device_at": n * 1000 - back.min(n * 1000), "seen_seq": 0,
            "device_id": if self.r.one_in(2) { "pc" } else { "phone" }, "payload": payload,
        }))
        .unwrap()
    }

    fn member(&mut self) -> String {
        self.r.pick(&MEMBERS).to_string()
    }

    fn presence(&mut self) -> Op {
        let m = self.member();
        let at = (self.n as i64) * 1000 - (self.r.below(5) as i64) * 2500;
        let o = if self.legacy_only || self.r.one_in(3) {
            let e = json!({"subject_type": "member", "subject_id": m, "level": "front"});
            let mut o = self.op("front.switch", 1, Some(ACCT), json!({"entries": [e]}));
            o.device_at = at;
            o
        } else {
            let front = if self.r.one_in(3) { FRONT } else { ACCT };
            let e = json!({"subject_type": "member", "subject_id": m, "layer_id": "front"});
            let p = if self.r.one_in(5) {
                json!({"action": "add", "effective_at": at, "entry": e})
            } else {
                json!({"action": "switch", "effective_at": at, "entries": [e]})
            };
            self.op("front.change", 1, Some(front), p)
        };
        let front = o.entity_id.clone().unwrap_or_else(|| ACCT.into());
        self.fronts.push((o.id.clone(), front, o.kind == "front.switch"));
        o
    }

    fn correction(&mut self) -> Option<Op> {
        if self.fronts.is_empty() {
            return None;
        }
        let (target, front, legacy) = self.r.pick(&self.fronts).clone();
        Some(self.correction_of(target, front, legacy))
    }

    fn correction_of(&mut self, target: String, front: String, legacy: bool) -> Op {
        let action = *self.r.pick(&["retract", "unretract", "amend", "amend"]);
        let m = self.member();
        match (legacy, action) {
            (true, "amend") => {
                let e = json!({"subject_type": "member", "subject_id": m, "level": "front"});
                let at = (self.n as i64) * 1000 - 4000;
                self.op("front.amend", 1, None, json!({"target_op_id": target, "entries": [e], "occurred_at": at}))
            }
            (true, _) => self.op(&format!("front.{action}"), 1, None, json!({"target_op_id": target})),
            (false, "amend") => {
                let e = json!({"subject_type": "member", "subject_id": m, "layer_id": "front"});
                self.op(
                    "front.change",
                    1,
                    Some(&front),
                    json!({"action": "amend", "target_op_id": target, "entries": [e]}),
                )
            }
            (false, _) => self.op("front.change", 1, Some(&front), json!({"action": action, "target_op_id": target})),
        }
    }

    fn remap(&mut self) -> Op {
        let k = self.r.below(3);
        let entity = remap_entity(k);
        let i = self.r.below(5) as usize;
        let (a, b, c) = (MEMBERS[i], MEMBERS[(i + 1) % 5], MEMBERS[(i + 2) % 5]);
        let (from, to) = if self.r.one_in(3) { (json!([a, b]), json!([c])) } else { (json!([a]), json!([b, c])) };
        let at = (self.r.below(30) as i64) * 1000;
        let p = json!({"effective_at": at, "scope": "partial",
            "entries": [{"id": "e1", "from": from, "to": to, "mode": "recreated", "past": "heirs"}]});
        let mut o = self.op("remap.create", 1, Some(&entity), p);
        self.remaps.push(o.id.clone());
        // a device that had not seen the switches made meanwhile
        o.seen_seq = if self.r.one_in(2) { 0 } else { self.seq };
        o
    }

    fn item(&mut self) -> Option<String> {
        let mut ops: Vec<String> = self.fronts.iter().map(|f| f.0.clone()).collect();
        // a held remap applied, discarded, applied again: remaps are decided often
        for _ in 0..3 {
            ops.extend(self.remaps.iter().cloned());
        }
        if ops.is_empty() {
            return None;
        }
        let op = self.r.pick(&ops).clone();
        let part = if self.remaps.contains(&op) {
            self.r.pick(&[Part::Whole, Part::Whole, Part::Restored]).clone()
        } else {
            self.r.pick(&[Part::Lineage, Part::Lineage, Part::Restored, Part::Whole]).clone()
        };
        Some(held::item_id(&op, &part))
    }

    fn resolution(&mut self) -> Option<Op> {
        let item = self.item()?;
        let lineage = item.ends_with("#lineage");
        let restored = item.ends_with("#restored");
        let choice = if restored {
            *self.r.pick(&["apply", "discard", "hold"])
        } else if lineage {
            *self.r.pick(&["replaced", "replaced", "discard", "hold", "erase"])
        } else {
            *self.r.pick(&["apply", "apply", "discard", "hold", "erase"])
        };
        let mut p = json!({"review_id": item, "resolution": choice});
        if choice == "replaced" {
            // `by` names a replacement, one not here yet, or an ordinary op
            let by = match self.r.below(4) {
                0 if !self.fronts.is_empty() => vec![self.r.pick(&self.fronts).0.clone()],
                1 => {
                    let rep = self.replacement(&item);
                    let by = vec![rep.id.clone()];
                    self.pending.push(rep);
                    by
                }
                _ if !self.replacements.is_empty() => vec![self.r.pick(&self.replacements).clone()],
                _ => Vec::new(),
            };
            p["by"] = json!(by);
        }
        if choice == "discard" && item.starts_with("held:") && !item.contains('#') && self.r.one_in(3) {
            p["companion_action"] = json!("release");
        }
        Some(self.op("front.review_resolve", 2, None, p))
    }

    fn replacement(&mut self, item: &str) -> Op {
        let m = self.member();
        let e = json!({"subject_type": "member", "subject_id": m, "layer_id": "front"});
        let at = (self.n as i64) * 1000 - 2000;
        let p =
            json!({"action": "switch", "history_only": true, "effective_at": at, "entries": [e], "replaces": [item]});
        let o = self.op("front.change", 2, Some(ACCT), p);
        self.replacements.push(o.id.clone());
        o
    }

    fn holds(&mut self, on: bool) -> Op {
        self.op("pref.set", 1, None, json!({"device": "", "key": "identity.holds_on", "value": on}))
    }

    /// One op of the account, or something that names an op still to come.
    fn draw(&mut self, on_at: bool) -> Op {
        if on_at {
            return self.holds(true);
        }
        if !self.pending.is_empty() && self.r.one_in(3) {
            let i = self.r.below(self.pending.len() as u64) as usize;
            return self.pending.remove(i);
        }
        if self.legacy_only {
            return match self.r.below(6) {
                0 => self.correction().unwrap_or_else(|| self.presence()),
                _ => self.presence(),
            };
        }
        match self.r.below(24) {
            0..=6 => self.presence(),
            7..=9 => self.correction().unwrap_or_else(|| self.presence()),
            // an amend, a retraction or a decision before its target
            10 => {
                let target = self.presence();
                let (id, front, legacy) = self.fronts.last().cloned().unwrap();
                let early = if self.r.one_in(2) {
                    self.correction_of(id, front, legacy)
                } else {
                    let part = self.r.pick(&[Part::Lineage, Part::Restored, Part::Whole]).clone();
                    let choice =
                        if part == Part::Lineage { "hold" } else { *self.r.pick(&["apply", "discard", "hold"]) };
                    let p = json!({"review_id": held::item_id(&id, &part), "resolution": choice});
                    self.op("front.review_resolve", 2, None, p)
                };
                self.pending.push(target);
                early
            }
            11..=13 => self.remap(),
            14 | 15 if !self.remaps.is_empty() => {
                let k = self.r.below(3);
                let reversed = self.r.one_in(2);
                self.op("remap.reverse", 1, Some(&remap_entity(k)), json!({"reversed": reversed}))
            }
            16..=19 => self.resolution().unwrap_or_else(|| self.presence()),
            20 => match self.item() {
                Some(item) if !item.ends_with("#restored") => self.replacement(&item),
                _ => self.presence(),
            },
            21 => {
                let p = match self.r.below(3) {
                    0 => json!({"name": format!("Name{}", self.n)}),
                    1 => json!({"notification_layers": ["front"]}),
                    _ => json!({"deleted": false}),
                };
                self.op("front.define", 1, Some(FRONT), p)
            }
            22 => {
                let on = self.r.one_in(2);
                self.holds(on)
            }
            _ => self.presence(),
        }
    }

    fn purge(&mut self) -> Option<String> {
        let candidates: Vec<usize> =
            (0..self.log.len()).filter(|&i| !chorus_core::op::is_purged(&self.log[i].payload)).collect();
        if candidates.is_empty() {
            return None;
        }
        let i = *self.r.pick(&candidates);
        let o = &mut self.log[i];
        o.payload = if o.kind == "pref.set" {
            json!({"purged": true, "key": o.payload["key"]})
        } else {
            json!({"purged": true})
        };
        Some(o.id.clone())
    }
}

#[derive(Default, Debug)]
struct Seen {
    writes: u64,
    reads: u64,
    needs_whole: std::collections::BTreeMap<String, u64>,
    items: u64,
    unproven: u64,
    purged: u64,
    early: u64,
    /// Asked of one op whether it may be erased: it may, it may not.
    asked: [u64; 2],
}

/// Whether a write of `o` may need the whole log: a remap, or a decision that can let a held remap
/// apply. Undo, edits, switches and decisions about switches never do.
fn may_need_whole(o: &Op, log: &[Op]) -> bool {
    let names_remap =
        held::frontier_names(o).iter().any(|n| log.iter().any(|x| x.id == *n && x.kind.starts_with("remap.")));
    o.kind.starts_with("remap.") || (o.kind.starts_with("front.") && o.v == 2 && names_remap)
}

fn history(seed: u64, without: Without, verbose: bool, seen: &mut Seen) -> Result<(), String> {
    let mut g = Gen {
        r: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
        n: 0x100,
        seq: 0,
        log: Vec::new(),
        unproven: Set::new(),
        fronts: Vec::new(),
        replacements: Vec::new(),
        remaps: Vec::new(),
        pending: Vec::new(),
        legacy_only: false,
        restoring: 0,
    };
    g.legacy_only = g.r.one_in(6);
    let on_at = g.r.below(6);
    let fence = if g.r.one_in(4) { g.r.below(20) as i64 } else { 0 };
    let mut ev: Option<Evidence> = None;
    let mut purged = false;
    for step in 0..STEPS {
        let mut o = g.draw(step == on_at);
        g.seq += 1;
        o.seq = Some(g.seq);
        // restored ops, sometimes in long runs
        if g.restoring == 0 && g.r.one_in(12) {
            g.restoring = if g.r.one_in(3) { 6 } else { 1 };
        }
        if g.restoring > 0 {
            g.restoring -= 1;
            g.unproven.insert(o.id.clone());
            seen.unproven += 1;
        }
        let early = held::frontier_names(&o).iter().any(|n| g.pending.iter().any(|p| p.id == *n));
        seen.early += u64::from(early);
        if verbose {
            println!(
                "  seq={} unproven={} {} v{} {} {}",
                g.seq,
                g.unproven.contains(&o.id),
                o.kind,
                o.v,
                o.id,
                o.payload
            );
        }
        g.log.push(o.clone());
        let tag = |what: &str| format!("seed {seed} step {step} ({} v{} {}): {what}", o.kind, o.v, o.id);
        let Some(old) = ev.clone() else {
            // the turn-on folds the whole log once
            let first = Evidence { erase_fence_seq: fence, ..Default::default() };
            let l = held::fold_with_unproven(ACCT, &g.log, &first, &g.unproven);
            if l.t_held.is_some() {
                ev = Some(stored(&l, &g.log, &g.unproven, fence));
            }
            continue;
        };
        // an op the server does not hand the ledger (`held::is_held_relevant_op`) moves no evidence
        let relevant = o.kind != "pref.set" || o.payload["value"] == true;
        let whole = held::restore_evidence(ACCT, &g.log, &old, &g.unproven);
        let part = held::restore_frontier(ACCT, &frontier(&g.log, &old, &g.unproven, without), &old, &g.unproven);
        let whole = match (whole, part) {
            (Err(a), Err(b)) if a == b => return Ok(()), // the server quarantines here
            (Err(a), b) => return Err(tag(&format!("the whole fold refused ({a}), the frontier gave {b:?}"))),
            (Ok(_), Err(b)) => return Err(tag(&format!("the frontier refused ({b}), the whole fold did not"))),
            (Ok(w), Ok(Err(NeedsWhole))) => {
                *seen.needs_whole.entry(o.kind.clone()).or_default() += 1;
                if !may_need_whole(&o, &g.log) {
                    return Err(tag("an op that reads no switch needed the whole log"));
                }
                w
            }
            (Ok(w), Ok(Ok(f))) => {
                same(&f, &w).map_err(|e| tag(&format!("write: {e}")))?;
                w
            }
        };
        seen.writes += 1;
        if !purged {
            // with nothing purged, the evidence adds nothing the log does not say (design §11)
            let empty = Evidence { erase_fence_seq: fence, ..Default::default() };
            let replay = held::fold_with_unproven(ACCT, &g.log, &empty, &g.unproven);
            let replay = Ledger { through: whole.through, ..replay };
            same(&Ledger { never_applied: Default::default(), ..whole.clone() }, &replay)
                .map_err(|e| tag(&format!("replay: {e}")))?;
        }
        if relevant {
            ev = Some(stored(&whole, &g.log, &g.unproven, fence));
        }
        let now = ev.clone().unwrap();
        if g.r.one_in(12) && g.purge().is_some() {
            purged = true;
            seen.purged += 1;
        }
        // a device chooses the same frontier from its log as the server's loader (step 4 review M4)
        if without == Without::Nothing {
            let refs: Vec<&Op> = g.log.iter().collect();
            let device: Vec<&str> = held::frontier_of(&refs, &now, &g.unproven).iter().map(|o| o.id.as_str()).collect();
            let reference = frontier(&g.log, &now, &g.unproven, without);
            let reference: Vec<&str> = reference.iter().map(|o| o.id.as_str()).collect();
            if device != reference {
                return Err(tag(&format!("device frontier {device:?}, reference {reference:?}")));
            }
        }
        // a read after the op
        let whole = held::restore_evidence(ACCT, &g.log, &now, &g.unproven);
        let part = held::restore_frontier(ACCT, &frontier(&g.log, &now, &g.unproven, without), &now, &g.unproven);
        match (whole, part) {
            (Err(a), Err(b)) if a == b => return Ok(()),
            (Ok(w), Ok(Ok(f))) => {
                same(&f, &w).map_err(|e| tag(&format!("read: {e}")))?;
                // what may be erased is a held op that nothing applied and no other op names
                for asked in w.items.iter().map(|i| &i.op_id).collect::<Set<_>>() {
                    let may = w.never_applied.contains(asked);
                    let named = g.log.iter().any(|p| {
                        p.id != *asked && p.kind != "front.review_resolve" && p.payload.to_string().contains(&**asked)
                    });
                    if may && (named || now.applied.contains(asked) || g.unproven.contains(asked)) {
                        return Err(tag(&format!("{asked} may be erased")));
                    }
                    seen.asked[usize::from(!may)] += 1;
                }
                if let Some(id) = w.never_applied.iter().find(|id| w.items.iter().all(|i| i.op_id != **id)) {
                    return Err(tag(&format!("{id} may be erased and is not held")));
                }
                seen.items += w.items.len() as u64;
            }
            (w, f) => {
                return Err(tag(&format!("read: whole {:?}, frontier {:?}", w.map(|_| ()), f.map(|f| f.map(|_| ())))));
            }
        }
        seen.reads += 1;
    }
    Ok(())
}

fn cases() -> u64 {
    std::env::var("HELD_FRONTIER_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(1500)
}

#[test]
fn the_frontier_fold_is_the_whole_fold_or_says_so() {
    if let Ok(seed) = std::env::var("HELD_FRONTIER_SEED") {
        let mut seen = Seen::default();
        let got = history(seed.parse().unwrap(), Without::Nothing, true, &mut seen);
        println!("{seen:?}");
        got.unwrap();
        return;
    }
    let mut seen = Seen::default();
    let failed: Vec<String> =
        (1..=cases()).filter_map(|s| history(s, Without::Nothing, false, &mut seen).err()).collect();
    println!("{seen:?}");
    assert!(failed.is_empty(), "{} histories failed:\n{}", failed.len(), failed.join("\n"));
    // the histories reach what they are for
    assert!(seen.reads > cases() * 10 && seen.items > cases(), "{seen:?}");
    assert!(seen.asked.iter().all(|n| *n > cases()), "{seen:?}");
    assert!(seen.unproven > cases() && seen.purged > cases() / 4 && seen.early > cases() / 4, "{seen:?}");
    assert!(seen.needs_whole.get("remap.create").is_some_and(|&n| n > cases() / 10), "{seen:?}");
}

/// Each rule of the frontier holds an op some history needs: without it the check above fails.
#[test]
fn each_frontier_rule_is_needed() {
    for rule in 1..=5 {
        let mut seen = Seen::default();
        let caught = (1..=cases()).find(|&s| history(s, Without::Rule(rule), false, &mut seen).is_err());
        assert!(caught.is_some(), "nothing needs rule {rule} of the frontier");
    }
}
