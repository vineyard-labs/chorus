//! What fails in the worker's pass holds back only itself (P12 and what belongs to it): everybody else's
//! switches, chat alerts and space fronts go out, nothing is told early or twice, and it is tried again
//! after a pause that grows.

use std::sync::atomic::{AtomicU64, Ordering};

use chorus_core::id::new_id;
use chorus_server::notifier::{Pass, Worker};
use chorus_server::{db, follows, ingest, notifier, push, space_fronts};
use p256::elliptic_curve::sec1::ToSec1Point;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::{FIRST, HOUR, MINUTE, NOW};

mod rereads;

const AUTH: [u8; 16] = [8; 16];
const TICK: i64 = 5_000;

fn id() -> String {
    static N: AtomicU64 = AtomicU64::new(1);
    let n = N.fetch_add(1, Ordering::Relaxed).to_be_bytes();
    new_id(1, [0, 0, n[0], n[1], n[2], n[3], n[4], n[5], n[6], n[7]])
}

/// Systems with one member each, their friends, and everybody's phone.
struct Server {
    c: Connection,
    key: p256::SecretKey,
}

struct Account {
    id: String,
    member: String,
}

impl Server {
    fn new() -> Server {
        let mut c = db::open_memory().unwrap();
        db::migrate(&mut c).unwrap();
        db::set_meta(&c, "instance_id", "isolation").unwrap();
        Server { c, key: p256::SecretKey::from_slice(&[5; 32]).unwrap() }
    }

    fn op(&self, who: &str, kind: &str, scope: &str, entity: &str, payload: Value, at: i64) {
        ingest::server_op(&self.c, who, kind, scope, Some(entity), payload, at).unwrap();
    }

    fn own(&self, who: &str, kind: &str, entity: &str, payload: Value, at: i64) {
        self.op(who, kind, &format!("account:{who}"), entity, payload, at);
    }

    /// An account called `handle`, its member of the same name, and a phone of that name.
    fn account(&self, handle: &str) -> Account {
        let account = id();
        self.c
            .execute(
                "INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', ?2, 0)",
                [account.as_str(), handle],
            )
            .unwrap();
        chorus_server::access::scope::grant(&self.c, &account, &format!("account:{account}")).unwrap();
        let member = self.member(&account, handle);
        self.c
            .execute(
                "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
                 VALUES (?1,?2,?1,?1,'android','k',0)",
                [handle, account.as_str()],
            )
            .unwrap();
        let registration = push::Registration {
            endpoint: format!("https://push.example/{handle}"),
            p256dh: push::b64url(self.key.public_key().to_sec1_point(false).as_bytes()),
            auth: push::b64url(&AUTH),
        };
        push::register(&self.c, handle, &registration).unwrap();
        Account { id: account, member }
    }

    fn member(&self, account: &str, name: &str) -> String {
        let member = id();
        let payload = json!({"name": name, "notify_policy": {"announce": "everyone"}});
        self.own(account, "member.create", &member, payload, NOW - HOUR);
        member
    }

    /// `friend` follows `account`: 30 minutes' delay, exact times, and whatever `more` says.
    fn follow(&self, friend: &Account, account: &Account, more: Value) {
        let handle: String =
            self.c.query_row("SELECT handle FROM account WHERE id = ?1", [&account.id], |r| r.get(0)).unwrap();
        let (follow, _) = follows::request(&self.c, &friend.id, &format!("@{handle}"), NOW - HOUR).unwrap();
        self.own(&account.id, "follow.accept", &follow, json!({}), NOW - HOUR);
        let mut ceiling = json!({"delay":{"min_s":1800,"max_s":1800},"levels":["front"],"time":{"mode":"exact"}});
        ceiling.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        self.own(&account.id, "follow.set_ceiling", &follow, json!({"ceiling": ceiling}), NOW - HOUR);
    }

