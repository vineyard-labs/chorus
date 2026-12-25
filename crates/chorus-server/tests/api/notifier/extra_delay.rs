//! D-550: a switch sent with an extra delay keeps it when a newer one takes its place, for friends and for
//! spaces, as long as something of it is still untold; a newer one sent with `now` tells all that waits.

use super::*;

const LONG: i64 = SETTLE + 90 * MINUTE;
const USUAL: i64 = SETTLE + 30 * MINUTE;
const CAME: i64 = NOW + 2 * HOUR;

struct Waits {
    w: World,
    named: bool,
    ids: [String; 4],
    /// the op with the extra delay, and when the friend and the space are to be told of it
    extra: String,
    space_due: i64,
}

/// Rin and Lee are in front and known.
fn known(named: bool) -> Waits {
    let (mut w, kai, june) = slow_world(named);
    let [rin, lee] = ["Rin", "Lee"].map(|name| w.member(name, json!({"announce": "everyone"})));
    let hour = json!({"min_s": 3600, "max_s": 3600});
    w.rules(json!({"stacking": "collapse", "allow_now": true, "extra_delay": hour}), NOW - 1_500);
    // what a space sees goes by the account's own rules
    let rules = json!({"device": "", "key": "follow_ceiling", "value": {"levels": ["front"], "extra_delay": hour}});
    w.push_v("phone", ("pref.set", 1), None, rules, NOW - 1_400);
    w.shares_with_a_space();
    w.put(named, &[&rin, &lee], NOW);
    notifier::process_due(&w.c, NOW + HOUR).unwrap();
    Waits { w, named, ids: [kai, june, rin, lee], extra: String::new(), space_due: 0 }
}

/// … and at [`CAME`], `action` about `who` is sent with an extra hour.
fn waits(named: bool, action: &str, who: &str) -> Waits {
    let mut it = known(named);
    it.extra = it.send(action, &[who], "extra_delay", CAME);
    it.space_due = it.space().1.unwrap();
    assert_eq!(it.due(), [CAME + LONG], "precondition");
    assert!(it.space_due >= CAME + SETTLE + 75 * MINUTE, "precondition");
    it
}

impl Waits {
    /// `action` is `add`, `remove` or `switch` (to exactly these).
    fn payload(&self, action: &str, who: &[&str], notify: &str) -> Value {
        let ids = who.iter().map(|n| &self.ids[["Kai", "June", "Rin", "Lee"].iter().position(|m| m == n).unwrap()]);
        let entries: Vec<Value> =
            ids.map(|id| json!({"subject_type": "member", "subject_id": id, "level": "front"})).collect();
        let mut payload = match action {
            "add" => json!({"entry": entries[0]}),
            "remove" => json!({"subject_type": "member", "subject_id": entries[0]["subject_id"]}),
            _ => json!({"entries": entries}),
        };
        payload["notify"] = json!(notify);
        payload
    }

    fn send(&mut self, action: &str, who: &[&str], notify: &str, at: i64) -> String {
        let payload = self.payload(action, who, notify);
        self.w.body(self.named, action, payload, at)
    }

    /// The friend is told each change by itself from now on.
    fn sequence(&mut self) {
        let hour = json!({"min_s": 3600, "max_s": 3600});
        self.w.rules(json!({"stacking": "sequence", "allow_now": true, "extra_delay": hour}), NOW + 90 * MINUTE);
    }

    fn undo(&mut self, op: &str, at: i64) {
        self.w.body(self.named, "retract", json!({"target_op_id": op}), at);
    }

    fn due(&self) -> Vec<i64> {
        pending_reveals(&self.w).iter().map(|(_, at)| *at).collect()
    }

    /// Whom the space sees, sorted, and when what waits is due.
    fn space(&self) -> (Vec<String>, Option<i64>) {
        let sql = "SELECT coalesce(entries, '[]'), due_at FROM space_front_view";
        let (entries, due): (String, _) = self.w.c.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        let entries: Vec<Value> = serde_json::from_str(&entries).unwrap();
        let mut names: Vec<_> = entries.iter().map(|e| e["name"].as_str().unwrap().to_string()).collect();
        names.sort();
        (names, due)
    }

    /// Until `due` both see Rin and Lee; from then on `then`, with a space told by `space_due` at the latest.
    fn told(&self, at: &str, due: i64, space_due: i64, then: &[&str]) {
        let before = ["Lee", "Rin"].map(String::from).to_vec();
        for (when, seen) in [(due - 1, None), (due, Some(then))] {
            notifier::process_due(&self.w.c, when).unwrap();
            let seen = seen.map_or(before.clone(), |s| s.iter().map(|n| n.to_string()).collect());
            assert_eq!(self.w.sorted_view(), seen, "{at}: the friend");
        }
        if space_due > due {
            notifier::process_due(&self.w.c, space_due - 1).unwrap();
            assert_eq!(self.space().0, before, "{at}: the space, too soon");
        }
        notifier::process_due(&self.w.c, space_due.max(due)).unwrap();
        assert_eq!(self.space().0, then, "{at}: the space");
    }
}

