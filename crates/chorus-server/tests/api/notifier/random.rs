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

/// Somebody came or went, as the account had it at the time.
#[derive(Clone, Debug)]
struct Turn {
    here: bool,
    told_at: i64,
    /// the friend and the space may learn it from then on
    due: i64,
    space: i64,
    /// a correction brought in somebody the friend was not to be told of (D-531): the next switch does
    unsaid: bool,
    /// the op that did it is undone since
    undone: bool,
    /// an undo or another correction did it
    corrected: bool,
    op: String,
    /// when it happened, if it is a switch with an extra delay (when it was redone, if it is the redo of one)
    extra: Option<i64>,
    /// the switch that did it is corrected since
    amended: bool,
}

/// Why somebody is here, or gone: the switch that did it, among those that stand. Undoing one takes it out of the list
/// as if it had never been (NOTIFICATIONS §3), and the next that says the same takes its place.
#[derive(Clone, Debug)]
struct Reason {
    here: bool,
    /// empty: nobody knows here which switch it is, an older one that did nothing until another was undone
    op: String,
    told_at: i64,
    happened: i64,
    due: i64,
    /// without the extra delay it asked for
    usual: i64,
    space: i64,
    /// `told_at` as it counts for the space
    space_told_at: i64,
    unsaid: bool,
    /// the switch that told of somebody unsaid
    said_by: String,
    /// what it had asked for (`due`, `told_at`, and the space's), if that is moved
    asked: Option<[i64; 4]>,
    /// It had nothing to tell the friend, or the space, when it came, so nothing of it waits for them.
    /// **The one exception to D-550, stated there:** if it counts one day, the extra delay it asked for is not known.
    no_news: bool,
    no_space_news: bool,
    /// the later ones that say the same
    others: Vec<Reason>,
}

/// A switch sent with `now` that had something to tell: it tells all that waited before it (D-550), as long as it stands.
struct Now {
    op: String,
    told_at: i64,
    happened: i64,
    /// (a redo does so for a friend only)
    space: bool,
}

#[derive(Default)]
struct Person {
    turns: Vec<Turn>,
    why: Vec<Reason>,
    /// what the friend sees, since when, and the turn that told it (`sequence`)
    shown: bool,
    since: i64,
    told: usize,
    /// what the space sees, and since when
    in_space: bool,
    space_since: i64,
}

impl Person {
    /// Until when the friend waits for them to be `here`, or gone, by an extra delay that a mistake had taken the place
    /// of, which is undone or corrected since (D-550, D-554): not once they were told, or a `now` that stands told it,
    /// or a switch that stands turned them.
    fn waits(&self, here: bool, nows: &[Now]) -> Option<i64> {
        let mut turns = self.turns.iter().rev().filter(|t| !t.undone && !t.corrected);
        let t = turns.find(|t| t.here == here || !t.amended).filter(|t| t.here == here && !t.amended)?;
        let happened = t.extra?;
        let told = self.since >= t.told_at || nows.iter().any(|n| n.told_at >= t.told_at && n.happened >= happened);
        (!told).then_some(t.due)
    }

