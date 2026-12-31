//! What the pass reads: rows nobody can read, rows that go away while it runs, and what a success in between
//! does to a pause.

use super::*;

impl Server {
    /// A switch row of `friend` that nothing here writes.
    fn odd_row(
        &self,
        id: &dyn rusqlite::ToSql,
        friend: &dyn rusqlite::ToSql,
        payload: &str,
        due: &dyn rusqlite::ToSql,
    ) {
        let sql = "INSERT INTO notification(id, recipient_account_id, kind, payload, created_at, due_at)
                   VALUES (?1, ?2, 'switch', ?3, 1, ?4)";
        self.c.execute(sql, params![id, friend, payload, due]).unwrap();
    }

    fn rows_of(&self, account: &Account) -> i64 {
        let sql = "SELECT count(*) FROM notification
                   WHERE CASE WHEN json_valid(payload) THEN json_extract(payload, '$.target_account_id') END = ?1";
        self.c.query_row(sql, [&account.id], |r| r.get(0)).unwrap()
    }

    /// As soon as something of `first` is delivered, `gone` is no more: what a purge over a connection of its own
    /// can do between two rows of a pass.
    fn purge_after(&self, first: &str, gone: &str) {
        self.c
            .execute_batch(&format!(
                "CREATE TEMP TRIGGER purge AFTER UPDATE OF delivered_at ON notification WHEN {first}
                 BEGIN {gone}; END"
            ))
            .unwrap();
    }
}

fn of(row: &str, account: &Account) -> String {
    format!("json_extract({row}payload, '$.target_account_id') = '{}'", account.id)
}

/// Whatever is wrong with a row, in the text or in the columns, it is its own fault: it stops neither the
/// repairs, nor the reveals to the friend whose row it is, nor the count for their daily cap.
#[test]
fn a_damaged_switch_row_stops_nobody() {
    let blob: &[u8] = &[0xff, 0xfe];
    let target = r#"{"target_account_id":5,"state":"pending"}"#;
    type Value<'a> = &'a dyn rusqlite::ToSql;
    let rows: [(&str, Value, Option<Value>, &str, Value); 7] = [
        ("a number for the account", &"odd", None, target, &1),
        ("no JSON", &"odd", None, "not json", &1),
        ("no JSON, and not due yet", &"odd", None, "not json", &(NOW + 90 * HOUR)),
        ("no id", &rusqlite::types::Null, None, "{}", &1),
        ("an id that is no text", &blob, None, "{}", &1),
        ("a friend that is no text", &"odd", Some(&blob), "{}", &1),
        ("a time that is no whole number", &"odd", None, "{}", &1.5),
    ];
    for (what, id, friend, payload, due) in rows {
        let s = Server::new();
        let [a, v] = ["a", "v"].map(|name| s.account(name));
        s.follow(&v, &a, json!({"max_per_day": 5}));
        s.switch(&a, &[&a.member], NOW);
        s.odd_row(id, friend.unwrap_or(&v.id), payload, due);
        let mut worker = Worker::default();
        assert_eq!(s.said(&worker.pass(&s.c, FIRST)), [says("v", "a is fronting")], "{what}");
        assert!(s.said(&worker.pass(&s.c, FIRST + TICK)).is_empty(), "{what}");
        let waits = "SELECT count(*) FROM notification
                     WHERE delivered_at IS NULL AND cancelled_at IS NULL AND due_at <= ?1";
        assert_eq!(s.c.query_row(waits, [FIRST], |r| r.get::<_, i64>(0)).unwrap(), 0, "{what}: dropped");
    }
}

