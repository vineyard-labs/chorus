//! What a success in between does to a pause.

use super::*;

/// A pause grows until the row itself is dealt with. That a summary could be read, or that another row of its
/// line went out first, is no success of the summary.
#[test]
fn a_summary_that_goes_on_failing_waits_longer_each_time() {
    let s = Server::new();
    let [a, v] = ["a", "v"].map(|name| s.account(name));
    s.follow(&v, &a, json!({"digest_only": true, "stacking": "sequence"}));
    s.switch(&a, &[&a.member], NOW);
    let mut worker = Worker::default();
    worker.pass(&s.c, FIRST);
    let mut at = s.due(&a);
    // a switch that is revealed in each of these passes, before the summary is tried
    let next = |at: i64| s.switch(&a, &[&s.member(&a.id, "next")], at - 31 * MINUTE);
    for pause in [1, 2, 4] {
        next(at);
        s.fail("broken", "UPDATE OF delivered_at ON notification", &a);
        let before = s.reveals(&a);
        assert!(s.said(&worker.pass(&s.c, at)).is_empty());
        assert_eq!(s.reveals(&a), before + 1);
        s.heal("broken");
        assert!(s.said(&worker.pass(&s.c, at + pause * MINUTE - 1)).is_empty(), "{pause} minutes");
        at += pause * MINUTE;
    }
    assert_eq!(s.said(&worker.pass(&s.c, at)).len(), 1);
}

/// Once what a whole account shares can be read again, its next failure starts with the shortest pause.
#[test]
fn a_success_in_between_starts_the_pause_over() {
    let s = Server::new();
    let [a, v] = ["a", "v"].map(|name| s.account(name));
    s.follow(&v, &a, json!({}));
    let mut worker = Worker::default();
    worker.pass(&s.c, NOW - MINUTE);
    let set = |to: &str| {
        let sql = format!("UPDATE member SET notify_policy = CAST(notify_policy AS {to}) WHERE id = ?1");
        s.c.execute(&sql, [&a.member]).unwrap();
    };
    s.switch(&a, &[&a.member], NOW);
    set("BLOB");
    assert!(s.said(&worker.pass(&s.c, FIRST)).is_empty());
    set("TEXT");
    assert_eq!(s.said(&worker.pass(&s.c, FIRST + MINUTE)).len(), 1);
    s.switch(&a, &[&s.member(&a.id, "next")], FIRST + 2 * MINUTE);
    let due = s.due(&a);
    set("BLOB");
    assert!(s.said(&worker.pass(&s.c, due)).is_empty());
    set("TEXT");
    assert!(s.said(&worker.pass(&s.c, due + MINUTE - 1)).is_empty());
    assert_eq!(s.said(&worker.pass(&s.c, due + MINUTE)).len(), 1);
}