    /// `op` is undone at `at`.
    fn without(&mut self, op: &str, at: i64) {
        for r in &mut self.why {
            r.others.retain(|o| o.op != op);
            r.unsaid |= r.said_by == op;
        }
        while let Some(n) = self.why.iter().position(|r| r.op == op) {
            let r = &mut self.why[n];
            if r.others.is_empty() {
                let gone = self.why.remove(n);
                if n == 0 || n == self.why.len() {
                    // (a switch without news has no row, so its undo gives nobody back)
                    if let Some(last) = self.why.last_mut().filter(|_| gone.no_news) {
                        last.unsaid = last.here;
                    }
                    continue;
                }
                if self.why[n - 1].here == self.why[n].here {
                    let mut same = self.why.remove(n);
                    let others = std::mem::take(&mut same.others);
                    // (one without news has no row: the other's stands, with its own time)
                    let first = &mut self.why[n - 1];
                    if first.no_news {
                        first.due = first.due.min(same.due);
                        if let Some(asked) = &mut first.asked {
                            asked[0] = asked[0].min(same.due);
                        }
                    }
                    self.why[n - 1].others.push(same);
                    self.why[n - 1].others.extend(others);
                }
            } else {
                let mut others = std::mem::take(&mut r.others);
                let mut next = others.remove(0);
                next.others = others;
                if next.no_news {
                    // (or as another that had news, which has its row)
                    let told = next.others.iter().filter(|o| !o.no_news).map(|o| o.due).min();
                    next.due = next.usual.min(told.unwrap_or(next.usual));
                    next.unsaid = next.here;
                }
                // (a space doesn't know which change its view waits for: one that this undo leaves alone keeps its time)
                if next.no_space_news {
                    let had = self.turns.last().filter(|t| t.here == next.here);
                    next.space = had.map_or(at + SPACE, |t| t.space.min(next.told_at + SPACE));
                }
                *r = next;
            }
        }
    }

    fn because(&mut self, r: Reason) {
        match self.why.last_mut() {
            Some(last) if last.here == r.here => last.others.push(r),
            None if !r.here => {}
            _ => self.why.push(r),
        }
    }
}

