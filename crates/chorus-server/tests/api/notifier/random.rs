//! The promise of NOTIFICATIONS.md §5 over random histories: no follower, and no space, sees anybody come or go
//! before the change that did it has had its own whole delay. The test keeps its own account of who came and went
//! when, from the account's front before and after each op, and asks the notifier for nothing but what is shown.

use std::collections::BTreeMap;

use chorus_core::identity::held::{Part, item_id};
use chorus_server::held;

use super::*;

/// The friend's delay, and the space's.
const WHOLE: i64 = SETTLE + 30 * MINUTE;
const SPACE: i64 = SETTLE + 15 * MINUTE;
/// What `extra_delay` adds to either.
const EXTRA: i64 = HOUR;
const NAMES: [&str; 4] = ["Kai", "June", "Rin", "Lee"];

/// Somebody came or went.
#[derive(Clone, Debug)]
struct Turn {
    here: bool,
    /// the op that did it, or the one it corrected
    op: String,
    told_at: i64,
    /// the space may learn it from then on
    space: i64,
    /// when it happened; for a correction, when it was made
    happened: i64,
    /// the friend may learn it from then on
    due: i64,
    /// a correction brought in somebody the friend was not to be told of (D-531): the next switch does
    unsaid: bool,
    /// the switch that did, after which an undo of it leaves them unsaid again
    said_by: String,
    /// the op that they are here or gone by: one before it, if a correction gave that back
    by: String,
    /// by the op itself, not by a correction of it
    itself: bool,
    /// …which has been undone since
    undone: bool,
    /// when the friend and the space may be told of the switches and corrections since that left them as they were.
    /// `None`: that switch had nothing to tell the friend, who has the usual delay should it count one day, from then on
    also: Vec<(Option<i64>, i64)>,
}

/// A switch sent with `now`: it tells all that waited before it (D-550), as long as it stands.
struct Now {
    op: String,
    told_at: i64,
    happened: i64,
}

#[derive(Default)]
struct Person {
    turns: Vec<Turn>,
    /// what the friend sees, since when, and the turn that told it (`sequence`)
    shown: bool,
    since: i64,
    told: usize,
    /// what the space sees, and since when
    in_space: bool,
    space_since: i64,
}