    /// Put `who` in `account`'s front.
    fn switch(&self, account: &Account, who: &[&str], at: i64) {
        let entries: Vec<Value> =
            who.iter().map(|m| json!({"subject_type": "member", "subject_id": m, "level": "front"})).collect();
        self.own(&account.id, "front.switch", &id(), json!({"entries": entries}), at);
    }

    /// The account's member has an hour on top, and the row that waits is an older build's, without it.
    fn older_build(&self, account: &Account) {
        let hour = json!({"notify_policy":{"announce":"everyone","extra_delay_range":{"min_s":3600,"max_s":3600}}});
        self.own(&account.id, "member.set", &account.member, hour, NOW - MINUTE);
        self.switch(account, &[&account.member], NOW);
        let sql = "UPDATE notification SET due_at = ?1 WHERE json_extract(payload, '$.target_account_id') = ?2";
        assert_eq!(self.c.execute(sql, params![FIRST, account.id]).unwrap(), 1);
    }

    /// A shared space of `owner` and `others` with one channel.
    fn space(&self, owner: &Account, others: &[&Account]) -> (String, String) {
        let (space, channel) = (id(), id());
        let scope = format!("space:{space}");
        let members: Vec<&Account> = others.iter().copied().chain([owner]).collect();
        for who in &members {
            chorus_server::access::scope::grant(&self.c, &who.id, &scope).unwrap();
        }
        self.op(&owner.id, "space.create", &scope, &space, json!({"kind":"shared","name":"Club"}), NOW - HOUR);
        for who in members {
            self.op(&owner.id, "space.join", &scope, &space, json!({"account_id": who.id}), NOW - HOUR);
        }
        let general = json!({"space_id": space, "kind": "text", "name": "general"});
        self.op(&owner.id, "channel.create", &scope, &channel, general, NOW - HOUR);
        (space, channel)
    }

    /// `from` mentions `to`'s member.
    fn mention(&self, (space, channel): &(String, String), from: &Account, to: &Account, at: i64) {
        let who = json!([{"type":"mention","offset":0,"length":2,"target_type":"member","target_id":to.member}]);
        let message = json!({"channel_id": channel, "authors": [from.member], "text": "@x", "entities": who});
        self.op(&from.id, "message.send", &format!("space:{space}"), &id(), message, at);
    }

    /// `account` shares its fronts with the space, ten minutes later at the least; when they are due.
    fn share_fronts(&self, (space, _): &(String, String), account: &Account) {
        let on = json!({"fronts": true, "fronts_delay_min": 10});
        self.op(&account.id, "space.set_sharing", &format!("space:{space}"), space, on, NOW - HOUR);
    }

    fn space_due(&self, (space, _): &(String, String), account: &Account) -> i64 {
        let sql = "SELECT due_at FROM space_front_view WHERE space_id = ?1 AND account_id = ?2";
        self.c.query_row(sql, [space, &account.id], |r| r.get(0)).unwrap()
    }

    fn space_sees(&self, (space, _): &(String, String), viewer: &Account, name: &str) -> bool {
        space_fronts::list(&self.c, &viewer.id, space).unwrap().to_string().contains(&format!("\"{name}\""))
    }

    /// From now on, `what` on a switch row of `account` fails.
    fn fail(&self, name: &str, what: &str, account: &Account) {
        self.trigger(name, what, &format!("json_extract(OLD.payload, '$.target_account_id') = '{}'", account.id));
    }

    fn trigger(&self, name: &str, what: &str, when: &str) {
        self.c
            .execute_batch(&format!(
                "CREATE TEMP TRIGGER {name} BEFORE {what} WHEN {when} BEGIN SELECT RAISE(ABORT, 'injected'); END"
            ))
            .unwrap();
    }

    fn heal(&self, name: &str) {
        self.c.execute_batch(&format!("DROP TRIGGER {name}")).unwrap();
    }

    /// What the pushes of a pass say: the phone, and the text of the alert.
    fn said(&self, pass: &Pass) -> Vec<(String, String)> {
        assert!(pass.failed.is_none(), "{:?}", pass.failed);
        self.texts(pass)
    }