/// What an op is, as the friend is promised.
enum Kind {
    /// A switch, when it happened, and its alert.
    Real(i64, &'static str),
    /// An undo of that op.
    Undo(String),
    /// That op after all, which had asked for this alert.
    Redo(i64, &'static str),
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
    /// the front before the op, and whether that lets in a held switch: one that changes nothing tells nothing
    before: Vec<String>,
    released: bool,
    /// the switch it was placed as until now
    placed_before: Option<String>,
    log: Log,
    /// the switches that stand and asked for an extra delay, and until when
    asked: Vec<(String, i64)>,
    /// the latest time that a reveal was ever due
    longest: i64,
    /// the friend's alerts wait for a digest or the end of quiet hours
    alerts_wait: bool,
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

    /// The front is what an op accepted at `at` made of it: whoever came or went did so by this op. `about`: whom it is
    /// about, if not everybody, and whether it adds them. (One that a newer switch had overtaken by then does nothing:
    /// it is no reason why they are gone, or here.)
    fn told(&mut self, op: &str, kind: &Kind, about: Option<(&str, bool)>, at: i64) {
        let front = self.front();
        let whole = at + WHOLE;
        // (a held switch that is let in and changes nothing tells nothing)
        let silent = std::mem::take(&mut self.released) && front == self.before;
        // (a space's view has no order)
        let changed = front.len() != self.before.len() || front.iter().any(|id| !self.before.contains(id));
        self.before.clone_from(&front);
        let news = |(id, p): (&String, &Person)| match p.turns.last() {
            Some(last) => last.unsaid || last.here != front.contains(id),
            None => front.contains(id),
        };
        let tells = !silent && self.people.iter().any(news);
        if tells && matches!(kind, Kind::Real(..)) {
            self.told_of.insert(op.into(), front.clone());
        }
        match kind {
            Kind::Real(happened, "now") | Kind::Redo(happened, "now") if tells => {
                let space = changed && matches!(kind, Kind::Real(..));
                self.nows.push(Now { op: op.into(), told_at: at, happened: *happened, space });
            }
            Kind::Undo(target) => self.nows.retain(|n| n.op != *target),
            _ => {}
        }
        let nows = &self.nows;
        let gone = self.placed_before.take();
        for (id, p) in &mut self.people {
            let here = front.contains(id);
            // (a held switch that is placed anew, with them in it again, is the same one, and its first time stands)
            let all = p.why.last_mut().into_iter().flat_map(|r| {
                let Reason { others, op, here, due, space, told_at, .. } = r;
                let more = others.iter_mut().map(|r| (&mut r.op, r.here, &mut r.due, &mut r.space, &mut r.told_at));
                std::iter::once((op, *here, due, space, told_at)).chain(more)
            });
            let mut placed = false;
            for (by, was, till, space, told_at) in all.filter(|r| Some(&*r.0) == gone.as_ref()) {
                if let Kind::Real(happened, notify) = kind
                    && was == here
                {
                    placed = true;
                    (*by, *till, *told_at) = (op.into(), (*till).min(due(*happened, notify, at)), at);
                    *space = if changed { at + SPACE } else { *space };
                }
            }
            for t in p.turns.iter_mut().rev().take(1).filter(|t| placed && Some(&t.op) == gone.as_ref()) {
                t.op = op.into();
            }
            for t in p.turns.iter_mut().filter(|t| Some(&t.op) == gone.as_ref()) {
                t.undone = true;
            }
            for t in p.turns.iter_mut().filter(|t| t.op == op) {
                t.amended |= matches!(kind, Kind::Amend);
                // (redone, it asks anew, and only if it has something to tell)
                t.extra = t.extra.filter(|_| !matches!(kind, Kind::Undo(_)));
                t.undone = matches!(kind, Kind::Undo(_)) || (t.undone && !matches!(kind, Kind::Redo(..)));
            }
            let was = p.turns.last().is_some_and(|t| t.here);
            let mut asks_again = false;
            let by = p.why.last().map(|r| r.op.clone());
            let mut r = Reason {
                here,
                op: op.into(),
                told_at: at,
                happened: at,
                due: whole,
                usual: whole,
                space: at + SPACE,
                space_told_at: at,
                unsaid: false,
                said_by: String::new(),
                asked: None,
                no_news: !tells,
                no_space_news: !changed,
                others: Vec::new(),
            };
            match kind {
                Kind::Real(happened, notify) => {
                    (r.happened, r.due) = (*happened, due(*happened, notify, at));
                    r.usual = r.due.min(due(*happened, "default", at));
                    r.space += if *notify == "extra_delay" { EXTRA } else { 0 };
                }
                Kind::Redo(happened, notify) => {
                    // it asks again for what it had asked for, if the friend was not told of it, and gives back only
                    // whom it told of itself (not whom only a correction of it brought or took)
                    let mine = |t: &&Turn| t.op == op && t.here == here;
                    let first = p.turns.iter().rev().find(mine);
                    let waited = first.is_some_and(|t| !t.corrected && p.shown != here && p.since < t.told_at);
                    asks_again = waited && *notify == "extra_delay";
                    r.happened = *happened;
                    r.due = match *notify {
                        "now" => at + SETTLE,
                        "extra_delay" if waited => whole + EXTRA,
                        _ => whole,
                    };
                    r.space += if *notify == "extra_delay" { EXTRA } else { 0 };
                    r.unsaid = here && !p.shown && !self.told_of.get(op).is_some_and(|front| front.contains(id));
                }
                Kind::Undo(target) => p.without(target, at),
                Kind::Amend => r.unsaid = here && !p.shown,
            }
            if let Some(op) = &gone {
                p.without(op, at);
            }
            let known = p.why.last().is_some_and(|r| r.here) == here;
            if !matches!(kind, Kind::Undo(_)) {
                if !placed && (!known || about.is_none_or(|one| one == (id.as_str(), here))) {
                    p.because(r);
                }
            } else if !known || p.why.is_empty() {
                let had = p.turns.last().filter(|_| was == here).map_or(r.space, |t| t.space);
                p.why.push(Reason { op: String::new(), unsaid: here && !p.shown, space: had, ..r });
            }
            // a switch tells of everybody who is in front, but not by a time before they came (D-549)
            if let (Kind::Real(happened, notify), Some(r)) = (kind, p.why.last_mut().filter(|r| r.unsaid && tells)) {
                (r.unsaid, r.said_by, r.due) = (
                    false,
                    op.into(),
                    if *happened < r.told_at { r.due } else { r.due.min(due(*happened, notify, at)) },
                );
                r.told_at = r.told_at.min(at);
            }
            let new = was != here;
            let corrected = matches!(kind, Kind::Undo(_) | Kind::Amend);
            let op = op.to_string();
            // whom no switch of their own turned wait for the extra delay they had
            let by_itself = matches!(kind, Kind::Real(..) | Kind::Redo(..)) && new && gone.is_none();
            let waits = if by_itself { None } else { p.waits(here, nows) };
            let extra = match kind {
                Kind::Real(happened, "extra_delay") if tells => Some(*happened),
                Kind::Redo(..) if tells && asks_again => Some(at),
                _ => None,
            };
            let amended = false;
            // a correction that had turned them so waits again as it was, if all that came after it is undone
            let turns = p.turns.iter().rev().skip_while(|t| t.undone || t.corrected && t.here != here);
            let before = turns.take(1).find(|t| t.here == here && t.corrected && p.since < t.told_at);
            let before = before.filter(|_| new && matches!(kind, Kind::Undo(_))).map(|t| (t.due, t.space));
            // the switch that turned them last is undone: is another why they are as they are?
            let turned = |t: &&Turn| matches!(kind, Kind::Undo(target) if t.op == *target);
            let turned = !new && p.turns.last().filter(turned).is_some();
            // An undo of a redo: what the first undo had them wait for waits again, as it was.
            let first = match &p.turns[..] {
                [.., first, redo] if new && first.op == op && redo.op == op && p.since < first.told_at => {
                    matches!(kind, Kind::Undo(_)).then_some((first.due, first.space))
                }
                _ => before.map(|(due, _)| (due, i64::MAX)),
            };
            let again = |(due, space): (i64, i64)| first.map_or((due, space), |f| (f.0.min(due), f.1.min(space)));
            let Some(r) = p.why.last_mut() else {
                if new {
                    let own = if let Kind::Real(happened, notify) = kind { due(*happened, notify, at) } else { whole };
                    let (due, space) = again((own, at + SPACE));
                    let due = waits.map_or(due, |waits| due.max(waits));
                    let (unsaid, undone) = (false, false);
                    p.turns.push(Turn { here, told_at: at, due, space, unsaid, undone, corrected, op, extra, amended });
                } else if let Some(t) = p.turns.last_mut().filter(|_| turned) {
                    (t.due, t.space) = (t.told_at + WHOLE, t.told_at + SPACE);
                }
                continue;
            };
            // Who sees them as they are now, or did since, has the whole delay again, from the op that turned them. Who
            // doesn't: as that switch asked, or as a later `now` did. A space has its own delay again whenever they
            // turn; else its view is not made anew.
            if matches!(kind, Kind::Undo(_)) && (new || turned || by.as_ref() != Some(&r.op)) {
                let asked = *r.asked.get_or_insert([r.due, r.told_at, r.space, r.space_told_at]);
                [r.due, r.told_at, r.space, r.space_told_at] = asked;
                // (one that turned them, and stands, asked for its own time)
                let turn = p.turns.last().filter(|_| !new);
                let turned_at = turn.map_or(at, |t| t.told_at);
                let stands = turn.filter(|t| !t.undone);
                if p.in_space == here || p.space_since >= r.space_told_at {
                    (r.space, r.space_told_at) = (stands.map_or(turned_at + SPACE, |t| t.space), turned_at);
                } else if new {
                    r.space = r.space.max(at + SPACE);
                }
                if p.shown == here || p.since >= r.told_at {
                    // (a correction gave them back what another op asked for, which can be the one undone now)
                    let due = |t: &Turn| if t.corrected { t.due.min(whole) } else { t.due };
                    (r.due, r.told_at) = (stands.map_or(turned_at + WHOLE, due), turned_at);
                } else if turn.is_some_and(|t| t.corrected) && r.told_at > turned_at {
                    // (the correction that turned them did so before that switch, which only says the same)
                    r.due = r.due.min(turned_at + WHOLE);
                }
            }
            if first.is_some() {
                (r.due, r.space) = again((r.due, r.space));
            }
            let sooner = |space: bool| {
                let told_at = if space { r.space_told_at } else { r.told_at };
                let over = |n: &&Now| n.told_at >= told_at && n.happened > r.happened && (n.space || !space);
                nows.iter().filter(over).map(|n| n.told_at).min()
            };
            let due = sooner(false).map_or(r.due, |at| r.due.min(at + SETTLE));
            let space = sooner(true).map_or(r.space, |at| r.space.min(at + SPACE));
            let unsaid = r.unsaid && !p.shown;
            let (mut due, space) = again((due, space));
            if let Kind::Real(happened, notify) = kind
                && new
            {
                due = due.min(self::due(*happened, notify, at));
            }
            due = waits.map_or(due, |waits| due.max(waits));
            if new {
                let undone = false;
                p.turns.push(Turn { here, told_at: at, due, space, unsaid, undone, corrected, op, extra, amended });
            } else if let Some(t) = p.turns.last_mut() {
                (t.unsaid, t.due, t.space) = (unsaid, due, space);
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
        if !self.alerts_wait {
            self.alerted(&view, at);
        }
        for (id, p) in &mut self.people {
            let name = NAMES.iter().find(|n| self.w.id_of(n) == *id).unwrap();
            let shown = view.iter().any(|n| n == name);
            if shown != p.shown {
                self.seen += 1;
                let by = if self.collapse {
                    // Only the last turn counts. But who a correction brought back unsaid (D-531) still goes with
                    // the change that took them out before: too little is shown then, and not too soon.
                    let unsaid = |(n, t): &(usize, &Turn)| !shown && t.here && (t.unsaid || *n == 0);
                    // What was before they were last seen to turn told that.
                    let past = |t: &Turn| t.told_at < p.since;
                    // What was undone before the last turn told nothing in the end.
                    let undone = |(n, t): &(usize, &Turn)| *n > 0 && t.undone;
                    let turns = p.turns.iter().rev().enumerate().filter(|t| !unsaid(t) && !undone(t));
                    let mut last = turns.map(|(_, t)| t).take_while(|t| t.here == shown && !past(t));
                    last.any(|t| t.due <= at).then_some(p.turns.len())
                } else {
                    let ready = |t: &Turn| t.here == shown && t.due <= at;
                    p.turns.iter().skip(p.told).position(ready).map(|n| p.told + n + 1)
                };
                let Some(by) = by else {
                    let what = if shown { "comes" } else { "goes" };
                    let turns: Vec<String> = p.turns.iter().rev().take(4).map(|t| format!("{t:?}")).collect();
                    panic!(
                        "{name} {what} too soon at {}\n{}\n{}\n{:?}",
                        minutes(at),
                        self.log.said(),
                        turns.join("\n"),
                        p.why
                    );
                };
                (p.shown, p.since, p.told) = (shown, at, by);
            }
            let there = space.as_ref().is_some_and(|s| s.contains(id.as_str()));
            if there != p.in_space {
                let last = p.turns.last().unwrap();
                let log = self.log.said();
                assert_eq!(last.here, there, "the space, {name}, at {}\n{log}", minutes(at));
                assert!(
                    last.space <= at,
                    "the space sees {name} too soon at {}\n{log}\n{:?}\n{:?}",
                    minutes(at),
                    p.why,
                    p.turns.iter().rev().take(4).collect::<Vec<_>>()
                );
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

    /// When the last reveal is due that waits for the friend.
    fn latest(&self) -> i64 {
        let last = "SELECT max(due_at) FROM notification WHERE delivered_at IS NULL AND cancelled_at IS NULL
                      AND json_extract(payload, '$.state') = 'pending'";
        self.w.c.query_row(last, [], |r| r.get::<_, Option<i64>>(0)).unwrap().unwrap_or(0)
    }

    /// Nothing waits longer, after an op at `at`, than it did until `then`, than the usual delay from now, or than the
    /// latest extra delay that a switch asked for which stands. (A second for each before it in line.) An undo can give
    /// a reveal back as it was, whenever that was.
    fn waits_no_longer(&mut self, op: &str, kind: &Kind, at: i64, then: i64) {
        match kind {
            Kind::Real(happened, "extra_delay") => {
                // (told late, and the rules were edited in between: it counts from now)
                let from = if *happened < NOW { at } else { *happened };
                self.asked.push((op.into(), due(from, "extra_delay", at)));
            }
            Kind::Redo(_, "extra_delay") => self.asked.push((op.into(), at + WHOLE + EXTRA)),
            Kind::Undo(target) => self.asked.retain(|(op, _)| op != target),
            _ => {}
        }
        let asked = self.asked.iter().map(|(_, due)| *due).max().unwrap_or(0);
        let then = if matches!(kind, Kind::Undo(_)) { self.longest } else { then };
        let (last, until) = (self.latest(), then.max(at + WHOLE).max(asked) + MINUTE);
        self.longest = self.longest.max(last);
        let log = self.log.said();
        assert!(last <= until, "somebody waits too long, until {} not {}\n{log}", minutes(last), minutes(until));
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
    at: i64,
    notify: &'static str,
    about: Option<(String, bool)>,
    undone: bool,
}

/// A held switch, and what was last decided about it.
struct Item {
    id: String,
    op: String,
    at: i64,
    placed: Option<String>,
}

const LIVE: usize = 0;
const FIX: usize = 1;
const LATE: usize = 2;
const EXTRA_DELAY: usize = 3;
const MISTAKE: usize = 4;
const UNDO: usize = 5;
const AGAIN: usize = 6;
const LATER: usize = 7;
const UNDO_LAST: usize = 8;
/// the mistake is corrected to who was in front before it
const CORRECT: usize = 9;
/// the mistake is made again, when the friend was told of it
const TWICE: usize = 10;
/// the switch with the extra delay is undone, or redone
const AFTER_ALL: usize = 11;
/// the mistake is only made when the friend was told of the switch with the extra delay
const LONG_AFTER: usize = 12;

fn history(seed: u64, named: bool, collapse: bool, held: bool, steps: usize) -> History {
    let _g = held.then(held::enable_ident3_for_test);
    let (mut w, kai, june) = slow_world(named);
    let [rin, lee, old] = ["Rin", "Lee", "Old"].map(|name| w.member(name, json!({"announce": "everyone"})));
    let stacking = if collapse { "collapse" } else { "sequence" };
    let hour = json!({"min_s": EXTRA / 1000, "max_s": EXTRA / 1000});
    // what alerts wait for: nothing, the day's digest, or the end of quiet hours
    let wait = seed % 3;
    let rules = json!({"stacking": stacking, "allow_now": true, "extra_delay": hour, "digest_only": wait == 1});
    w.rules(rules, NOW - 1_500);
    if wait == 2 {
        let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
        let prefs = json!({"quiet_hours": {"from": "15:00", "to": "08:00"}, "tz_offset_min": 0});
        follows::set_prefs(&w.c, &w.friend, &follow, prefs, NOW - 1_450).unwrap();
    }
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
        before: Vec::new(),
        released: false,
        placed_before: None,
        log: Log::default(),
        asked: Vec::new(),
        longest: 0,
        alerts_wait: wait > 0,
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
    // who was in front before a switch with an extra delay, that switch, and the one that brought them back by mistake
    let (mut prior, mut asked, mut first, mut mistake) = (Vec::new(), Vec::new(), 0, 0);
    for step in 0..steps {
        // mostly while something waits; now and then all of it is told first, and then often what a late change
        // may not cut short: a switch, a correction beside it, and a tablet's from between the two. Or an extra delay
        // that a mistake takes away and its undo gives back, with others in between that are undone too
        let from = t;
        let gap = next(5) == 0 && scene.is_empty();
        t += if gap { 3 * HOUR } else { (1 + next(9) as i64) * MINUTE };
        t += match scene.last() {
            Some(&(LATER | TWICE)) => (40 + next(15) as i64) * MINUTE,
            Some(&LONG_AFTER) => 95 * MINUTE,
            _ => 0,
        };
        if gap && next(3) > 0 {
            scene = match next(14) {
                0..3 => vec![LATE, FIX, LIVE],
                3 => vec![UNDO, MISTAKE, EXTRA_DELAY],
                4 => vec![UNDO, LIVE, MISTAKE, EXTRA_DELAY],
                5 => vec![UNDO_LAST, UNDO, LIVE, LIVE, MISTAKE, EXTRA_DELAY],
                6 => vec![UNDO_LAST, UNDO_LAST, UNDO, LIVE, AGAIN, MISTAKE, EXTRA_DELAY],
                7 => vec![LIVE, CORRECT, MISTAKE, EXTRA_DELAY],
                8 => vec![LIVE, LIVE, CORRECT, LATER, MISTAKE, EXTRA_DELAY],
                9 => vec![LIVE, UNDO_LAST, UNDO, TWICE, MISTAKE, EXTRA_DELAY],
                10 => vec![UNDO, MISTAKE, AFTER_ALL, AFTER_ALL, EXTRA_DELAY],
                11 => vec![LIVE, CORRECT, MISTAKE, AFTER_ALL, AFTER_ALL, EXTRA_DELAY],
                12 => vec![LIVE, UNDO, LATER, LONG_AFTER, EXTRA_DELAY],
                // the friend was told the mistake by then
                _ => vec![UNDO_LAST, UNDO, LATER, MISTAKE, EXTRA_DELAY],
            };
        }
        h.runs(from, t);
        let waited = h.latest();
        let one = &who[next(4)];
        let some: Vec<&str> = who.iter().filter(|_| next(2) == 0).map(String::as_str).collect();
        let notify = ["default", "default", "default", "silent", "now", "extra_delay"][next(6)];
        let part = scene.pop();
        let notify = if part == Some(EXTRA_DELAY) { "extra_delay" } else { notify };
        let roll = match part {
            Some(LIVE | EXTRA_DELAY | MISTAKE | AGAIN | LATER | TWICE | LONG_AFTER) => 0,
            Some(CORRECT) => 13,
            Some(LATE) => 5,
            Some(UNDO | UNDO_LAST | AFTER_ALL) => 9,
            Some(_) => 9 + next(5),
            None if step == 0 => 0,
            None => next(if held { 20 } else { 14 }),
        };
        let recent = match part {
            Some(UNDO | CORRECT) => Some(mistake),
            Some(AFTER_ALL) => Some(first),
            Some(UNDO_LAST) => (mistake + 1..told.len()).rev().find(|n| !told[*n].undone),
            _ => told.len().checked_sub(1 + next(5)),
        };
        match part {
            Some(EXTRA_DELAY) => (prior, first) = (h.front(), told.len()),
            Some(MISTAKE | LONG_AFTER) => (mistake, asked) = (told.len(), h.front()),
            Some(AGAIN) => prior.clone_from(&asked),
            _ => {}
        }
        let mut about = None;
        let (op, kind, what) = match roll {
            // a switch, live or from a tablet that was offline (no two of them at the very same time)
            0..=8 => {
                let (action, mut payload) = match next(4) {
                    _ if matches!(part, Some(MISTAKE | AGAIN | TWICE | LONG_AFTER)) => {
                        ("switch", json!({"entries": prior.iter().map(|m| entry(m)).collect::<Vec<_>>()}))
                    }
                    0 | 1 => ("add", json!({"entry": entry(one)})),
                    2 => ("remove", json!({"subject_type": "member", "subject_id": one})),
                    _ => ("switch", json!({"entries": some.iter().map(|m| entry(m)).collect::<Vec<_>>()})),
                };
                about = matches!(action, "add" | "remove").then(|| (one.clone(), action == "add"));
                payload["notify"] = json!(notify);
                let what = format!("{action} {payload}");
                let ago = if part.is_some() { (t - live) / MINUTE } else { 45 };
                let at = if roll < 5 { t } else { t - next(ago as u64) as i64 * MINUTE - 53_000 + step as i64 };
                live = if roll < 5 { t } else { live };
                let o = h.w.body_op(named, action, payload, at);
                let o = h.w.accept_from(if at == t { "phone" } else { "tablet" }, o, t);
                told.push(Told { id: o.id.clone(), at, notify, about: about.clone(), undone: false });
                (o.id, Kind::Real(at, notify), format!("{what} from {}", minutes(at)))
            }
            9..=12 => {
                let Some(n) = recent else { continue };
                let Told { id, at, notify, about: whom, undone } = told[n].clone();
                about = whom;
                told[n].undone = !undone;
                let action = if undone { "unretract" } else { "retract" };
                h.w.body(named, action, json!({"target_op_id": id}), t);
                let kind = if undone { Kind::Redo(at, notify) } else { Kind::Undo(id.clone()) };
                (id.clone(), kind, format!("{action} {id}"))
            }
            13 => {
                let Some(n) = recent else { continue };
                let some = if part == Some(CORRECT) { asked.iter().map(String::as_str).collect() } else { some };
                let entries: Vec<Value> = some.iter().map(|m| entry(m)).collect();
                let id = told[n].id.clone();
                // (a list says nothing of an add or a remove)
                about = told[n].about.is_some().then(|| (String::new(), false));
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
                items.push(Item { id, op: o.id.clone(), at, placed: None });
                // (what is not held of it is a switch)
                let kind = if h.front() == h.before { Kind::Amend } else { Kind::Real(at, "default") };
                about = matches!(kind, Kind::Amend).then(|| (String::new(), false));
                (o.id, kind, what)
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
                        h.placed_before = it.placed.replace(place.clone());
                        let by = json!({"review_id": it.id, "resolution": "replaced", "by": [place]});
                        h.w.push_v("phone", ("front.review_resolve", 2), None, by, t + 1);
                        h.released = true;
                        (place, Kind::Real(it.at, "default"), format!("place {} as {some:?}", it.op))
                    }
                    decision => {
                        let how = ["apply", "apply", "hold", "discard"][decision];
                        let payload = json!({"review_id": it.id, "resolution": how});
                        h.w.push_v("phone", ("front.review_resolve", 2), None, payload, t);
                        h.released = how == "apply";
                        h.placed_before = it.placed.take();
                        // (what was not held of it stands, whatever becomes of the rest)
                        let held = format!("{}, held", it.op);
                        let kind = if how == "apply" { Kind::Real(it.at, "default") } else { Kind::Undo(held.clone()) };
                        (held, kind, format!("{how} {}", it.op))
                    }
                }
            }
        };
        h.told(&op, &kind, about.as_ref().map(|(one, adds)| (one.as_str(), *adds)), t);
        h.log.names.push((op.clone(), format!("#{step}")));
        let front = h.front();
        h.log.lines.push(format!("{} #{step}: {what}; in front: {front:?}", minutes(t)));
        h.waits_no_longer(&op, &kind, t, waited);
    }
    h.runs(t, t + 30 * HOUR);
    h.ends();
    h
}

/// A front op of a named account calls a layer by its id.
pub(super) fn rename_levels(payload: &mut Value) {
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