/// What an op is, as the friend is promised.
enum Kind {
    /// A switch, when it happened, and its alert.
    Real(i64, &'static str),
    /// An undo of that op.
    Undo(String),
    /// That op after all, which had asked for this alert.
    Redo(&'static str),
    /// Any other correction.
    Amend,
}

/// What happened, for a failure to tell.
#[derive(Default)]
struct Log {
    lines: Vec<String>,
    /// each id and what to call it
    names: Vec<(String, String)>,
}

impl Log {
    /// The last of it, in words.
    fn said(&self) -> String {
        let last = self.lines[self.lines.len().saturating_sub(16)..].join("\n");
        self.names.iter().fold(last, |text, (id, name)| text.replace(id, name))
    }
}

struct History {
    w: World,
    collapse: bool,
    people: BTreeMap<String, Person>,
    /// who was in front after each switch that told the friend something
    told_of: BTreeMap<String, Vec<String>>,
    nows: Vec<Now>,
    /// whom a held switch that is let in or placed now names: it tells of nobody else (D-531)
    names: Option<Vec<String>>,
    log: Log,
    /// how often the friend saw somebody come or go
    seen: usize,
    /// how many alerts they got
    alerts: usize,
}

impl History {
    fn front(&self) -> Vec<String> {
        let current = chorus_server::fronts::current(&self.w.c, &self.w.sys).unwrap();
        let here = notifier::front_presence(&self.w.c, &self.w.sys, current.as_ref(), "").unwrap();
        here.into_iter().map(|p| p.subject_id).collect()
    }

    /// The front is what an op accepted at `at` made of it: whoever came or went did so by this op.
    fn told(&mut self, op: &str, kind: &Kind, at: i64) {
        let front = self.front();
        let whole = at + WHOLE;
        let news = |(id, p): (&String, &Person)| match p.turns.last() {
            Some(last) => last.unsaid || last.here != front.contains(id),
            None => front.contains(id),
        };
        if matches!(kind, Kind::Real(..)) && self.people.iter().any(news) {
            self.told_of.insert(op.into(), front.clone());
        }
        match kind {
            Kind::Real(happened, "now") => {
                self.nows.push(Now { op: op.into(), told_at: at, happened: *happened });
            }
            Kind::Undo(target) => self.nows.retain(|n| n.op != *target),
            _ => {}
        }
        let nows = &self.nows;
        let overridden = |t: &Turn| nows.iter().any(|n| n.told_at >= t.told_at && n.happened > t.happened);
        for (id, p) in &mut self.people {
            let here = front.contains(id);
            for t in p.turns.iter_mut().filter(|t| t.itself && t.op == op) {
                t.undone = matches!(kind, Kind::Undo(_)) || (t.undone && !matches!(kind, Kind::Redo(_)));
            }
            let was = p.turns.last();
            if was.map_or(here, |t| t.here != here) {
                let (op, said_by, by) = (op.to_string(), op.to_string(), op.to_string());
                let itself = matches!(kind, Kind::Real(..) | Kind::Redo(_));
                let (happened, space) = (at, at + SPACE);
                let mut turn = Turn {
                    here,
                    op,
                    told_at: at,
                    space,
                    happened,
                    due: whole,
                    unsaid: false,
                    said_by,
                    by,
                    itself,
                    undone: false,
                    also: Vec::new(),
                };
                match kind {
                    Kind::Real(happened, notify) => {
                        (turn.happened, turn.due) = (*happened, due(*happened, notify, at));
                        turn.space += if *notify == "extra_delay" { EXTRA } else { 0 };
                    }
                    // the friend is left with what they would have had without it: a reveal still to come
                    // waits again as it did
                    Kind::Undo(_) | Kind::Amend => {
                        let by = |t: &Turn| matches!(kind, Kind::Undo(target) if t.itself && t.op == *target);
                        let until = p.turns.iter().rposition(by).unwrap_or(p.turns.len());
                        let like = || p.turns[..until].iter().rev().filter(|t| t.here == here);
                        let before = like().next();
                        // (given back by an undo is only whom that op itself took away)
                        let gives = was.is_some_and(by);
                        // (who the friend sees stays, and is no news)
                        let said = gives && before.is_some_and(|t| !t.unsaid && !t.undone);
                        turn.unsaid = here && !p.shown && !said;
                        // the one that stands, if it was not told yet
                        let one = |since: i64| like().find(|t| !t.undone && since < t.told_at).or(before);
                        let own = |t: &Turn, ours: i64| if t.undone || overridden(t) { ours.min(t.due) } else { t.due };
                        if let Some(t) = one(p.since).filter(|t| p.shown != here && p.since < t.told_at) {
                            turn.due = t.also.iter().map(|(due, _)| due.unwrap_or(whole)).fold(own(t, whole), i64::min);
                            turn.happened = t.happened;
                            turn.by.clone_from(&t.by);
                        }
                        let waits = |t: &&Turn| gives && !t.undone && p.in_space != here && p.space_since < t.told_at;
                        if let Some(t) = one(p.space_since).filter(waits).filter(|t| !overridden(t)) {
                            turn.space = t.also.iter().map(|(_, due)| *due).fold(t.space, i64::min).max(space);
                        }
                    }
                    // (it gives back only whom it told of itself)
                    Kind::Redo(notify) => {
                        turn.unsaid =
                            here && !p.shown && !self.told_of.get(&turn.op).is_some_and(|front| front.contains(id));
                        // (it asks again for what it had asked for, if nobody was told of it)
                        let same = |t: &&Turn| t.itself && t.op == turn.op && t.here == here;
                        let first = p.turns.iter().rev().find(same);
                        let waited = first.is_some_and(|t| p.shown != here && p.since < t.told_at);
                        turn.due = match *notify {
                            "now" => at + SETTLE,
                            "extra_delay" if waited => whole + EXTRA,
                            _ => whole,
                        };
                        turn.space += if *notify == "extra_delay" { EXTRA } else { 0 };
                    }
                }
                p.turns.push(turn);
            } else if let (Kind::Real(happened, notify), Some(was)) = (kind, p.turns.last_mut()) {
                let extra = if *notify == "extra_delay" { EXTRA } else { 0 };
                let told = self.told_of.contains_key(op);
                was.also.push((told.then(|| due(*happened, notify, at)), at + SPACE + extra));
                // `now` tells all that waited before it too (D-550), and in a space drops an extra delay
                if *notify == "now" && was.happened < *happened {
                    was.space = was.space.min(at + SPACE);
                }
                let says = was.unsaid && self.names.as_ref().is_none_or(|names| names.contains(id));
                if says {
                    was.happened = *happened;
                }
                if says || (*notify == "now" && was.happened < *happened) {
                    was.due = was.due.min(due(*happened, notify, at));
                    (was.unsaid, was.said_by) = (false, op.into());
                }
            } else if let (Kind::Redo(notify), Some(was)) = (kind, p.turns.last_mut()) {
                was.also.push((Some(if *notify == "now" { at + SETTLE } else { whole }), at + SPACE));
            } else if let (Kind::Amend, Some(was)) = (kind, p.turns.last_mut()) {
                was.also.push((Some(whole), at + SPACE));
            } else if let (Kind::Undo(target), Some((was, before))) = (kind, p.turns.split_last_mut()) {
                let seen = p.shown && p.since >= was.told_at;
                was.unsaid |= here && !seen && was.said_by == *target;
                if was.by == *target {
                    // another change did it too, with its own delay, and nobody knows here when that one happened
                    was.happened = i64::MIN;
                    was.due = was.also.iter().map(|(due, _)| due.unwrap_or(whole)).fold(was.due, i64::min);
                    was.space = was.also.iter().map(|(_, due)| *due).fold(was.space, i64::min);
                    // what that one was to tell waits again
                    let before = before.iter().rev().find(|t| t.here == here && !t.undone);
                    if let Some(t) = before.filter(|t| p.shown != here && p.since < t.told_at) {
                        was.due = was.due.min(t.due);
                        was.space = was.space.min(t.space);
                    }
                } else {
                    was.also.push((Some(whole), at + SPACE));
                }
            }
        }
    }

    /// The worker runs whenever something is due, until `to`.
    fn runs(&mut self, from: i64, to: i64) {
        let next = "SELECT min(due) FROM (
            SELECT due_at due FROM notification WHERE kind = 'switch' AND delivered_at IS NULL AND cancelled_at IS NULL
            UNION ALL SELECT due_at FROM space_front_view WHERE due_at IS NOT NULL)";
        while let Some(at) =
            self.w.c.query_row(next, [], |r| r.get::<_, Option<i64>>(0)).unwrap().filter(|at| *at <= to)
        {
            // (an undo can give back a reveal that is overdue)
            let at = at.max(from);
            notifier::process_due(&self.w.c, at).unwrap();
            self.look(at);
        }
    }

    fn look(&mut self, at: i64) {
        let space: Option<String> =
            self.w.c.query_row("SELECT entries FROM space_front_view", [], |r| r.get(0)).unwrap_or_default();
        let view = self.w.view();
        self.alerted(&view, at);
        for (id, p) in &mut self.people {
            let name = NAMES.iter().find(|n| self.w.id_of(n) == *id).unwrap();
            let shown = view.iter().any(|n| n == name);
            if shown != p.shown {
                self.seen += 1;
                let by = if self.collapse {
                    // Only the last turn counts. But who a correction brought back unsaid (D-531) still goes with
                    // the change that took them out before: too little is shown then, and not too soon.
                    let unsaid = |(n, t): &(usize, &Turn)| !shown && t.here && (t.unsaid || *n == 0);
                    // What was undone before the last turn told nothing in the end.
                    let undone = |(n, t): &(usize, &Turn)| *n > 0 && t.undone;
                    let turns = p.turns.iter().rev().enumerate().filter(|t| !unsaid(t) && !undone(t));
                    let mut last = turns.map(|(_, t)| t).take_while(|t| t.here == shown);
                    last.any(|t| t.due <= at).then_some(p.turns.len())
                } else {
                    let ready = |t: &Turn| t.here == shown && t.due <= at;
                    p.turns.iter().skip(p.told).position(ready).map(|n| p.told + n + 1)
                };
                let Some(by) = by else {
                    let what = if shown { "comes" } else { "goes" };
                    let turns: Vec<String> = p.turns.iter().rev().take(4).map(|t| format!("{t:?}")).collect();
                    panic!("{name} {what} too soon at {}\n{}\n{}", minutes(at), self.log.said(), turns.join("\n"));
                };
                (p.shown, p.since, p.told) = (shown, at, by);
            }
            let there = space.as_ref().is_some_and(|s| s.contains(id.as_str()));
            if there != p.in_space {
                let last = p.turns.last().unwrap();
                let log = self.log.said();
                assert_eq!(last.here, there, "the space, {name}, at {}\n{log}", minutes(at));
                assert!(last.space <= at, "the space sees {name} too soon at {}\n{log}", minutes(at));
                (p.in_space, p.space_since) = (there, at);
            }
        }
    }

    /// An alert says what the friend sees now that they didn't: who is in front, and who left. (Whether there should
    /// have been one is not asked.)
    fn alerted(&mut self, view: &[String], at: i64) {
        let list = notifier::list(&self.w.c, &self.w.friend, 1_000).unwrap();
        let texts: Vec<&str> = list["items"].as_array().unwrap().iter().filter_map(|i| i["text"].as_str()).collect();
        let new = texts.len() - std::mem::replace(&mut self.alerts, texts.len());
        // (of several at once, the friend sees only what is left of them)
        if new != 1 {
            return;
        }
        let log = format!("{}, at {}, seeing {view:?}\n{}", texts[0], minutes(at), self.log.said());
        let before = |name: &str| self.people[&self.w.id_of(name)].shown;
        let turned = NAMES.iter().any(|n| before(n) != view.iter().any(|v| v == n));
        // (a held switch can bring in others)
        assert!(turned || ["Old", "Heir"].iter().any(|n| texts[0].contains(n)), "an alert of nothing: {log}");
        for part in texts[0].split(" · ") {
            for name in NAMES.iter().filter(|n| part.contains(*n)) {
                let here = view.iter().any(|v| v == name);
                let right = if part.ends_with("left") { !here && before(name) } else { here && !before(name) };
                assert!(right, "an alert that is wrong about {name}: {log}");
            }
        }
    }

    /// Everything is told: the space sees who is in front, and the friend too, but for who was not to be told (D-531).
    fn ends(&self) {
        let front = self.front();
        for (id, p) in &self.people {
            let name = NAMES.iter().find(|n| self.w.id_of(n) == *id).unwrap();
            let here = front.contains(id);
            let (last, log) = (p.turns.last(), self.log.said());
            assert_eq!(p.in_space, here, "the space and {name} in the end\n{log}");
            let unsaid = here && last.is_some_and(|t| t.unsaid);
            assert!(p.shown == here || unsaid, "the friend sees {name}: {}, in the end\n{log}\n{last:?}", p.shown);
        }
    }
}

/// Minutes since the start.
fn minutes(at: i64) -> String {
    format!("{:.2}", (at - NOW) as f64 / MINUTE as f64)
}

/// When a switch may be told that happened at `happened` and reached the server at `at`.
fn due(happened: i64, notify: &str, at: i64) -> i64 {
    let extra = if notify == "extra_delay" { EXTRA } else { 0 };
    if notify == "now" { at + SETTLE } else { (happened + WHOLE + extra).max(at + SETTLE) }
}

/// One switch as the history remembers it.
#[derive(Clone)]
struct Told {
    id: String,
    notify: &'static str,
    undone: bool,
}

/// A held switch, and what was last decided about it.
struct Item {
    id: String,
    op: String,
    at: i64,
    who: Vec<String>,
}

const LIVE: usize = 0;
const FIX: usize = 1;
const LATE: usize = 2;
const EXTRA_DELAY: usize = 3;
const MISTAKE: usize = 4;
const UNDO: usize = 5;

fn history(seed: u64, named: bool, collapse: bool, held: bool, steps: usize) -> History {
    let _g = held.then(held::enable_ident3_for_test);
    let (mut w, kai, june) = slow_world(named);
    let [rin, lee, old] = ["Rin", "Lee", "Old"].map(|name| w.member(name, json!({"announce": "everyone"})));
    let stacking = if collapse { "collapse" } else { "sequence" };
    let hour = json!({"min_s": EXTRA / 1000, "max_s": EXTRA / 1000});
    w.rules(json!({"stacking": stacking, "allow_now": true, "extra_delay": hour}), NOW - 1_500);
    let rules = json!({"device": "", "key": "follow_ceiling", "value": {"levels": ["front"], "extra_delay": hour}});
    w.push_v("phone", ("pref.set", 1), None, rules, NOW - 1_400);
    w.shares_with_a_space();
    if held {
        w.held_review(named, false);
        let heir = w.member("Heir", json!({"announce": "everyone"}));
        let payload = json!({
            "effective_at": NOW - 9_000, "scope": "partial",
            "entries": [{"id": "e1", "from": [old], "to": [heir, kai], "mode": "recreated", "past": "heirs"}],
        });
        w.push_v("phone", ("remap.create", 1), Some(&new_id(4, [250; 10])), payload, NOW - 1_300);
    }
    let who = [kai, june, rin, lee];
    let people = who.iter().map(|id| (id.clone(), Person::default())).collect();
    let mut h = History {
        w,
        collapse,
        people,
        told_of: BTreeMap::new(),
        nows: Vec::new(),
        names: None,
        log: Log::default(),
        seen: 0,
        alerts: 0,
    };
    h.log.names = who.iter().zip(NAMES).map(|(id, name)| (id.clone(), name.to_string())).collect();
    let mut rng = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut next = move |n: u64| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng % n) as usize
    };
    let entry = |m: &str| json!({"subject_type": "member", "subject_id": m, "level": "front"});
    let (mut told, mut items): (Vec<Told>, Vec<Item>) = (Vec::new(), Vec::new());
    let (mut t, mut live, mut scene) = (NOW, NOW, Vec::new());
    // who was in front before a switch with an extra delay, and the switch that brought them back by mistake
    let (mut prior, mut mistake) = (Vec::new(), 0);
    for step in 0..steps {
        // mostly while something waits; now and then all of it is told first, and then often what a late change
        // may not cut short: a switch, a correction beside it, and a tablet's from between the two. Or an extra delay
        // that a mistake takes away and its undo gives back, with or without another switch in between
        let from = t;
        let gap = next(5) == 0 && scene.is_empty();
        t += if gap { 3 * HOUR } else { (1 + next(9) as i64) * MINUTE };
        if gap && next(3) > 0 {
            scene = match next(4) {
                0 | 1 => vec![LATE, FIX, LIVE],
                2 => vec![UNDO, MISTAKE, EXTRA_DELAY],
                _ => vec![UNDO, LIVE, MISTAKE, EXTRA_DELAY],
            };
        }
        h.runs(from, t);
        let one = &who[next(4)];
        let some: Vec<&str> = who.iter().filter(|_| next(2) == 0).map(String::as_str).collect();
        let notify = ["default", "default", "default", "silent", "now", "extra_delay"][next(6)];
        let part = scene.pop();
        let notify = if part == Some(EXTRA_DELAY) { "extra_delay" } else { notify };
        let roll = match part {
            Some(LIVE | EXTRA_DELAY | MISTAKE) => 0,
            Some(LATE) => 5,
            Some(UNDO) => 9,
            Some(_) => 9 + next(5),
            None if step == 0 => 0,
            None => next(if held { 20 } else { 14 }),
        };
        let recent = if part == Some(UNDO) { Some(mistake) } else { told.len().checked_sub(1 + next(5)) };
        match part {
            Some(EXTRA_DELAY) => prior = h.front(),
            Some(MISTAKE) => mistake = told.len(),
            _ => {}
        }
        let (op, kind, what) = match roll {
            // a switch, live or from a tablet that was offline (no two of them at the very same time)
            0..=8 => {
                let (action, mut payload) = match next(4) {
                    _ if part == Some(MISTAKE) => {
                        ("switch", json!({"entries": prior.iter().map(|m| entry(m)).collect::<Vec<_>>()}))
                    }
                    0 | 1 => ("add", json!({"entry": entry(one)})),
                    2 => ("remove", json!({"subject_type": "member", "subject_id": one})),
                    _ => ("switch", json!({"entries": some.iter().map(|m| entry(m)).collect::<Vec<_>>()})),
                };
                payload["notify"] = json!(notify);
                let what = format!("{action} {payload}");
                let ago = if part.is_some() { (t - live) / MINUTE } else { 45 };
                let at = if roll < 5 { t } else { t - next(ago as u64) as i64 * MINUTE - 53_000 + step as i64 };
                live = if roll < 5 { t } else { live };
                let o = h.w.body_op(named, action, payload, at);
                let o = h.w.accept_from(if at == t { "phone" } else { "tablet" }, o, t);
                told.push(Told { id: o.id.clone(), notify, undone: false });
                (o.id, Kind::Real(at, notify), format!("{what} from {}", minutes(at)))
            }
            9..=12 => {
                let Some(n) = recent else { continue };
                let Told { id, notify, undone } = told[n].clone();
                told[n].undone = !undone;
                let action = if undone { "unretract" } else { "retract" };
                h.w.body(named, action, json!({"target_op_id": id}), t);
                let kind = if undone { Kind::Redo(notify) } else { Kind::Undo(id.clone()) };
                (id.clone(), kind, format!("{action} {id}"))
            }
            13 => {
                let Some(n) = recent else { continue };
                let entries: Vec<Value> = some.iter().map(|m| entry(m)).collect();
                let id = told[n].id.clone();
                h.w.body(named, "amend", json!({"target_op_id": id, "entries": entries}), t);
                (id.clone(), Kind::Amend, format!("amend {id} to {some:?}"))
            }
            // a switch that is held: it names who was remapped, or a restored device had set it aside
            14 | 15 => {
                let at = t - (1 + next(30) as i64) * MINUTE + 11_000;
                let restored = next(2) == 0;
                let mut entries: Vec<Value> = some.iter().map(|m| entry(m)).collect();
                if !restored {
                    entries.push(entry(&old));
                }
                let mut o = h.w.body_op(named, "switch", json!({"entries": entries}), at);
                let id = item_id(&o.id, if restored { &Part::Restored } else { &Part::Lineage });
                if restored {
                    let hold = json!({"review_id": id, "resolution": "hold"});
                    let hold = h.w.op(("front.review_resolve", 2), None, hold, at);
                    h.w.accept_restored(hold, t);
                    o.occurred_at = Some(at);
                    h.w.accept_restored(o.clone(), t);
                } else {
                    h.w.accept_from("tablet", o.clone(), t);
                }
                let what = format!("held, restored: {restored}, {} from {}", o.id, minutes(at));
                items.push(Item { id, op: o.id.clone(), at, who: some.iter().map(|m| m.to_string()).collect() });
                (o.id, Kind::Amend, what)
            }
            // …let in as it was, placed as somebody else, or set aside again
            _ => {
                let Some(n) = items.len().checked_sub(1 + next(2)) else { continue };
                let it = &mut items[n];
                let restored = it.id == item_id(&it.op, &Part::Restored);
                match next(4) {
                    0 | 1 if !restored => {
                        let entries: Vec<Value> = some.iter().map(|m| entry(m)).collect();
                        let place = json!({"action": "switch", "history_only": true, "effective_at": it.at,
                            "entries": entries, "replaces": [it.id]});
                        let sys = h.w.sys.clone();
                        let mut place = h.w.op(("front.change", 2), Some(&sys), place, t);
                        rename_levels(&mut place.payload);
                        let place = h.w.accept(place, t).id;
                        let by = json!({"review_id": it.id, "resolution": "replaced", "by": [place]});
                        h.w.push_v("phone", ("front.review_resolve", 2), None, by, t + 1);
                        h.names = Some(some.iter().map(|m| m.to_string()).collect());
                        (place, Kind::Real(it.at, "default"), format!("place {} as {some:?}", it.op))
                    }
                    decision => {
                        let how = ["apply", "apply", "hold", "discard"][decision];
                        let payload = json!({"review_id": it.id, "resolution": how});
                        h.w.push_v("phone", ("front.review_resolve", 2), None, payload, t);
                        h.names = Some(it.who.clone());
                        let kind =
                            if how == "apply" { Kind::Real(it.at, "default") } else { Kind::Undo(it.op.clone()) };
                        (it.op.clone(), kind, format!("{how} {}", it.op))
                    }
                }
            }
        };
        h.told(&op, &kind, t);
        h.names = None;
        h.log.names.push((op, format!("#{step}")));
        let front = h.front();
        h.log.lines.push(format!("{} #{step}: {what}; in front: {front:?}", minutes(t)));
    }
    h.runs(t, t + 30 * HOUR);
    h.ends();
    h
}