/// Kai came with an extra delay. Whoever comes or goes a minute later is told with them, at the later time, says
/// its own time, and alerts as it asked. The same for a leave with an extra delay, and through further switches.
#[test]
fn an_extra_delay_outlasts_a_newer_switch() {
    for named in [false, true] {
        for notify in ["default", "silent", "extra_delay"] {
            let at = format!("named {named}, {notify}");
            let mut h = waits(named, "add", "Kai");
            h.send("add", &["June"], notify, CAME + MINUTE);
            h.send("remove", &["Lee"], notify, CAME + 2 * MINUTE);
            let due = if notify == "extra_delay" { CAME + 2 * MINUTE + LONG } else { CAME + LONG };
            assert_eq!(h.due(), [due], "{at}");
            let space_due = h.space().1.unwrap();
            assert!(space_due >= h.space_due && (notify == "extra_delay" || space_due == h.space_due), "{at}");
            h.told(&at, due, space_due, &["June", "Kai", "Rin"]);
            assert_eq!(h.w.since(), CAME + 2 * MINUTE, "{at}");
            let alerts = if notify == "silent" { 1 } else { 2 };
            assert_eq!(h.w.inbox().len(), alerts, "{at}: {:?}", h.w.inbox());
            if alerts == 2 {
                assert_eq!(h.w.inbox()[0], "Kai & June are fronting", "{at}");
            }
        }
        let mut h = waits(named, "remove", "Rin");
        h.send("add", &["June"], "default", CAME + MINUTE);
        assert_eq!((h.due(), h.space().1), (vec![CAME + LONG], Some(h.space_due)), "named {named}: a leave");
        h.told(&format!("named {named}: a leave"), CAME + LONG, h.space_due, &["June", "Lee"]);
    }
}

/// `now` tells all that waits, with it. An older one that syncs late does not.
#[test]
fn now_overrides_an_extra_delay_that_waits() {
    for named in [false, true] {
        let mut h = waits(named, "add", "Kai");
        let at = CAME + MINUTE;
        h.send("add", &["June"], "now", at);
        assert_eq!(h.due(), [at + SETTLE], "named {named}");
        let space_due = h.space().1.unwrap();
        // (a space's own delay is never shortened)
        assert!((at + SETTLE + 15 * MINUTE..=at + SETTLE + 23 * MINUTE).contains(&space_due), "named {named}");
        h.told(&format!("named {named}"), at + SETTLE, space_due, &["June", "Kai", "Lee", "Rin"]);

        let mut h = waits(named, "add", "Kai");
        let payload = h.payload("add", &["June"], "now");
        let late = h.w.body_op(named, "add", payload, CAME - MINUTE);
        h.w.accept_from("tablet", late, at);
        assert_eq!((h.due(), h.space().1), (vec![CAME + LONG], Some(h.space_due)), "named {named}: an older one");
    }
}

/// Kai leaves again before anybody was told: nothing of that switch is left to tell, and the next one has its own
/// time. So with a leave taken back by a later switch.
#[test]
fn an_extra_delay_ends_with_what_it_was_for() {
    for named in [false, true] {
        for (action, who, then) in [("add", "Kai", &["June", "Lee", "Rin"]), ("remove", "Rin", &["June", "Lee", "Rin"])]
        {
            let at = format!("named {named}: {action} {who}");
            let next = CAME + MINUTE;
            let mut h = waits(named, action, who);
            h.send("switch", then, "default", next);
            assert_eq!(h.due(), [next + USUAL], "{at}");
            let space_due = h.space().1.unwrap();
            assert!(space_due <= next + SETTLE + 23 * MINUTE, "{at}");
            h.told(&at, next + USUAL, space_due, then);
        }
        // …also when somebody came in between, whom the extra delay was never for
        let mut h = waits(named, "add", "Kai");
        h.send("add", &["June"], "default", CAME + MINUTE);
        h.send("remove", &["Kai"], "default", CAME + 2 * MINUTE);
        assert_eq!(h.due(), [CAME + 2 * MINUTE + USUAL], "named {named}");
        // …but moved to be there with somebody else, Kai still waits
        let mut h = waits(named, "add", "Kai");
        h.send("switch", &["Kai", "June"], "default", CAME + MINUTE);
        assert_eq!((h.due(), h.space().1), (vec![CAME + LONG], Some(h.space_due)), "named {named}");
    }
}