    fn texts(&self, pass: &Pass) -> Vec<(String, String)> {
        let text = |o: &push::Outbound| {
            let plain = push::decrypt(&self.key, &AUTH, &o.body).unwrap();
            let v: Value = serde_json::from_slice(&plain).unwrap();
            (o.device_id.clone(), v["text"].as_str().unwrap().to_string())
        };
        pass.pushes.iter().map(text).collect()
    }

    /// Who `friend` is shown in front of `account`.
    fn view(&self, friend: &Account, account: &Account) -> Vec<String> {
        let v = notifier::follower_view(&self.c, &friend.id, &account.id).unwrap().unwrap();
        v["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect()
    }

    /// How often anything of `account` was revealed to anybody.
    fn reveals(&self, account: &Account) -> i64 {
        let sql = "SELECT count(*) FROM follower_front_log WHERE target_account_id = ?1";
        self.c.query_row(sql, [&account.id], |r| r.get(0)).unwrap()
    }

    /// When the one waiting switch of `account` is due.
    fn due(&self, account: &Account) -> i64 {
        let sql = "SELECT due_at FROM notification WHERE json_extract(payload, '$.target_account_id') = ?1
                   AND delivered_at IS NULL AND cancelled_at IS NULL";
        self.c.query_row(sql, [&account.id], |r| r.get(0)).unwrap()
    }
}

fn says(phone: &str, text: &str) -> (String, String) {
    (phone.into(), text.into())
}

/// **P12.** A's repair fails and goes on failing. B's switch, C's chat alert and the fronting a space sees go
/// out at their times. A is tried again after 1, 2, 4 minutes, and its switch is told once, at the time the
/// repair gives it.
#[test]
fn only_the_account_whose_repair_fails_waits_and_it_comes_back_once() {
    let s = Server::new();
    let [a, b, c, v] = ["a", "b", "c", "v"].map(|name| s.account(name));
    for followed in [&a, &b] {
        s.follow(&v, followed, json!({}));
    }
    s.older_build(&a);
    s.switch(&b, &[&b.member], NOW);
    let club = s.space(&b, &[&c]);
    s.share_fronts(&club, &c);
    s.switch(&c, &[&c.member], NOW);
    s.mention(&club, &b, &c, NOW);
    s.fail("broken", "UPDATE OF due_at ON notification", &a);

    let mut worker = Worker::default();
    let start = NOW + 2 * MINUTE;
    assert_eq!(s.said(&worker.pass(&s.c, start)), [says("c", "@x")], "C's chat goes out in the very first pass");
    for later in [1, 3] {
        assert!(s.said(&worker.pass(&s.c, start + later * MINUTE)).is_empty());
    }
    let shown_at = s.space_due(&club, &c);
    worker.pass(&s.c, shown_at - 1);
    assert!(!s.space_sees(&club, &b, "c"));
    worker.pass(&s.c, shown_at);
    assert!(s.space_sees(&club, &b, "c"), "the space's fronting has its own time");
    assert_eq!(s.due(&a), FIRST, "not repaired");
    s.heal("broken");
    assert_eq!(s.said(&worker.pass(&s.c, FIRST)), [says("v", "b is fronting")]);
    assert_eq!((s.view(&v, &a), s.reveals(&a)), (vec![], 0));
    assert_eq!(s.due(&a), FIRST + HOUR, "repaired by now");
    assert!(s.said(&worker.pass(&s.c, FIRST + HOUR - 1)).is_empty());
    assert_eq!(s.said(&worker.pass(&s.c, FIRST + HOUR)), [says("v", "a is fronting")]);
    assert_eq!(s.view(&v, &a), ["a"]);
    for later in [TICK, HOUR, 25 * HOUR] {
        assert!(s.said(&worker.pass(&s.c, FIRST + HOUR + later)).is_empty());
    }
    assert_eq!((s.reveals(&a), s.reveals(&b)), (1, 1));
}

/// The pause doubles from a minute to a quarter of an hour, whatever the ticks in between, and nothing of A is told while
/// it lasts, however long ago it was due.
#[test]
fn a_failing_repair_is_tried_after_a_growing_pause() {
    let s = Server::new();
    let [a, v] = ["a", "v"].map(|name| s.account(name));
    s.follow(&v, &a, json!({}));
    s.older_build(&a);
    let mut worker = Worker::default();
    let mut at = NOW + 10 * MINUTE;
    s.fail("broken", "UPDATE OF due_at ON notification", &a);
    worker.pass(&s.c, at);
    for pause in [1, 2, 4, 8, 15, 15, 15, 15, 15] {
        // healed only while no try is due: the ticks in between must not try
        s.heal("broken");
        for early in [TICK, pause * MINUTE / 2, pause * MINUTE - 1] {
            assert!(s.said(&worker.pass(&s.c, at + early)).is_empty());
            assert_eq!(s.due(&a), FIRST, "tried {early} ms into a pause of {pause} minutes");
        }
        s.fail("broken", "UPDATE OF due_at ON notification", &a);
        at += pause * MINUTE;
        worker.pass(&s.c, at);
    }
    assert!(at > FIRST + HOUR && s.reveals(&a) == 0);
    s.heal("broken");
    assert_eq!(s.said(&worker.pass(&s.c, at + HOUR)), [says("v", "a is fronting")]);
    assert!(s.said(&worker.pass(&s.c, at + HOUR + TICK)).is_empty());
    assert_eq!(s.reveals(&a), 1);
}

/// The server stops between A's failure and its recovery. The next one repairs before it reveals, whether
/// that fails again or not, though A's switch is long due by its old time.
#[test]
fn a_restart_between_failure_and_recovery_reveals_nothing_early_and_nothing_twice() {
    let s = Server::new();
    let [a, b, v] = ["a", "b", "v"].map(|name| s.account(name));
    for followed in [&a, &b] {
        s.follow(&v, followed, json!({}));
    }
    s.older_build(&a);
    s.switch(&b, &[&b.member], NOW);
    s.fail("broken", "UPDATE OF due_at ON notification", &a);
    Worker::default().pass(&s.c, NOW + 10 * MINUTE);
    let mut second = Worker::default();
    assert_eq!(s.said(&second.pass(&s.c, FIRST + MINUTE)), [says("v", "b is fronting")]);
    s.heal("broken");
    let mut third = Worker::default();
    assert!(s.said(&third.pass(&s.c, FIRST + 2 * MINUTE)).is_empty(), "repaired, and not due by the owner's delay");
    assert_eq!(s.due(&a), FIRST + HOUR);
    let mut fourth = Worker::default();
    assert_eq!(s.said(&fourth.pass(&s.c, FIRST + HOUR)), [says("v", "a is fronting")]);
    assert!(s.said(&Worker::default().pass(&s.c, FIRST + HOUR + TICK)).is_empty());
    assert_eq!((s.reveals(&a), s.reveals(&b)), (1, 1));
}

/// Two accounts fail beside a third, and each comes back when its own fault is gone.
#[test]
fn two_failing_accounts_wait_and_come_back_each_by_itself() {
    let s = Server::new();
    let [a, b, d, v] = ["a", "b", "d", "v"].map(|name| s.account(name));
    for followed in [&a, &b, &d] {
        s.follow(&v, followed, json!({}));
    }
    s.older_build(&a);
    s.older_build(&d);
    s.switch(&b, &[&b.member], NOW);
    s.fail("broken_a", "UPDATE OF due_at ON notification", &a);
    s.fail("broken_d", "UPDATE OF due_at ON notification", &d);
    let mut worker = Worker::default();
    worker.pass(&s.c, FIRST - MINUTE);
    s.heal("broken_a");
    assert_eq!(s.said(&worker.pass(&s.c, FIRST)), [says("v", "b is fronting")]);
    assert_eq!((s.due(&a), s.due(&d)), (FIRST + HOUR, FIRST));
    assert_eq!(s.said(&worker.pass(&s.c, FIRST + HOUR)), [says("v", "a is fronting")]);
    s.heal("broken_d");
    assert_eq!(s.said(&worker.pass(&s.c, FIRST + 3 * HOUR)), [says("v", "d is fronting")]);
    assert_eq!([&a, &b, &d].map(|x| s.reveals(x)), [1, 1, 1]);
}

/// Later in the server's life, one friend's reveal of A fails halfway: after the view was written and before
/// the alert. Nothing of it stays; the other friend, the other account and the chat have theirs, with their
/// pushes. The next switch of the same line does not overtake it, and both are told once, in order.
#[test]
fn a_reveal_that_fails_leaves_no_trace_and_holds_its_own_line_only() {
    let s = Server::new();
    let [a, b, v, w] = ["a", "b", "v", "w"].map(|name| s.account(name));
    s.follow(&v, &a, json!({"stacking": "sequence"}));
    s.follow(&w, &a, json!({"stacking": "sequence"}));
    s.follow(&v, &b, json!({}));
    let mut worker = Worker::default();
    worker.pass(&s.c, NOW - MINUTE);
    s.switch(&a, &[&a.member], NOW);
    s.switch(&a, &[&s.member(&a.id, "next")], NOW + 30_000);
    s.switch(&b, &[&b.member], NOW + 1000);
    let club = s.space(&b, &[&w]);
    s.mention(&club, &b, &w, FIRST - MINUTE);
    let line = format!("NEW.follower_account_id = '{}' AND NEW.target_account_id = '{}'", v.id, a.id);
    s.trigger("broken", "INSERT ON follower_front_log", &line);

    let at = FIRST + 40_000;
    let mut said = s.said(&worker.pass(&s.c, at));
    said.sort();
    let others =
        [says("v", "b is fronting"), says("w", "@x"), says("w", "a is fronting"), says("w", "next is fronting")];
    assert_eq!(said, others);
    assert_eq!((s.view(&v, &a), s.reveals(&a)), (vec![], 2), "the view went back with the reveal that failed");
    assert!(s.said(&worker.pass(&s.c, at + TICK)).is_empty());
    s.heal("broken");
    assert_eq!(s.said(&worker.pass(&s.c, at + MINUTE)), [says("v", "a is fronting"), says("v", "next is fronting")]);
    assert!(s.said(&worker.pass(&s.c, at + HOUR)).is_empty());
    assert_eq!(s.reveals(&a), 4);
}

/// More rows than a pass reads fail again and again, all due before anything else. They are held back out of
/// the query, so what is behind them goes out in the next pass, now and after every pause.
#[test]
fn failing_rows_at_the_head_of_the_queue_starve_nobody() {
    let s = Server::new();
    let [a, b, v] = ["a", "b", "v"].map(|name| s.account(name));
    for followed in [&a, &b] {
        s.follow(&v, followed, json!({}));
    }
    let club = s.space(&b, &[&v]);
    let mut worker = Worker::default();
    worker.pass(&s.c, NOW - MINUTE);
    s.switch(&a, &[&a.member], NOW - 1000);
    s.switch(&b, &[&b.member], NOW);
    s.mention(&club, &b, &v, NOW);
    let many = "INSERT INTO notification(id, recipient_account_id, kind, payload, created_at, due_at)
                WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 600)";
    let row = "FROM n, notification WHERE json_extract(payload, '$.target_account_id') = ?1";
    let switches = format!(
        "{many} SELECT 'bad-s' || i, recipient_account_id, 'switch', json_set(payload, '$.front_id', 'f' || i), 1, i {row}"
    );
    assert_eq!(s.c.execute(&switches, [&a.id]).unwrap(), 600);
    let alerts = format!("{many} SELECT 'bad-m' || i, ?1, 'mention', '{{}}', 1, i FROM n");
    assert_eq!(s.c.execute(&alerts, [&v.id]).unwrap(), 600);
    s.trigger("broken", "UPDATE ON notification", "OLD.id LIKE 'bad-%'");