/// A front op of a named account calls a layer by its id.
fn rename_levels(payload: &mut Value) {
    for e in payload["entries"].as_array_mut().unwrap() {
        let level = e.as_object_mut().unwrap().remove("level").unwrap();
        e["layer_id"] = level;
    }
}

impl World {
    /// The system shows its front in a space, with the default delay.
    pub(super) fn shares_with_a_space(&self) {
        let space = new_id(2, [9; 10]);
        let sql = format!(
            "INSERT INTO space(id, kind, owner_account_id, created_at) VALUES ('{space}', 'shared', '{0}', 0);
             INSERT INTO space_member(space_id, account_id, joined_hlc) VALUES ('{space}', '{0}', '0');
             INSERT INTO space_sharing(space_id, account_id, fronts) VALUES ('{space}', '{0}', 1);",
            self.sys
        );
        self.c.execute_batch(&sql).unwrap();
    }

    /// An op that a device gives back after the server lost it.
    fn accept_restored(&mut self, mut o: Op, at: i64) {
        o.account_id = Some(self.sys.clone());
        (o.occurred_at, o.received_at) = (Some(o.device_at), Some(o.device_at));
        let s = ingest::Session {
            caps: self.caps.clone(),
            account_id: self.sys.clone(),
            device_id: "restored".into(),
            sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
        };
        let (r, _) = ingest::accept(&self.c, &s, o, at, true).unwrap();
        assert!(r.error.is_none(), "{:?}", r.error);
    }
}