/// An undo of the newer switch gives the first one's reveal back as it was, also after `now`. An undo of the first
/// leaves the newer one its own time and alert, and brings nothing forward.
#[test]
fn an_undo_beside_an_extra_delay() {
    for named in [false, true] {
        for notify in ["default", "now"] {
            let mut h = waits(named, "add", "Kai");
            let one = pending_for(&h.w, &h.w.friend);
            let newer = h.send("add", &["June"], notify, CAME + MINUTE);
            h.undo(&newer, CAME + MINUTE + 5_000);
            assert_eq!(pending_for(&h.w, &h.w.friend), one, "named {named}, {notify}: the newer one undone");
            if notify == "default" {
                assert_eq!(h.space().1, Some(h.space_due), "named {named}: the space");
                h.told(&format!("named {named}"), CAME + LONG, h.space_due, &["Kai", "Lee", "Rin"]);
                assert_eq!((h.w.since(), h.w.inbox()[0].as_str()), (CAME, "Kai is fronting"), "named {named}");
            }
        }
        let mut h = waits(named, "add", "Kai");
        h.send("add", &["June"], "default", CAME + MINUTE);
        let extra = h.extra.clone();
        h.undo(&extra, CAME + 2 * MINUTE);
        assert_eq!((h.due(), h.space().1), (vec![CAME + LONG], Some(h.space_due)), "named {named}: the first undone");
        h.told(&format!("named {named}: the first undone"), CAME + LONG, h.space_due, &["June", "Lee", "Rin"]);
        assert_eq!((h.w.since(), h.w.inbox()[0].as_str()), (CAME + MINUTE, "June is fronting"), "named {named}");
    }
}

/// Kai came, or Rin left, with an extra delay, and a switch takes that back by mistake. Whatever came since, and
/// whether or not the mistake was due by then, once it is undone they wait as they did.
#[test]
fn an_undone_mistake_gives_the_extra_delay_back() {
    for named in [false, true] {
        for (action, who, then) in [("add", "Kai", &["Kai", "Lee", "Rin"][..]), ("remove", "Rin", &["Lee"])] {
            for notify in ["default", "now", "silent", "extra_delay"] {
                let at = format!("named {named}: {action} {who}, mistaken with {notify}");
                // another switch came in between
                let mut h = waits(named, action, who);
                let mistake = h.send("switch", &["Rin", "Lee"], notify, CAME + MINUTE);
                h.send("add", &["June"], "default", CAME + MINUTE + 5_000);
                assert_eq!(h.due(), [CAME + MINUTE + 5_000 + USUAL], "{at}: nothing of it is news");
                h.undo(&mistake, CAME + MINUTE + 10_000);
                assert_eq!(h.due(), [CAME + LONG], "{at}");
                let mut both = [then, &["June"]].concat();
                both.sort();
                h.told(&at, CAME + LONG, h.space().1.unwrap(), &both);

                // the mistake was due, and changed nothing
                let mut h = waits(named, action, who);
                let mistake = h.send("switch", &["Rin", "Lee"], notify, CAME + MINUTE);
                if notify != "extra_delay" {
                    notifier::process_due(&h.w.c, CAME + 40 * MINUTE).unwrap();
                    assert!(h.due().is_empty(), "{at}");
                }
                h.undo(&mistake, CAME + 41 * MINUTE);
                assert_eq!(h.due(), [CAME + LONG], "{at}: it was due");
                h.told(&format!("{at}: it was due"), CAME + LONG, h.space().1.unwrap(), then);
            }
            // …but not who has turned back for good meanwhile: nothing of it is left to wait for
            let mut h = waits(named, action, who);
            let mistake = h.send("switch", &["Rin", "Lee"], "default", CAME + MINUTE);
            h.send("switch", &["Rin", "Lee", "June"], "default", CAME + 2 * MINUTE);
            h.undo(&mistake, CAME + 3 * MINUTE);
            assert_eq!(h.due(), [CAME + 2 * MINUTE + USUAL], "named {named}: {action} {who}, for good");
        }
    }
}

/// A `now` that stands told what waited: undoing a mistake before it holds nobody back.
#[test]
fn an_undone_mistake_keeps_what_now_told() {
    for named in [false, true] {
        let mut h = waits(named, "add", "Kai");
        let mistake = h.send("switch", &["Rin", "Lee"], "default", CAME + MINUTE);
        let at = CAME + 2 * MINUTE;
        h.send("add", &["June"], "now", at);
        h.undo(&mistake, at + 5_000);
        // (Kai is news by the undo, which has the usual delay)
        assert_eq!(h.due(), [at + 5_000 + USUAL], "named {named}");
    }
}