/// The same for chat alerts and the fronting a space sees.
#[test]
fn a_damaged_chat_alert_or_space_view_stops_nobody() {
    let s = Server::new();
    let [b, c] = ["b", "c"].map(|name| s.account(name));
    let club = s.space(&b, &[&c]);
    s.share_fronts(&club, &c);
    s.switch(&c, &[&c.member], NOW);
    for _ in 0..4 {
        s.mention(&club, &b, &c, NOW);
    }
    let ids: Vec<String> =
        s.c.prepare("SELECT id FROM notification WHERE kind = 'mention' ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
    for (set, id) in ["source_op_id = x'ff'", "id = x'ff'", "recipient_account_id = x'ff'"].iter().zip(&ids) {
        s.c.execute(&format!("UPDATE notification SET {set}, due_at = 1 WHERE id = ?1"), [id]).unwrap();
    }
    s.c.execute(
        "INSERT INTO space_front_view(space_id, account_id, pending, due_at) VALUES (x'ff', ?1, '[]', 1)",
        [&c.id],
    )
    .unwrap();
    let mut worker = Worker::default();
    assert_eq!(s.said(&worker.pass(&s.c, FIRST)), [says("c", "@x")]);
    assert!(s.space_sees(&club, &b, "c"));
    assert!(s.said(&worker.pass(&s.c, FIRST + HOUR)).is_empty());
}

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

/// Two alerts wait for the end of quiet hours under a cap of one a day: one goes out, the other falls into the
/// next summary (NOTIFICATIONS.md §2.12).
#[test]
fn alerts_held_by_quiet_hours_keep_to_the_daily_cap() {
    let s = Server::new();
    let [a, v] = ["a", "v"].map(|name| s.account(name));
    let of_day = |t: i64| {
        let minutes = t.div_euclid(MINUTE).rem_euclid(24 * 60);
        format!("{:02}:{:02}", minutes / 60, minutes % 60)
    };
    let quiet = json!({"from": of_day(FIRST - HOUR), "to": of_day(FIRST + 2 * HOUR)});
    s.follow(&v, &a, json!({"stacking": "sequence", "max_per_day": 1, "quiet_hours": quiet}));
    s.switch(&a, &[&a.member], NOW);
    s.switch(&a, &[&s.member(&a.id, "next")], NOW + MINUTE);
    let mut worker = Worker::default();
    assert!(s.said(&worker.pass(&s.c, FIRST + 5 * MINUTE)).is_empty());
    assert_eq!(s.reveals(&a), 2, "both are shown, and their alerts wait");
    assert_eq!(s.said(&worker.pass(&s.c, FIRST + 2 * HOUR)), [says("v", "a is fronting")]);
    let summary = s.due(&a);
    assert!(summary > FIRST + 2 * HOUR);
    assert!(s.said(&worker.pass(&s.c, summary - 1)).is_empty());
    assert_eq!(s.said(&worker.pass(&s.c, summary)), [says("v", "next")]);
}

/// A switch that is purged while the pass runs is neither sent nor written into any history again.
#[test]
fn what_is_purged_during_the_pass_is_neither_sent_nor_written() {
    let s = Server::new();
    let [a, b, v] = ["a", "b", "v"].map(|name| s.account(name));
    for followed in [&a, &b] {
        s.follow(&v, followed, json!({}));
    }
    s.switch(&a, &[&a.member], NOW);
    s.switch(&b, &[&b.member], NOW + 1000);
    let gone = format!("DELETE FROM notification WHERE {}", of("", &b));
    s.purge_after(&of("NEW.", &a), &gone);
    let mut worker = Worker::default();
    assert_eq!(s.said(&worker.pass(&s.c, FIRST + 1000)), [says("v", "a is fronting")]);
    assert_eq!((s.rows_of(&b), s.reveals(&b), s.view(&v, &b)), (0, 0, vec![]));
}

#[test]
fn a_chat_alert_purged_during_the_pass_is_not_sent() {
    let s = Server::new();
    let [b, c] = ["b", "c"].map(|name| s.account(name));
    let club = s.space(&b, &[&c]);
    for at in [NOW, NOW + 1000] {
        s.mention(&club, &b, &c, at);
    }
    s.purge_after("NEW.kind = 'mention'", "DELETE FROM notification WHERE id <> NEW.id");
    let mut worker = Worker::default();
    assert_eq!(s.said(&worker.pass(&s.c, FIRST)), [says("c", "@x")]);
}

#[test]
fn what_is_purged_before_its_summary_is_not_in_it() {
    let s = Server::new();
    let [a, v, w] = ["a", "v", "w"].map(|name| s.account(name));
    for friend in [&v, &w] {
        s.follow(friend, &a, json!({"digest_only": true, "stacking": "sequence"}));
    }
    s.switch(&a, &[&a.member], NOW);
    s.switch(&a, &[&s.member(&a.id, "next")], NOW + MINUTE);
    let mut worker = Worker::default();
    assert!(s.said(&worker.pass(&s.c, FIRST + 2 * MINUTE)).is_empty());
    // one summary is sent, and then the other friend's first row goes away
    let gone = "DELETE FROM notification WHERE recipient_account_id <> NEW.recipient_account_id
                AND json_extract(payload, '$.text') = 'a is fronting'";
    s.purge_after("NEW.delivered_at IS NOT NULL", gone);
    let mut texts: Vec<String> =
        s.said(&worker.pass(&s.c, FIRST + 25 * HOUR)).into_iter().map(|(_, text)| text).collect();
    texts.sort();
    assert_eq!(texts, ["a · next", "next"]);
}