/// `HISTORIES=400` tries more of them, `HISTORY=30` only that one.
fn histories(held: bool) {
    let set = |name: &str| std::env::var(name).ok().and_then(|n| n.parse::<u64>().ok());
    let seeds: Vec<u64> = match set("HISTORY") {
        Some(one) => vec![one],
        None => (1..=set("HISTORIES").unwrap_or(40)).collect(),
    };
    let one = |seed: u64| {
        let mut seen = 0;
        for (collapse, named) in [(true, false), (true, true), (false, false), (false, true)] {
            let run = || history(seed, named, collapse, held, 40);
            let h = std::panic::catch_unwind(run)
                .unwrap_or_else(|_| panic!("HISTORY={seed}, collapse {collapse}, named {named}, held {held}"));
            seen += h.seen;
        }
        seen
    };
    let seen: usize = std::thread::scope(|s| {
        let some = seeds.chunks(seeds.len().div_ceil(4));
        let running: Vec<_> = some.map(|some| s.spawn(move || some.iter().map(|n| one(*n)).sum::<usize>())).collect();
        running.into_iter().map(|t| t.join().unwrap()).sum()
    });
    println!("{seen} came or went");
    assert!(seen > 30 * seeds.len(), "{seen}");
}

/// Nobody is seen to come or go before that change's own delay, with held review off.
#[test]
fn nobody_comes_or_goes_before_their_changes_own_delay() {
    histories(false);
}

/// The same with held review on, and switches that are held, let in, placed and set aside again.
#[test]
fn nobody_comes_or_goes_too_soon_with_held_review() {
    histories(true);
}