    let at = FIRST + TICK;
    assert!(s.said(&worker.pass(&s.c, at)).is_empty(), "the first pass is full of them");
    let all = [says("v", "a is fronting"), says("v", "b is fronting"), says("v", "@x")];
    assert_eq!(s.said(&worker.pass(&s.c, at + TICK)), all);
    // after their pause they come back: at most one pass later than it would have been
    s.mention(&club, &b, &v, at + MINUTE);
    s.mention(&club, &b, &v, at + 2 * MINUTE);
    let mut said = Vec::new();
    for tick in 0..60 {
        said.extend(s.said(&worker.pass(&s.c, at + 2 * MINUTE + tick * TICK)));
    }
    assert_eq!(said, [says("v", "@x"), says("v", "@x")]);
    s.heal("broken");
    worker.pass(&s.c, at + 3 * HOUR);
    worker.pass(&s.c, at + 3 * HOUR + TICK);
    let left = "SELECT count(*) FROM notification WHERE delivered_at IS NULL AND cancelled_at IS NULL";
    assert_eq!(s.c.query_row(left, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

/// The disk is full in the middle of a pass. What was committed before is sent; the pass ends and says so;
/// nothing is held back for it, so the next tick goes on where it stopped.
#[test]
fn a_full_disk_ends_the_pass_and_keeps_the_pushes_it_had() {
    let s = Server::new();
    let [b, d, e, v] = ["b", "d", "e", "v"].map(|name| s.account(name));
    let mut worker = Worker::default();
    worker.pass(&s.c, NOW - MINUTE);
    for (i, followed) in (0..).zip([&b, &d, &e]) {
        s.follow(&v, followed, json!({}));
        s.switch(followed, &[&followed.member], NOW + i * 1000);
    }
    let club = s.space(&b, &[&v]);
    s.mention(&club, &b, &v, NOW);
    let pages: i64 = s.c.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
    s.c.execute_batch(&format!(
        "CREATE TABLE filler(x);
         CREATE TEMP TRIGGER full BEFORE INSERT ON follower_front_log WHEN NEW.target_account_id = '{}'
         BEGIN INSERT INTO filler VALUES (zeroblob(8000000)); END;
         PRAGMA max_page_count = {};",
        d.id,
        pages + 200
    ))
    .unwrap();
    let at = FIRST + 3000;
    let pass = worker.pass(&s.c, at);
    let failed = pass.failed.as_ref().expect("the database's own failure is told").to_string();
    assert!(failed.contains("full"), "{failed}");
    assert_eq!(s.texts(&pass), [says("v", "b is fronting")]);
    assert!(s.c.is_autocommit());
    assert_eq!([&b, &d, &e].map(|x| s.reveals(x)), [1, 0, 0], "the pass ended there");
    assert!(worker.pass(&s.c, at + 1).failed.is_some());
    s.c.execute_batch("DROP TRIGGER full; PRAGMA max_page_count = 1000000;").unwrap();
    let rest = [says("v", "d is fronting"), says("v", "e is fronting"), says("v", "@x")];
    assert_eq!(s.said(&worker.pass(&s.c, at + TICK)), rest);
    assert!(s.said(&worker.pass(&s.c, at + 2 * TICK)).is_empty());
}

/// Rows nobody can read name no account. They stop neither the list of accounts to repair nor the queries
/// that leave out what is held back, and are dropped when they are due.
#[test]
fn a_row_that_cannot_be_read_stops_nobody() {
    let s = Server::new();
    let [a, b, v, w] = ["a", "b", "v", "w"].map(|name| s.account(name));
    for followed in [&a, &b] {
        s.follow(&v, followed, json!({}));
    }
    s.older_build(&a);
    s.switch(&b, &[&b.member], NOW);
    s.fail("broken", "UPDATE OF due_at ON notification", &a);
    for (n, payload) in ["not json", "{}", r#"{"target_account_id":null,"state":"pending"}"#].iter().enumerate() {
        let sql = "INSERT INTO notification(id, recipient_account_id, kind, payload, created_at, due_at)
                   VALUES (?1, ?2, 'switch', ?3, 1, 1)";
        s.c.execute(sql, params![format!("odd-{n}"), w.id, payload]).unwrap();
    }
    let mut worker = Worker::default();
    assert_eq!(s.said(&worker.pass(&s.c, FIRST)), [says("v", "b is fronting")]);
    let dropped = "SELECT count(*) FROM notification WHERE id LIKE 'odd-%' AND cancelled_at IS NOT NULL";
    assert_eq!(s.c.query_row(dropped, [], |r| r.get::<_, i64>(0)).unwrap(), 3);
    assert_eq!(s.reveals(&a), 0);
}

/// A's daily summary fails when its other rows were already folded into it: they are all back, B's summary
/// goes out, and A's comes once when it can.
#[test]
fn a_summary_that_fails_is_sent_whole_later() {
    let s = Server::new();
    let [a, b, v] = ["a", "b", "v"].map(|name| s.account(name));
    for followed in [&a, &b] {
        s.follow(&v, followed, json!({"digest_only": true, "stacking": "sequence"}));
        s.switch(followed, &[&followed.member], NOW);
        s.switch(followed, &[&s.member(&followed.id, "next")], NOW + MINUTE);
    }
    let mut worker = Worker::default();
    assert!(s.said(&worker.pass(&s.c, FIRST + 2 * MINUTE)).is_empty());
    s.fail("broken", "UPDATE OF delivered_at ON notification", &a);
    let waiting = |x: &Account| {
        let sql = "SELECT count(*) FROM notification WHERE json_extract(payload, '$.target_account_id') = ?1
                   AND delivered_at IS NULL AND cancelled_at IS NULL";
        s.c.query_row(sql, [&x.id], |r| r.get::<_, i64>(0)).unwrap()
    };
    assert_eq!((waiting(&a), waiting(&b)), (2, 2));
    let evening = FIRST + 25 * HOUR;
    assert_eq!(s.said(&worker.pass(&s.c, evening)).len(), 1);
    assert_eq!((waiting(&a), waiting(&b)), (2, 0));
    s.heal("broken");
    assert_eq!(s.said(&worker.pass(&s.c, evening + MINUTE)).len(), 1);
    assert!(s.said(&worker.pass(&s.c, evening + HOUR)).is_empty());
    assert_eq!(waiting(&a), 0);
}

/// One account's view in one space fails: the same account in another space, another account in the same one
/// and the chat go on.
#[test]
fn a_space_view_that_fails_holds_back_only_itself() {
    let s = Server::new();
    let [b, c] = ["b", "c"].map(|name| s.account(name));
    let (one, two) = (s.space(&b, &[&c]), s.space(&b, &[&c]));
    for (space, who) in [(&one, &c), (&two, &c), (&one, &b)] {
        s.share_fronts(space, who);
    }
    s.switch(&b, &[&b.member], NOW);
    s.switch(&c, &[&c.member], NOW);
    let when = format!("OLD.space_id = '{}' AND OLD.account_id = '{}'", one.0, c.id);
    s.trigger("broken", "UPDATE ON space_front_view", &when);
    s.mention(&one, &b, &c, FIRST - MINUTE);
    let mut worker = Worker::default();
    assert_eq!(s.said(&worker.pass(&s.c, FIRST)), [says("c", "@x")]);
    assert!(s.space_sees(&one, &c, "b") && s.space_sees(&two, &b, "c") && !s.space_sees(&one, &b, "c"));
    s.heal("broken");
    worker.pass(&s.c, FIRST + MINUTE - 1);
    assert!(!s.space_sees(&one, &b, "c"));
    worker.pass(&s.c, FIRST + MINUTE);
    assert!(s.space_sees(&one, &b, "c"));
}