/// A mistake took Kai away and a later switch brought them back: with the mistake undone, the space waits for the switch
/// with the extra delay, as a friend does.
#[test]
fn a_space_waits_again_though_a_later_switch_did_the_same() {
    for (named, notify) in [(false, "default"), (false, "silent"), (true, "default"), (true, "silent")] {
        let mut h = waits(named, "add", "Kai");
        let mistake = h.send("switch", &["Rin", "Lee"], notify, CAME + MINUTE);
        h.send("add", &["Kai"], notify, CAME + 2 * MINUTE);
        assert!(h.space().1.unwrap() < h.space_due, "named {named}, {notify}: its own delay until then");
        h.undo(&mistake, CAME + 3 * MINUTE);
        assert_eq!(h.space().1, Some(h.space_due), "named {named}, {notify}");
    }
}

/// What an undo gives back survives the undo of the switches after it, in any order: with the mistake and one, two or
/// three later switches undone, everybody sees what the rest of them would have told, no sooner.
#[test]
fn what_an_undo_gives_back_survives_later_undos() {
    let turns = [("add", "Kai", &["Kai", "Lee", "Rin"][..]), ("remove", "Rin", &["Lee"])];
    for (named, (action, who, then)) in [false, true].into_iter().flat_map(|n| turns.map(|t| (n, t))) {
        for (again, notify) in [(false, "default"), (false, "now"), (true, "default"), (true, "now")] {
            for later in 1..=3 {
                let at = format!("named {named}: {action} {who}, {notify}, again {again}, {later} later");
                let mut h = waits(named, action, who);
                let mistake = h.send("switch", &["Rin", "Lee"], notify, CAME + MINUTE);
                if again {
                    h.send(action, &[who], "default", CAME + 2 * MINUTE);
                }
                let mut others = Vec::new();
                for n in 0..later {
                    let what = ["add", "remove", "add"][n];
                    others.push(h.send(what, &["June"], "default", CAME + (3 + n as i64) * MINUTE));
                }
                h.undo(&mistake, CAME + 7 * MINUTE);
                assert_eq!(h.due(), [CAME + LONG], "{at}: the mistake undone");
                for (n, other) in others.iter().enumerate().rev() {
                    h.undo(other, CAME + 7 * MINUTE + 10_000 * (later - n) as i64);
                    assert_eq!(h.due(), [CAME + LONG], "{at}: {n} undone");
                    let space_due = h.space().1.unwrap();
                    assert_eq!(space_due, h.space_due, "{at}: {n} undone, the space");
                }
                h.told(&at, CAME + LONG, h.space_due, then);
            }
        }
    }
}

/// The friend was told the mistake, and a later switch waits when it is undone. That one undone too, the friend goes
/// back to who they knew a whole delay after the undo, and is told of Kai no sooner than Kai's switch asked.
#[test]
fn a_mistake_that_was_told_is_taken_back_a_whole_delay_after_its_undo() {
    for (named, notify) in [(false, "default"), (false, "now"), (true, "default"), (true, "now")] {
        for (first, second) in [(70, 71), (88, 89), (88, 92)] {
            let at = format!("named {named}, {notify}, undone at {first} and {second}");
            let mut h = waits(named, "add", "Kai");
            let mistake = h.send("switch", &["June", "Lee"], notify, CAME + MINUTE);
            notifier::process_due(&h.w.c, CAME + 60 * MINUTE).unwrap();
            assert_eq!(h.w.sorted_view(), ["June", "Lee"], "{at}: precondition");
            let later = h.send("remove", &["Lee"], "default", CAME + 65 * MINUTE);
            let first = CAME + first * MINUTE;
            h.undo(&mistake, first);
            assert_eq!(h.due(), [(first + USUAL).max(CAME + LONG)], "{at}");
            let second = CAME + second * MINUTE;
            h.undo(&later, second);
            let due = (second + USUAL).max(CAME + LONG);
            assert_eq!(h.due(), [due], "{at}: both");
            let alerts = h.w.inbox().len();
            notifier::process_due(&h.w.c, due - 1).unwrap();
            assert_eq!(h.w.sorted_view(), ["June", "Lee"], "{at}: too soon");
            notifier::process_due(&h.w.c, due).unwrap();
            assert_eq!(
                (h.w.sorted_view(), h.w.inbox().len()),
                (["Kai", "Lee", "Rin"].map(String::from).to_vec(), alerts),
                "{at}"
            );
        }
    }
}

