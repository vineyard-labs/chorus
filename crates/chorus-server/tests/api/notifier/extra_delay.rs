//! D-550: a switch sent with an extra delay keeps it when a newer one takes its place, for friends and for
//! spaces, as long as something of it is still untold; a newer one sent with `now` tells all that waits.

use chorus_core::identity::held::{Part, item_id};

use super::*;
use random::rename_levels;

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

    fn redo(&mut self, op: &str, at: i64) {
        self.w.body(self.named, "unretract", json!({"target_op_id": op}), at);
    }

    /// The worker looks every fifteen seconds until `to`.
    fn runs(&self, from: i64, to: i64) {
        for at in (from..=to).step_by(15_000) {
            notifier::process_due(&self.w.c, at).unwrap();
        }
    }

    fn amend(&mut self, op: &str, mut to: Value, at: i64) {
        to["target_op_id"] = json!(op);
        self.w.body(self.named, "amend", to, at);
    }

    /// `op` was a switch to exactly these.
    fn correct(&mut self, op: &str, who: &[&str], at: i64) {
        let entries = self.payload("switch", who, "default")["entries"].clone();
        self.amend(op, json!({"entries": entries}), at);
    }

    /// The held switch of `item`, from `happened`, was a switch to exactly these.
    fn place(&mut self, item: &str, who: &[&str], happened: i64, at: i64) {
        let entries = self.payload("switch", who, "default")["entries"].clone();
        let mut place = json!({"action": "switch", "history_only": true, "effective_at": happened,
            "entries": entries, "replaces": [item]});
        rename_levels(&mut place);
        let sys = self.w.sys.clone();
        let place = self.w.op(("front.change", 2), Some(&sys), place, at);
        let place = self.w.accept(place, at).id;
        let by = json!({"review_id": item, "resolution": "replaced", "by": [place]});
        self.w.push_v("phone", ("front.review_resolve", 2), None, by, at + 1);
    }

    /// A switch to somebody who was remapped, which is held: its item.
    fn held(&mut self, notify: &str, happened: i64) -> String {
        self.w.held_review(self.named, false);
        let old = self.w.member("Old", json!({"announce": "everyone"}));
        let heir = self.w.member("Heir", json!({"announce": "everyone"}));
        let split = json!({"effective_at": NOW - 9_000, "scope": "partial",
            "entries": [{"id": "e1", "from": [old], "to": [heir, self.ids[0]], "mode": "recreated", "past": "heirs"}]});
        self.w.push_v("phone", ("remap.create", 1), Some(&new_id(4, [250; 10])), split, happened - 1_000);
        let entries = json!([{"subject_type": "member", "subject_id": old, "level": "front"}]);
        let switch = self.w.body_op(self.named, "switch", json!({"entries": entries, "notify": notify}), happened);
        let id = self.w.accept(switch, happened).id;
        item_id(&id, &Part::Lineage)
    }

    /// When the reveals are due that wait: not the alerts that wait for a digest or the end of quiet hours.
    fn reveals(&self) -> Vec<i64> {
        let rows = pending_for(&self.w, &self.w.friend);
        let waits = |payload: &str| serde_json::from_str::<Value>(payload).unwrap()["state"] == "pending";
        rows.iter().filter(|(_, _, payload)| waits(payload)).map(|(_, at, _)| *at).collect()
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

        // also when an earlier switch brought them, and one that stands took them away again
        let mut h = known(named);
        h.send("add", &["Kai"], "default", CAME);
        h.send("remove", &["Kai"], "default", CAME + MINUTE);
        let back = h.send("add", &["Kai"], "default", CAME + 2 * MINUTE);
        h.send("add", &["Kai"], "default", CAME + 10 * MINUTE);
        h.send("add", &["June"], "default", CAME + 11 * MINUTE);
        h.undo(&back, CAME + 12 * MINUTE);
        assert_eq!(h.due(), [CAME + 12 * MINUTE + USUAL], "named {named}: came before, and went");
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

        // Rin goes, comes back by an undone switch and is there by the last one: not with the one in between, though
        // the friend still sees them when it is undone
        let mut h = known(named);
        h.sequence();
        h.send("remove", &["Rin"], "default", CAME);
        let back = h.send("add", &["Rin"], "default", CAME + MINUTE);
        h.send("add", &["June"], "default", CAME + 2 * MINUTE);
        h.send("switch", &["Rin", "June"], "extra_delay", CAME + 3 * MINUTE);
        h.undo(&back, CAME + 4 * MINUTE);
        assert_eq!(sees(&h, 91), ["June", "Lee"], "named {named}: too soon for Rin");
        assert_eq!(sees(&h, 94), ["June", "Rin"], "named {named}");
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

/// The mistake is corrected instead: it was earlier, or whoever came was there too (D-554). Everybody goes on waiting for
/// the extra delay, also when the mistake was told by then, but not if it was sent with `now`, which still stands.
#[test]
fn a_corrected_mistake_gives_the_extra_delay_back() {
    let turns = [("add", "Kai", &["Rin", "Kai"][..], &["June", "Kai", "Rin"][..]), ("remove", "Rin", &[], &["June"])];
    for (named, (action, who, list, then)) in [false, true].into_iter().flat_map(|n| turns.map(|t| (n, t))) {
        for (what, notify) in [("time", "default"), ("list", "default"), ("time", "now"), ("list", "now")] {
            for told in [false, true] {
                let at = format!("named {named}: {action} {who}, {what}, {notify}, told {told}");
                let mut h = waits(named, action, who);
                let mistake = h.send("switch", &["Rin"], notify, CAME + MINUTE);
                let corrected = CAME + if told { 40 * MINUTE } else { 2 * MINUTE };
                if told {
                    notifier::process_due(&h.w.c, corrected).unwrap();
                    assert_eq!(h.w.sorted_view(), ["Rin"], "{at}: precondition");
                }
                if what == "time" {
                    h.amend(&mistake, json!({"occurred_at": CAME - 30 * MINUTE}), corrected);
                } else {
                    h.correct(&mistake, list, corrected);
                }
                if action == "remove" {
                    let due = if notify == "now" { corrected + USUAL } else { CAME + LONG };
                    assert_eq!(h.due(), [due], "{at}: the correction");
                }
                let next = corrected + 5 * MINUTE;
                h.send("add", &["June"], "default", next);
                let due = if notify == "now" { next + USUAL } else { CAME + LONG };
                assert_eq!(h.due(), [due], "{at}");
                let last = h.send("add", &["Lee"], "default", next + MINUTE);
                h.undo(&last, next + 2 * MINUTE);
                let space_due = h.space().1.unwrap();
                assert_eq!(space_due >= h.space_due, notify == "default", "{at}: the space");
                notifier::process_due(&h.w.c, due - 1).unwrap();
                assert!(told != (h.w.sorted_view() != ["Rin"]), "{at}: too soon, {:?}", h.w.sorted_view());
                notifier::process_due(&h.w.c, due.max(next + 2 * MINUTE + USUAL)).unwrap();
                let left = if what == "time" && action == "remove" { &["June"][..] } else { then };
                assert_eq!(h.w.sorted_view(), left, "{at}");
            }
        }
    }
}

/// A `now` after the correction tells all, and somebody who left for good meanwhile has the delay of the switch that
/// brings them back.
#[test]
fn a_correction_gives_back_no_extra_delay_that_is_over() {
    for named in [false, true] {
        for told in [false, true] {
            let corrected = |notify| {
                let mut h = waits(named, "add", "Kai");
                let mistake = h.send("switch", &["Rin", "Lee"], notify, CAME + MINUTE);
                if told {
                    notifier::process_due(&h.w.c, CAME + 40 * MINUTE).unwrap();
                }
                h.correct(&mistake, &["Rin", "Lee", "Kai"], CAME + 41 * MINUTE);
                h
            };
            let at = CAME + 42 * MINUTE;
            let mut h = corrected("default");
            h.send("add", &["June"], "now", at);
            assert_eq!(h.due(), [at + SETTLE], "named {named}, told {told}: now");

            let mut h = corrected("default");
            h.send("remove", &["Kai"], "default", at);
            h.send("add", &["Kai"], "default", at + MINUTE);
            assert_eq!(h.due(), [at + MINUTE + USUAL], "named {named}, told {told}: left and came back");
        }
    }
}

/// The same mistake twice: the second had nothing to tell the friend, who was told the first. Undone in either order,
/// Kai waits for their own switch's extra delay, and so does Rin's leave.
#[test]
fn a_mistake_made_twice_gives_the_extra_delay_back() {
    for (named, first) in [(false, true), (false, false), (true, true), (true, false)] {
        for (action, who) in [("add", "Kai"), ("remove", "Rin")] {
            let at = format!("named {named}, the first one first {first}: {action} {who}");
            let mut h = waits(named, action, who);
            let one = h.send("switch", &["Rin", "June"], "default", CAME + MINUTE);
            notifier::process_due(&h.w.c, CAME + 32 * MINUTE).unwrap();
            assert_eq!(h.w.sorted_view(), ["June", "Rin"], "{at}: precondition");
            let two = h.send("switch", &["Rin", "June"], "default", CAME + 40 * MINUTE);
            let order = if first { [one, two] } else { [two, one] };
            h.undo(&order[0], CAME + 41 * MINUTE);
            h.undo(&order[1], CAME + 42 * MINUTE);
            h.send("add", &["June"], "default", CAME + 45 * MINUTE);
            assert_eq!(h.due(), [CAME + LONG], "{at}");
        }
    }
}

/// Kai is back by the undo of a switch that had nothing to tell, while a `now` stands: the next switch tells of them,
/// after its own usual delay. The `now` undone too, they wait for the extra delay after all, planned already or not.
#[test]
fn an_undone_now_gives_back_what_it_hid_from_an_undo() {
    for named in [false, true] {
        let mut h = waits(named, "add", "Kai");
        let mistake = h.send("switch", &["Rin", "Lee"], "default", CAME + MINUTE);
        let nothing = h.send("remove", &["Kai"], "default", CAME + 2 * MINUTE);
        h.undo(&mistake, CAME + 3 * MINUTE);
        let now = h.send("add", &["June"], "now", CAME + 4 * MINUTE);
        notifier::process_due(&h.w.c, CAME + 5 * MINUTE).unwrap();
        h.undo(&nothing, CAME + 6 * MINUTE);
        h.send("remove", &["Lee"], "default", CAME + 7 * MINUTE);
        assert_eq!(h.due(), [CAME + 7 * MINUTE + USUAL], "named {named}: the now stands");
        h.undo(&now, CAME + 8 * MINUTE);
        assert_eq!(h.due(), [CAME + LONG], "named {named}: it doesn't");
    }
}

/// Two mistakes took Kai away, the second with nothing to tell. The first one undone, June's reveal waits again without
/// Kai. The second one undone too, Kai's own part of it still counts for the switch that tells of them.
#[test]
fn an_extra_delay_counts_for_who_was_out_of_its_reveal_for_a_while() {
    for named in [false, true] {
        let mut h = known(named);
        h.send("switch", &["Rin", "Lee", "Kai", "June"], "extra_delay", CAME);
        let first = h.send("switch", &["Rin", "Lee"], "default", CAME + MINUTE);
        let second = h.send("remove", &["Kai"], "default", CAME + 2 * MINUTE);
        h.undo(&first, CAME + 3 * MINUTE);
        let now = h.send("remove", &["Lee"], "now", CAME + 4 * MINUTE);
        notifier::process_due(&h.w.c, CAME + 5 * MINUTE).unwrap();
        assert_eq!(h.w.sorted_view(), ["June", "Rin"], "named {named}: precondition");
        h.undo(&second, CAME + 6 * MINUTE);
        h.undo(&now, CAME + 7 * MINUTE);
        h.send("remove", &["Rin"], "default", CAME + 8 * MINUTE);
        assert_eq!(h.due(), [CAME + LONG], "named {named}");
    }
}

/// Rin left by one switch, and is not in a later one with an extra delay either, with another in between. The first one
/// undone, they left by the later one, and its extra delay is for them.
#[test]
fn an_undo_leaves_who_went_to_a_later_change_with_others_between() {
    for named in [false, true] {
        let mut h = known(named);
        let first = h.send("remove", &["Rin"], "default", CAME - 2 * MINUTE);
        h.send("add", &["Kai"], "default", CAME - MINUTE);
        h.send("switch", &["Lee"], "extra_delay", CAME);
        h.send("add", &["June"], "default", CAME + MINUTE);
        h.undo(&first, CAME + 2 * MINUTE);
        assert_eq!(h.due(), [CAME + LONG], "named {named}");
        h.told(&format!("named {named}"), CAME + LONG, h.space().1.unwrap(), &["June", "Lee"]);
    }
}

/// A held switch was placed as somebody by mistake, and is placed as somebody else: whom the first placement had taken
/// away wait on (D-554). Not if a switch that stands had taken them away before.
#[test]
fn a_held_switch_placed_as_somebody_else_gives_the_extra_delay_back() {
    let _g = chorus_server::held::enable_ident3_for_test();
    for (named, told, left) in [
        (false, false, false),
        (false, true, false),
        (true, false, false),
        (true, true, false),
        (false, true, true),
        (true, false, true),
    ] {
        let at = format!("named {named}, told {told}, left before {left}");
        let mut h = known(named);
        h.send("add", &["Kai"], "extra_delay", CAME);
        let space_due = h.space().1.unwrap();
        if left {
            h.send("remove", &["Kai"], "default", CAME + MINUTE);
        }
        let happened = CAME + 2 * MINUTE;
        let item = h.held("default", happened);
        h.place(&item, &["June"], happened, CAME + 3 * MINUTE);
        let again = CAME + if told { 40 * MINUTE } else { 4 * MINUTE };
        notifier::process_due(&h.w.c, again).unwrap();
        assert_eq!(h.w.sorted_view() == ["June"], told, "{at}: precondition");
        h.place(&item, &["Rin", "Lee", "Kai"], happened, again);
        let next = again + MINUTE;
        h.send("add", &["June"], "default", next);
        assert_eq!(h.due(), [if left { next + USUAL } else { CAME + LONG }], "{at}");
        assert_eq!(h.space().1.unwrap() >= space_due, !left, "{at}: the space");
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

/// Kai came with an extra delay and was seen by the friend, whose alert waits for the day's digest, or for the end of
/// their quiet hours. A mistake takes Kai away and is told too. Undone or corrected, nothing of the extra delay is left:
/// Kai comes back after the usual delay, and nobody waits for the alert's time.
#[test]
fn an_extra_delay_is_over_once_it_is_told_though_the_alert_waits() {
    for (named, alert) in [(false, "digest"), (true, "digest"), (false, "quiet hours"), (true, "quiet hours")] {
        for corrected in [false, true] {
            let at = format!("named {named}, {alert}, corrected {corrected}");
            let mut h = known(named);
            if alert == "digest" {
                let hour = json!({"min_s": 3600, "max_s": 3600});
                let rules =
                    json!({"stacking": "collapse", "allow_now": true, "extra_delay": hour, "digest_only": true});
                h.w.rules(rules, NOW + HOUR);
            } else {
                let follow: String = h.w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
                let prefs = json!({"quiet_hours": {"from": "15:00", "to": "08:00"}, "tz_offset_min": 0});
                follows::set_prefs(&h.w.c, &h.w.friend, &follow, prefs, NOW + HOUR).unwrap();
            }
            h.send("add", &["Kai"], "extra_delay", CAME);
            notifier::process_due(&h.w.c, CAME + LONG).unwrap();
            assert_eq!(h.w.sorted_view(), ["Kai", "Lee", "Rin"], "{at}: precondition");
            let alerted = h.due();
            assert!(alerted.len() == 1 && alerted[0] > CAME + 5 * HOUR / 2, "{at}: precondition, the alert waits");

            let mistake = h.send("switch", &["Rin", "Lee"], "default", CAME + 100 * MINUTE);
            notifier::process_due(&h.w.c, CAME + 100 * MINUTE + USUAL).unwrap();
            assert_eq!(h.w.sorted_view(), ["Lee", "Rin"], "{at}: precondition");
            let mut next = CAME + 135 * MINUTE;
            if corrected {
                h.correct(&mistake, &["Rin", "Lee", "Kai"], next);
                assert!(h.reveals().is_empty(), "{at}: a correction brings nobody in");
            } else {
                h.undo(&mistake, next);
                assert_eq!(h.reveals(), [next + USUAL], "{at}");
            }
            next += 5 * MINUTE;
            h.send("add", &["June"], "default", next);
            assert_eq!(h.reveals(), [next + USUAL], "{at}: the next switch");
        }
    }
}

/// Rin left with an extra delay, a mistake that brought them back was told, and then this friend may not see Rin any
/// more. The mistake corrected or undone, Rin goes after the usual delay, and Kai waits for nothing else either.
#[test]
fn who_may_not_be_seen_any_more_waits_for_no_extra_delay() {
    for (named, corrected) in [(false, false), (false, true), (true, false), (true, true)] {
        let at = format!("named {named}, corrected {corrected}");
        let mut h = waits(named, "remove", "Rin");
        let mistake = h.send("switch", &["Rin", "Lee", "June"], "default", CAME + MINUTE);
        notifier::process_due(&h.w.c, CAME + MINUTE + USUAL).unwrap();
        assert_eq!(h.w.sorted_view(), ["June", "Lee", "Rin"], "{at}: precondition");
        let rin = h.ids[2].clone();
        h.w.announce(&rin, json!("nobody"), CAME + 35 * MINUTE);
        let mut next = CAME + 40 * MINUTE;
        if corrected {
            h.correct(&mistake, &["Lee", "June"], next);
        } else {
            h.undo(&mistake, next);
        }
        next += 5 * MINUTE;
        h.send("add", &["Kai"], "default", next);
        assert_eq!(h.due(), [next + USUAL], "{at}");
        notifier::process_due(&h.w.c, next + USUAL).unwrap();
        let then: &[&str] = if corrected { &["June", "Kai", "Lee"] } else { &["Kai", "Lee"] };
        assert_eq!(h.w.sorted_view(), then, "{at}");
    }
}

/// Who came is another matter: Kai, whom a mistake took away, may not be seen for a while, and then may again. An undo
/// in between puts them back into what waits, so they come no sooner than their own switch asked (NOTIFICATIONS §3,
/// "the order of edits before the due time doesn't matter"), and June, who is told with them, waits too. A correction
/// brings nobody in: June has the usual delay.
#[test]
fn who_may_be_seen_again_still_waits_for_the_extra_delay() {
    for (named, corrected) in [(false, false), (false, true), (true, false), (true, true)] {
        let at = format!("named {named}, corrected {corrected}");
        let mut h = waits(named, "add", "Kai");
        let mistake = h.send("switch", &["Rin", "Lee"], "default", CAME + MINUTE);
        let june = CAME + 35 * MINUTE;
        notifier::process_due(&h.w.c, june).unwrap();
        h.send("add", &["June"], "default", june);
        let kai = h.ids[0].clone();
        h.w.announce(&kai, json!("nobody"), june + MINUTE);
        if corrected {
            h.correct(&mistake, &["Rin", "Lee", "Kai"], june + 2 * MINUTE);
        } else {
            h.undo(&mistake, june + 2 * MINUTE);
        }
        h.w.announce(&kai, json!("everyone"), june + 3 * MINUTE);
        assert_eq!(h.due(), [if corrected { june + USUAL } else { CAME + LONG }], "{at}");
        notifier::process_due(&h.w.c, CAME + LONG - 1).unwrap();
        assert!(!h.w.sorted_view().contains(&"Kai".to_string()), "{at}: too soon");
        notifier::process_due(&h.w.c, CAME + LONG).unwrap();
        let then: &[&str] = if corrected { &["June", "Lee", "Rin"] } else { &["June", "Kai", "Lee", "Rin"] };
        assert_eq!(h.w.sorted_view(), then, "{at}");
    }
}

/// A held switch is placed three times, the second time in a way that tells the friend nothing: whom the first
/// placement took away wait for their extra delay all the same.
#[test]
fn a_held_switch_placed_three_times_gives_the_extra_delay_back() {
    let _g = chorus_server::held::enable_ident3_for_test();
    for (named, second) in [(false, &["June"][..]), (true, &["June"]), (false, &["Rin"]), (true, &["Rin"])] {
        let at = format!("named {named}, the second time as {second:?}");
        let mut h = waits(named, "add", "Kai");
        let happened = CAME + 2 * MINUTE;
        let item = h.held("default", happened);
        h.place(&item, &["June"], happened, CAME + 3 * MINUTE);
        h.place(&item, second, happened, CAME + 4 * MINUTE);
        h.place(&item, &["June", "Kai"], happened, CAME + 5 * MINUTE);
        assert_eq!(h.due(), [CAME + LONG], "{at}");
    }
}

/// A held switch asked for an extra delay and is placed twice with the same people. The space waits for it all the
/// same once a mistake in between is undone, also when it is placed as somebody else after that.
#[test]
fn a_space_keeps_the_extra_delay_of_a_held_switch_placed_twice() {
    let _g = chorus_server::held::enable_ident3_for_test();
    for (named, times) in [(false, 2), (true, 2), (false, 3), (true, 3)] {
        let at = format!("named {named}, {times} times");
        let mut h = known(named);
        let item = h.held("extra_delay", CAME);
        for n in 1..=times {
            h.place(&item, &["Rin", "Lee", "June"], CAME, CAME + n * MINUTE);
        }
        let due = h.space().1.unwrap();
        assert!(due >= CAME + 75 * MINUTE, "{at}: precondition");
        let mistake = h.send("switch", &["Rin", "Lee"], "default", CAME + 5 * MINUTE);
        h.undo(&mistake, CAME + 6 * MINUTE);
        assert_eq!(h.space().1, Some(due), "{at}");
        // (what it was placed as before counts no more)
        h.place(&item, &["Rin", "Lee"], CAME, CAME + 7 * MINUTE);
        assert_eq!(h.space().1, None, "{at}: nobody is left to wait for");
        h.send("add", &["June"], "default", CAME + 8 * MINUTE);
        assert!(h.space().1.unwrap() < CAME + 8 * MINUTE + SETTLE + 24 * MINUTE, "{at}: June by another switch");
    }
}

/// **Known fault, not fixed** (docs/NOTES.md, "A switch without news leaves no row"): random history 1386, with
/// `sequence`. Rin came by a switch that is undone and redone, and by another in between. That one undone too, they are
/// there by the redo, which counts from when it was made (NOTIFICATIONS §3): they should come a whole delay after it, but
/// come with Kai, ten minutes early.
#[test]
#[ignore = "known fault, see docs/NOTES.md"]
fn who_is_left_by_a_redo_alone_waits_the_usual_delay_from_it() {
    let mut wrong = Vec::new();
    for named in [false, true] {
        let mut h = known(named);
        h.sequence();
        h.send("switch", &[], "default", CAME);
        notifier::process_due(&h.w.c, CAME + HOUR).unwrap();
        assert!(h.w.sorted_view().is_empty(), "precondition");
        let at = |minute: i64| CAME + 2 * HOUR + minute * MINUTE;
        h.send("add", &["June"], "default", at(0));
        let left = h.send("remove", &["June"], "default", at(2));
        h.runs(at(2), at(182));
        h.undo(&left, at(182));
        let rin = h.send("add", &["Rin"], "default", at(183));
        h.send("add", &["Lee"], "default", at(191));
        let other = h.send("switch", &["Rin"], "default", at(192));
        h.undo(&rin, at(204));
        h.send("add", &["Kai"], "default", at(211));
        h.runs(at(211), at(221));
        h.redo(&rin, at(221));
        h.runs(at(221), at(225));
        h.undo(&other, at(225));
        h.runs(at(225), at(221) + USUAL - 1);
        if h.w.sorted_view().contains(&"Rin".to_string()) {
            wrong.push(format!("named {named}: too soon"));
        }
        h.runs(at(221) + USUAL, at(225) + USUAL);
        assert_eq!(h.w.sorted_view(), ["June", "Kai", "Lee", "Rin"], "named {named}");
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// **Known faults, not fixed** (docs/NOTES.md, "A switch without news leaves no row"). Somebody in front isn't shown
/// until the next switch, or comes a few minutes early, once a switch that had told the friend nothing is undone or
/// redone. The first two are random histories 891 and 1402, and the next two the shortest of their kind.
#[test]
#[ignore = "known fault, see docs/NOTES.md"]
fn an_undo_after_a_switch_without_news_shows_who_is_in_front() {
    let shown = |what: &str, h: &Waits, at: i64, then: &[&str]| {
        notifier::process_due(&h.w.c, at + USUAL).unwrap();
        let seen = h.w.sorted_view();
        if seen == then { None } else { Some(format!("{what}: {seen:?}, not {then:?}")) }
    };
    let mut wrong = Vec::new();
    for named in [false, true] {
        let mut h = known(named);
        let first = h.send("add", &["Kai"], "default", CAME);
        h.undo(&first, CAME + 7 * MINUTE);
        let second = h.send("add", &["Kai"], "default", CAME + 8 * MINUTE);
        let june = h.send("add", &["June"], "default", CAME + 15 * MINUTE);
        h.redo(&first, CAME + 21 * MINUTE);
        h.undo(&second, CAME + 33 * MINUTE);
        h.send("add", &["June"], "default", CAME + 40 * MINUTE);
        h.undo(&june, CAME + 53 * MINUTE);
        wrong.extend(shown("891", &h, CAME + 53 * MINUTE, &["June", "Kai", "Lee", "Rin"]));

        let mut h = known(named);
        h.send("add", &["June"], "extra_delay", CAME);
        let now = h.send("switch", &["Rin", "Lee"], "now", CAME + 6 * MINUTE);
        notifier::process_due(&h.w.c, CAME + 7 * MINUTE).unwrap();
        let same = h.send("switch", &["Rin", "Lee"], "default", CAME + 61 * MINUTE);
        h.undo(&now, CAME + 65 * MINUTE);
        h.undo(&same, CAME + 74 * MINUTE);
        h.send("remove", &["Rin"], "default", CAME + 83 * MINUTE);
        h.redo(&same, CAME + 89 * MINUTE);
        h.undo(&same, CAME + 106 * MINUTE);
        wrong.extend(shown("1402", &h, CAME + 106 * MINUTE, &["June", "Lee"]));

        let mut h = known(named);
        let first = h.send("switch", &["Kai"], "default", CAME);
        h.send("switch", &["Kai"], "default", CAME + MINUTE);
        h.undo(&first, CAME + 2 * MINUTE);
        wrong.extend(shown("the same switch twice", &h, CAME + 2 * MINUTE, &["Kai"]));

        let mut h = known(named);
        let first = h.send("switch", &["Kai"], "default", CAME);
        let second = h.send("switch", &["Kai"], "default", CAME + MINUTE);
        h.undo(&first, CAME + 2 * MINUTE);
        h.send("add", &["June"], "default", CAME + 3 * MINUTE);
        let redone = CAME + 13 * MINUTE;
        h.redo(&first, redone);
        h.undo(&second, CAME + 14 * MINUTE);
        notifier::process_due(&h.w.c, redone + USUAL - 1).unwrap();
        if h.w.sorted_view().contains(&"Kai".to_string()) {
            wrong.push("a redo: Kai comes too soon".into());
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