/// Without an extra delay: who the first undo gave back is still told after the second one.
#[test]
fn who_an_undo_gives_back_stays_through_later_undos() {
    for named in [false, true] {
        let mut h = known(named);
        h.send("add", &["Kai"], "default", CAME);
        let mistake = h.send("switch", &["Rin", "Lee"], "default", CAME + MINUTE);
        h.send("add", &["June"], "default", CAME + 2 * MINUTE);
        h.send("remove", &["Lee"], "default", CAME + 3 * MINUTE);
        let last = h.send("add", &["Lee"], "default", CAME + 4 * MINUTE);
        h.undo(&mistake, CAME + 5 * MINUTE);
        h.undo(&last, CAME + 6 * MINUTE);
        notifier::process_due(&h.w.c, CAME + HOUR).unwrap();
        assert_eq!(h.w.sorted_view(), ["June", "Kai", "Rin"], "named {named}");
    }
}

/// It survives too if nothing of it was news after the first undo, and if a `now` stood until the second.
#[test]
fn what_an_undo_gives_back_counts_once_it_is_news_again() {
    for named in [false, true] {
        let mut h = waits(named, "remove", "Rin");
        let mistake = h.send("switch", &["Rin", "Lee"], "now", CAME + MINUTE);
        notifier::process_due(&h.w.c, CAME + 2 * MINUTE).unwrap();
        let other = h.send("switch", &["Rin", "Lee", "June"], "default", CAME + 3 * MINUTE);
        h.undo(&mistake, CAME + 4 * MINUTE);
        assert_eq!(h.due(), [CAME + 3 * MINUTE + USUAL], "named {named}: Rin stays by the other one");
        h.undo(&other, CAME + 5 * MINUTE);
        assert_eq!(h.due(), [CAME + LONG], "named {named}: Rin leaves after all");

        let mut h = waits(named, "add", "Kai");
        let mistake = h.send("switch", &["Rin", "Lee"], "now", CAME + MINUTE);
        notifier::process_due(&h.w.c, CAME + 2 * MINUTE).unwrap();
        let now = h.send("add", &["June"], "now", CAME + 5 * MINUTE);
        notifier::process_due(&h.w.c, CAME + 6 * MINUTE).unwrap();
        h.undo(&mistake, CAME + 7 * MINUTE);
        assert_eq!(h.due(), [CAME + 7 * MINUTE + USUAL], "named {named}: the now stands");
        h.undo(&now, CAME + 8 * MINUTE);
        assert_eq!(h.due(), [CAME + LONG], "named {named}: it doesn't");
    }
}

/// … also by the undo of a switch that told nothing.
#[test]
fn what_an_undo_gives_back_counts_after_an_undo_without_a_reveal() {
    for named in [false, true] {
        let mut h = waits(named, "remove", "Rin");
        let mistake = h.send("switch", &["Rin", "Lee"], "default", CAME + MINUTE);
        h.send("add", &["June"], "default", CAME + 2 * MINUTE);
        let nothing = h.send("switch", &["Rin", "Lee", "June"], "default", CAME + 3 * MINUTE);
        h.undo(&mistake, CAME + 4 * MINUTE);
        assert_eq!(h.due(), [CAME + 2 * MINUTE + USUAL], "named {named}: Rin stays");
        h.undo(&nothing, CAME + 5 * MINUTE);
        assert_eq!(h.due(), [CAME + LONG], "named {named}: Rin leaves after all");
    }
}

/// Somebody is there only by a switch that had nothing to tell when it came: the usual delay from the undo, also when
/// another change waits (D-550).
#[test]
fn a_switch_that_told_nothing_has_the_usual_delay_from_the_undo() {
    for named in [false, true] {
        let mut h = known(named);
        let first = h.send("add", &["Kai"], "default", CAME);
        h.send("add", &["Kai"], "default", CAME + 10 * MINUTE);
        h.send("add", &["June"], "default", CAME + 11 * MINUTE);
        h.undo(&first, CAME + 12 * MINUTE);
        assert_eq!(h.due(), [CAME + 12 * MINUTE + USUAL], "named {named}");
    }
}

/// One reveal after the other: an undo changes in those that wait only what the undone switch did.
#[test]
fn an_undo_with_sequence_moves_nobody_elses_turn() {
    let sees = |h: &Waits, minute: i64| {
        notifier::process_due(&h.w.c, CAME + minute * MINUTE).unwrap();
        h.w.sorted_view()
    };
    for named in [false, true] {
        // Rin left by the last switch, not by the add after the undone one
        let mut h = known(named);
        h.sequence();
        let mistake = h.send("switch", &[], "default", CAME);
        h.send("add", &["Lee"], "default", CAME + MINUTE);
        h.send("switch", &["Kai", "Lee"], "extra_delay", CAME + 2 * MINUTE);
        h.undo(&mistake, CAME + 3 * MINUTE);
        assert_eq!(sees(&h, 91), ["Lee", "Rin"], "named {named}");
        assert_eq!(sees(&h, 93), ["Kai", "Lee"], "named {named}");

        // Kai is there by the last switch, not by the add after the undone one
        let mut h = known(named);
        h.sequence();
        let first = h.send("add", &["Kai"], "default", CAME);
        h.send("add", &["June"], "default", CAME + MINUTE);
        h.send("switch", &["Kai", "June"], "extra_delay", CAME + 2 * MINUTE);
        h.undo(&first, CAME + 3 * MINUTE);
        assert_eq!(sees(&h, 91), ["June", "Lee", "Rin"], "named {named}");
        assert_eq!(sees(&h, 93), ["June", "Kai"], "named {named}");

        // Rin left by a switch that stands, and came back by the last one
        let mut h = known(named);
        h.sequence();
        let first = h.send("add", &["June"], "default", CAME);
        h.send("remove", &["Rin"], "default", CAME + MINUTE);
        h.send("add", &["Kai"], "default", CAME + 2 * MINUTE);
        let lee = h.send("remove", &["Lee"], "default", CAME + 3 * MINUTE);
        h.undo(&first, CAME + 4 * MINUTE);
        h.send("add", &["Rin"], "default", CAME + 20 * MINUTE);
        h.undo(&lee, CAME + 21 * MINUTE);
        assert_eq!(sees(&h, 34), ["Kai", "Lee"], "named {named}: too soon for Rin");
        assert_eq!(sees(&h, 52), ["Kai", "Lee", "Rin"], "named {named}");
    }
}

/// Nobody told the friend of Kai (D-531): Kai was added twice and the first add undone, or a corrected list brought them
/// in. A tablet's older switch does, but by the time it has, Kai was not there yet: the usual delay from now (D-549).
#[test]
fn an_older_switch_tells_nobody_sooner_who_was_there() {
    for (named, twice, notify) in
        [(false, true, "default"), (false, false, "now"), (true, true, "now"), (true, false, "default")]
    {
        let mut h = known(named);
        if twice {
            let first = h.send("add", &["Kai"], "default", CAME);
            h.send("add", &["Kai"], "default", CAME + MINUTE);
            h.undo(&first, CAME + 12 * MINUTE);
        } else {
            let first = h.send("switch", &["Rin", "Lee"], "default", CAME);
            let entries = h.payload("switch", &["Rin", "Lee", "Kai"], "default")["entries"].clone();
            h.w.body(named, "amend", json!({"target_op_id": first, "entries": entries}), CAME + 12 * MINUTE);
        }
        notifier::process_due(&h.w.c, CAME + 12 * MINUTE).unwrap();
        let older = h.payload("add", &["June"], notify);
        let older = h.w.body_op(named, "add", older, CAME - 20 * MINUTE);
        let at = CAME + 13 * MINUTE;
        h.w.accept_from("tablet", older, at);
        let due = h.due();
        // (one more, newer than that and older than Kai, pulls nothing forward)
        let next = h.payload("remove", &["Lee"], "default");
        let next = h.w.body_op(named, "remove", next, CAME - 10 * MINUTE);
        h.w.accept_from("tablet", next, at + MINUTE);
        assert!(h.due()[0] >= due[0], "named {named}, {twice}: {:?} after {due:?}", h.due());
        assert!(due == [at + USUAL] || due == [CAME + 12 * MINUTE + USUAL], "named {named}, {twice}: {due:?}");
    }
}

/// The switch with the extra delay undone and redone has it again, from the redo on. One sent with `now` tells
/// nothing at once when it is redone, as a space sees it.
#[test]
fn a_redo_asks_for_the_extra_delay_again() {
    for named in [false, true] {
        let mut h = waits(named, "add", "Kai");
        let extra = h.extra.clone();
        h.undo(&extra, CAME + MINUTE);
        assert_eq!((h.due(), h.space().1), (vec![], None), "named {named}: undone");
        let at = CAME + 2 * MINUTE;
        h.w.body(named, "unretract", json!({"target_op_id": extra}), at);
        assert_eq!(h.due(), [at + LONG], "named {named}");
        let space_due = h.space().1.unwrap();
        assert!(space_due >= at + SETTLE + 75 * MINUTE, "named {named}: {}", (space_due - at) / MINUTE);
        h.told(&format!("named {named}"), at + LONG, space_due, &["Kai", "Lee", "Rin"]);

        let mut h = waits(named, "add", "Kai");
        let newer = h.send("add", &["June"], "now", CAME + MINUTE);
        h.undo(&newer, CAME + MINUTE + 5_000);
        h.w.body(named, "unretract", json!({"target_op_id": newer}), CAME + 2 * MINUTE);
        assert!(h.space().1.unwrap() >= CAME + 2 * MINUTE + SETTLE + 15 * MINUTE, "named {named}: now");
    }
}

/// Lee had gone a minute before the switch with the extra delay, which doesn't have him either. That first switch
/// undone, he went by the second, and its extra delay is for him too: also when something else carries it by then.
#[test]
fn an_undo_leaves_who_went_to_the_next_change() {
    for (named, carried) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut h = known(named);
        let first = h.send("switch", &["Rin"], "default", CAME - MINUTE);
        h.send("switch", &["Rin", "Kai"], "extra_delay", CAME);
        if carried {
            h.send("add", &["June"], "default", CAME + MINUTE);
        }
        h.undo(&first, CAME + 2 * MINUTE);
        h.send("remove", &["Kai"], "default", CAME + 3 * MINUTE);
        let at = format!("named {named}, carried {carried}");
        assert_eq!(h.due(), [CAME + LONG], "{at}");
        let then: &[&str] = if carried { &["June", "Rin"] } else { &["Rin"] };
        h.told(&at, CAME + LONG, h.space().1.unwrap(), then);
    }
}

/// A space remembers the extra delay that a `now` overrode, or a mistaken switch took away: undone, it waits as it
/// did, also when something else came in between, or was told.
#[test]
fn a_space_remembers_an_extra_delay_after_an_undo() {
    for named in [false, true] {
        for (action, who, then) in [("add", "Kai", &["Kai", "Lee", "Rin"][..]), ("remove", "Rin", &["Lee"])] {
            for (what, view) in [("add", &["June"][..]), ("switch", &["Rin", "Lee"]), ("switch", &["Lee", "June"])] {
                for notify in ["default", "now", "silent"] {
                    let at = format!("named {named}: {action} {who}; {what} {view:?}, {notify}");
                    let mut h = waits(named, action, who);
                    let newer = h.send(what, view, notify, CAME + MINUTE);
                    h.undo(&newer, CAME + MINUTE + 10_000);
                    assert_eq!(h.space().1, Some(h.space_due), "{at}");
                    h.told(&at, CAME + LONG, h.space_due, then);

                    let mut h = waits(named, action, who);
                    let mistake = h.send("switch", &["Rin", "Lee"], notify, CAME + MINUTE);
                    h.send("add", &["June"], "default", CAME + 2 * MINUTE);
                    notifier::process_due(&h.w.c, CAME + 40 * MINUTE).unwrap();
                    assert_eq!(h.space(), (["June", "Lee", "Rin"].map(String::from).to_vec(), None), "{at}");
                    h.undo(&mistake, CAME + 41 * MINUTE);
                    assert_eq!(h.space().1, Some(h.space_due), "{at}: something was told since");
                }
            }
        }
    }
}

/// Nothing holds a space longer than it must: once Kai is told, or came back by a switch of their own, or `now`
/// stands, the first switch's extra delay is over, whatever is undone later.
#[test]
fn a_space_forgets_an_extra_delay_that_is_over() {
    let usual = |h: &Waits, at: i64, what: &str| {
        let due = h.space().1.unwrap() - at - SETTLE;
        assert!((15 * MINUTE..=23 * MINUTE).contains(&due), "named {}: {what}: {}", h.named, due / MINUTE);
    };
    for named in [false, true] {
        let mut h = waits(named, "add", "Kai");
        h.send("switch", &["Rin", "Lee"], "default", CAME + MINUTE);
        h.send("add", &["Kai"], "default", CAME + 2 * MINUTE);
        usual(&h, CAME + 2 * MINUTE, "came back");
        let mistake = h.send("remove", &["Kai"], "default", CAME + 3 * MINUTE);
        h.undo(&mistake, CAME + 4 * MINUTE);
        usual(&h, CAME + 4 * MINUTE, "came back, and an undo");

        let mut h = waits(named, "add", "Kai");
        h.send("add", &["June"], "now", CAME + MINUTE);
        let mistake = h.send("switch", &["Rin", "Lee"], "default", CAME + 2 * MINUTE);
        h.undo(&mistake, CAME + 3 * MINUTE);
        usual(&h, CAME + 3 * MINUTE, "now stands");

        let mut h = waits(named, "add", "Kai");
        h.send("add", &["June"], "now", CAME + MINUTE);
        notifier::process_due(&h.w.c, CAME + 30 * MINUTE).unwrap();
        let waits: Option<String> = h.w.c.query_row("SELECT waits FROM space_front_view", [], |r| r.get(0)).unwrap();
        assert_eq!(waits, None, "named {named}: told");
    }
}

/// June came with an extra delay, by a switch that names Kai too, who was there by then; June left again, so the delay was
/// over. Kai's own switch undone, they came by that one, and it is for them.
#[test]
fn an_extra_delay_that_was_over_counts_for_who_came_by_it_after_an_undo() {
    for named in [false, true] {
        let mut h = known(named);
        let first = h.send("add", &["Kai"], "default", CAME);
        h.send("switch", &["Rin", "Lee", "Kai", "June"], "extra_delay", CAME + MINUTE);
        h.send("remove", &["June"], "default", CAME + 2 * MINUTE);
        assert_eq!(h.due(), [CAME + 2 * MINUTE + USUAL], "named {named}: over");
        h.undo(&first, CAME + 3 * MINUTE);
        assert_eq!(h.due(), [CAME + MINUTE + LONG], "named {named}: for Kai");
    }
}

/// The mistake is corrected instead: it was earlier, or Kai was there too. A space goes on waiting for the extra delay,
/// but not if the mistake was sent with `now`, which still stands. (A friend has the usual delay, D-550.)
#[test]
fn a_space_keeps_the_extra_delay_when_the_mistake_is_corrected() {
    for named in [false, true] {
        for (what, notify) in [("time", "default"), ("list", "default"), ("time", "now"), ("list", "now")] {
            let mut h = waits(named, "add", "Kai");
            let mistake = h.send("switch", &["Rin"], notify, CAME + MINUTE);
            let mut amend = match what {
                "time" => json!({"occurred_at": CAME - 30 * MINUTE}),
                _ => json!({"entries": h.payload("switch", &["Rin", "Kai"], notify)["entries"]}),
            };
            amend["target_op_id"] = json!(mistake);
            h.w.body(named, "amend", amend, CAME + 2 * MINUTE);
            h.send("add", &["June"], "default", CAME + 10 * MINUTE);
            let due = h.space().1.unwrap();
            assert_eq!(due >= h.space_due, notify == "default", "named {named}, {what}, {notify}: {}", due - CAME);
        }
    }
}

/// It is over for each of them alone. Kai came and Rin left with an extra delay; a mistaken switch takes that back, and
/// Kai comes back by a switch of their own. The mistake undone, Rin's leave still waits as it did.
#[test]
fn a_space_forgets_an_extra_delay_for_one_of_two() {
    for named in [false, true] {
        for notify in ["default", "now"] {
            let mut h = known(named);
            h.send("switch", &["Lee", "Kai"], "extra_delay", CAME);
            let due = h.space().1.unwrap();
            let mistake = h.send("switch", &["Rin", "Lee"], notify, CAME + MINUTE);
            h.send("add", &["Kai"], "default", CAME + 2 * MINUTE);
            let kai = h.space().1.unwrap();
            assert!(kai <= CAME + 2 * MINUTE + SETTLE + 23 * MINUTE, "named {named}, {notify}: Kai alone");
            h.undo(&mistake, CAME + 3 * MINUTE);
            assert_eq!(h.space().1, Some(due), "named {named}, {notify}: Rin's leave");
        }

        // two mistakes, each for one of them: undoing the first is enough for whom that was about
        let (kai, rin) = (("remove", "Kai"), ("add", "Rin"));
        for [first, second] in [[kai, rin], [rin, kai]] {
            let mut h = known(named);
            h.send("switch", &["Lee", "Kai"], "extra_delay", CAME);
            let due = h.space().1.unwrap();
            let mistake = h.send(first.0, &[first.1], "default", CAME + MINUTE);
            h.send(second.0, &[second.1], "default", CAME + 2 * MINUTE);
            assert_eq!(h.space().1, None, "named {named}: nothing to tell");
            h.undo(&mistake, CAME + 3 * MINUTE);
            assert_eq!(h.space().1, Some(due), "named {named}: {}", first.1);
        }
    }
}

/// A row from before the column has none, and does as it did: what waits keeps its time under a newer switch, and
/// an undone mistake has the usual delay.
#[test]
fn a_space_row_of_an_older_build() {
    for named in [false, true] {
        let mut h = waits(named, "add", "Kai");
        h.w.c.execute("UPDATE space_front_view SET waits = NULL", []).unwrap();
        h.send("add", &["June"], "default", CAME + MINUTE);
        assert_eq!(h.space().1, Some(h.space_due), "named {named}");
        let mistake = h.send("switch", &["Rin", "Lee"], "default", CAME + 2 * MINUTE);
        let at = CAME + 3 * MINUTE;
        h.undo(&mistake, at);
        let due = h.space().1.unwrap() - at - SETTLE;
        assert!((15 * MINUTE..=23 * MINUTE).contains(&due), "named {named}: {}", due / MINUTE);
    }
}
