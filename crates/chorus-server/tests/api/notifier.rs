//! Follower notifications on the server (NOTIFICATIONS.md §2, §5): a follower learns nothing
//! before the reveal time, hidden members are never named, an undo before the reveal cancels it,
//! and bursts collapse into one notification.

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::notifier::Worker;
use chorus_server::{db, follows, ingest, notifier, project};
use rusqlite::Connection;
use serde_json::{Value, json};

mod extra_delay;
mod isolation;
mod random;

const NOW: i64 = 1_790_000_000_000;
const SETTLE: i64 = 15_000;
const DELAY: i64 = 60_000;

struct World {
    c: Connection,
    sys: String,
    friend: String,
    /// What the system's devices can do.
    caps: Vec<String>,
    n: u8,
}

impl World {
    fn new() -> World {
        let mut c = db::open_memory().unwrap();
        db::migrate(&mut c).unwrap();
        let sys = new_id(1, [1; 10]);
        let friend = new_id(1, [2; 10]);
        c.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', 'stars', 0)", [&sys])
            .unwrap();
        c.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'person', 'alex', 0)", [&friend])
            .unwrap();
        for a in [&sys, &friend] {
            chorus_server::access::scope::grant(&c, a, &format!("account:{a}")).unwrap();
        }
        World { c, sys, friend, caps: Vec::new(), n: 0 }
    }

    /// Accept an op from the system's phone at `at` (device and server clocks agree).
    fn push(&mut self, kind: &str, entity: &str, payload: Value, at: i64) -> Op {
        self.push_from("phone", kind, entity, payload, at)
    }

    fn push_from(&mut self, device: &str, kind: &str, entity: &str, payload: Value, at: i64) -> Op {
        self.push_v(device, (kind, 1), Some(entity), payload, at)
    }

    fn push_v(&mut self, device: &str, kind: (&str, u32), entity: Option<&str>, payload: Value, at: i64) -> Op {
        let o = self.op(kind, entity, payload, at);
        self.accept_from(device, o, at)
    }

    /// An op made at `at`, not sent yet.
    fn op(&mut self, (kind, v): (&str, u32), entity: Option<&str>, payload: Value, at: i64) -> Op {
        self.n += 1;
        Op {
            id: new_id(at as u64, [self.n; 10]),
            kind: kind.into(),
            v,
            scope: format!("account:{}", self.sys),
            entity_id: entity.map(str::to_string),
            hlc: Hlc::new(at as u64, u16::from(self.n), 1),
            device_at: at,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        }
    }

    fn accept(&mut self, o: Op, at: i64) -> Op {
        self.accept_from("phone", o, at)
    }

    fn accept_from(&mut self, device: &str, o: Op, at: i64) -> Op {
        let kind = o.kind.clone();
        let s = ingest::Session {
            caps: self.caps.clone(),
            account_id: self.sys.clone(),
            device_id: device.into(),
            sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
        };
        let (r, new) = ingest::accept(&self.c, &s, o, at, false).unwrap();
        assert!(r.error.is_none(), "{kind}: {:?}", r.error);
        new.unwrap().op
    }

    fn member(&mut self, name: &str, policy: Value) -> String {
        let id = new_id(NOW as u64, [self.n.wrapping_add(50); 10]);
        self.push(
            "member.create",
            &id,
            json!({"name": name, "color": "#C0694E", "notify_policy": policy}),
            NOW - 10_000,
        );
        id
    }

    fn switch(&mut self, ids: &[&str], at: i64) -> String {
        let entries: Vec<Value> =
            ids.iter().map(|id| json!({"subject_type": "member", "subject_id": id, "level": "front"})).collect();
        let sw = new_id(at as u64, [self.n.wrapping_add(80); 10]);
        self.push("front.switch", &sw, json!({"entries": entries}), at).id
    }

    fn view(&self) -> Vec<String> {
        let v = notifier::follower_view(&self.c, &self.friend, &self.sys).unwrap().unwrap();
        v["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect()
    }

    /// Set (or with `null`, clear) a member's state (D-138) from the system's phone.
    fn set_state(&mut self, member: &str, value: Value, at: i64) {
        let id = new_id(at as u64, [self.n.wrapping_add(120); 10]);
        self.push("pref.set", &id, json!({"device": "", "key": format!("member_status:{member}"), "value": value}), at);
    }

    /// `follower`'s view of the system: each entry's name and state (`null` when none).
    fn states_of(&self, follower: &str) -> Vec<(String, Value)> {
        let v = notifier::follower_view(&self.c, follower, &self.sys).unwrap().unwrap();
        v["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["name"].as_str().unwrap().to_string(), e.get("state").cloned().unwrap_or(Value::Null)))
            .collect()
    }

    fn states(&self) -> Vec<(String, Value)> {
        self.states_of(&self.friend)
    }

    fn logged(&self) -> i64 {
        self.c.query_row("SELECT count(*) FROM follower_front_log", [], |r| r.get(0)).unwrap()
    }

    fn inbox(&self) -> Vec<String> {
        let l = notifier::list(&self.c, &self.friend, 50).unwrap();
        l["items"].as_array().unwrap().iter().map(|i| i["text"].as_str().unwrap().to_string()).collect()
    }
}

fn world() -> (World, String, String, String) {
    let mut w = World::new();
    let kai = w.member("Kai", json!({"announce": "everyone"}));
    let june = w.member("June", json!({"announce": "everyone"}));
    let secret = w.member("Secret", json!({"announce": "nobody"}));
    let (follow, _) = follows::request(&w.c, &w.friend, "@stars", NOW - 5_000).unwrap();
    w.push("follow.accept", &follow, json!({}), NOW - 4_000);
    let ceiling = json!({"delay": {"min_s": DELAY / 1000, "max_s": DELAY / 1000}, "time": {"mode": "exact"}, "levels": ["front"]});
    w.push("follow.set_ceiling", &follow, json!({"ceiling": ceiling}), NOW - 3_000);
    (w, kai, june, secret)
}

#[test]
fn named_body_follows_a_private_source_through_the_existing_delayed_reveal_boundary() {
    let (mut w, kai, june, _) = world();
    let body = w.sys.clone();
    let source = new_id(NOW as u64, [200; 10]);
    let baseline = notifier::follower_view(&w.c, &w.friend, &body).unwrap();
    w.push("front.define", &source, json!({"name":"Private source name"}), NOW);
    w.push(
        "front.change",
        &source,
        json!({"action":"switch","entries":[{
            "subject_type":"member","subject_id":kai,"layer_id":"front"
        }]}),
        NOW + 1000,
    );
    assert_eq!(notifier::follower_view(&w.c, &w.friend, &body).unwrap(), baseline);
    assert!(w.inbox().is_empty());
    let caused = w.push("front.define", &body, json!({"follow_source":source}), NOW + 2000);
    let own = chorus_server::api_data::current_front(&w.c, &chorus_server::api_data::Principal::owner(&body)).unwrap();
    assert_eq!(own["front"][0]["subject_id"], kai);
    assert_eq!(own["front_system"]["resolved"][&body]["source"], source);
    let (due, source_op, payload): (i64, Option<String>, String) = w.c.query_row(
        "SELECT due_at,source_op_id,payload FROM notification WHERE kind='switch' AND cancelled_at IS NULL ORDER BY created_at DESC LIMIT 1",
        [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert!(source_op.is_none());
    for private in [&source, &caused.id, "Private source name"] {
        assert!(!payload.contains(private), "the reveal payload must not carry a raw source/cause");
    }
    notifier::process_due(&w.c, due - 1).unwrap();
    assert_eq!(notifier::follower_view(&w.c, &w.friend, &body).unwrap(), baseline);
    notifier::process_due(&w.c, due).unwrap();
    assert_eq!(w.view(), ["Kai"]);
    let shown = notifier::follower_view(&w.c, &w.friend, &body).unwrap();
    w.push("front.layer", &body, json!({"layer_id":"quiet","name":"Fronting","level":0}), due + 1000);
    w.push(
        "front.change",
        &source,
        json!({"action":"switch","entries":[{
            "subject_type":"member","subject_id":june,"layer_id":"quiet"
        }]}),
        due + 2000,
    );
    assert_eq!(notifier::follower_view(&w.c, &w.friend, &body).unwrap(), shown);
    let own = chorus_server::api_data::current_front(&w.c, &chorus_server::api_data::Principal::owner(&body)).unwrap();
    assert_eq!(own["front"][0]["layer_id"], "quiet");
    assert!(own["front"][0].get("level").is_none(), "a custom display name never aliases a legacy role");
    let later: i64 =
        w.c.query_row("SELECT max(due_at) FROM notification WHERE kind='switch' AND cancelled_at IS NULL", [], |r| {
            r.get(0)
        })
        .unwrap();
    notifier::process_due(&w.c, later).unwrap();
    assert!(w.view().is_empty(), "legacy Body grants do not grant a custom layer");
    let follower = notifier::follower_view(&w.c, &w.friend, &body).unwrap().unwrap().to_string();
    assert!(!follower.contains(&source));
    assert!(!follower.contains("Private source name"));
}

#[test]
fn an_offline_front_reference_cannot_reveal_a_member_later_created_by_another_account() {
    let (mut w, _, _, _) = world();
    let foreign = new_id(NOW as u64, [210; 10]);
    w.switch(&[&foreign], NOW); // unknown offline parent is retained, but cannot yet be revealed
    notifier::process_due(&w.c, NOW + SETTLE + DELAY).unwrap();
    assert!(w.view().is_empty());
    chorus_server::ingest::server_op(
        &w.c,
        &w.friend,
        "member.create",
        &format!("account:{}", w.friend),
        Some(&foreign),
        json!({"name":"Another account private name","sigils":["secret"]}),
        NOW + 1000,
    )
    .unwrap();
    notifier::on_late_parent(&w.c, &w.sys, &foreign, NOW + 2000).unwrap();
    notifier::process_due(&w.c, NOW + SETTLE + DELAY + 2000).unwrap();
    assert!(w.view().is_empty());
    assert!(w.inbox().is_empty());
    let own = chorus_server::api_data::current_front(&w.c, &chorus_server::api_data::Principal::owner(&w.sys)).unwrap();
    assert!(!own.to_string().contains("Another account private name"));
    let (ack, op) = ingest::op_as(
        &w.c,
        &w.sys,
        "phone",
        "front.switch",
        &format!("account:{}", w.sys),
        Some(&foreign),
        json!({"entries":[{"subject_type":"member","subject_id":foreign,"level":"front"}]}),
        NOW + 3000,
        None,
    )
    .unwrap();
    assert!(op.is_none());
    assert_eq!(ack.error.unwrap().code, "forbidden");
}

#[test]
fn a_late_own_member_parent_schedules_the_previously_unresolved_front() {
    let (mut w, _, _, _) = world();
    let member = new_id(NOW as u64, [211; 10]);
    let before = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap();
    w.switch(&[&member], NOW);
    assert_eq!(notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap(), before);
    w.push("member.create", &member, json!({"name":"Arrived late"}), NOW + 1000);
    let due: i64 =
        w.c.query_row("SELECT max(due_at) FROM notification WHERE kind='switch' AND cancelled_at IS NULL", [], |r| {
            r.get(0)
        })
        .unwrap();
    notifier::process_due(&w.c, due - 1).unwrap();
    assert_eq!(notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap(), before);
    notifier::process_due(&w.c, due).unwrap();
    assert_eq!(w.view(), ["Arrived late"]);
}

#[test]
fn two_devices_can_edit_different_account_prefs_without_clobbering() {
    let mut w = World::new();
    let sys = w.sys.clone();
    let friend = w.friend.clone();
    let (follow, _) = follows::request(&w.c, &friend, "@stars", NOW - 5_000).unwrap();
    w.push("follow.accept", &follow, json!({}), NOW - 4_000);

    let ceiling = json!({"time": {"mode": "exact"}, "delay": {"min_s": 0, "max_s": 0}});
    w.push_from("phone", "pref.set", &sys, json!({"device": "", "key": "follow_ceiling", "value": ceiling}), NOW);
    w.push_from("laptop", "pref.set", &sys, json!({"device": "", "key": "ui.density", "value": "compact"}), NOW);

    let saved: Vec<(String, String)> =
        w.c.prepare("SELECT key, value FROM pref WHERE account_id = ?1 ORDER BY key")
            .unwrap()
            .query_map([&sys], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0].0, "follow_ceiling");
    assert_eq!(serde_json::from_str::<Value>(&saved[0].1).unwrap(), ceiling);
    assert_eq!(saved[1], ("ui.density".into(), "\"compact\"".into()));
    let view = notifier::follower_view(&w.c, &friend, &sys).unwrap().unwrap();
    assert_eq!(view["time"]["mode"], "exact");

    project::rebuild(&mut w.c).unwrap();
    let rebuilt: i64 = w.c.query_row("SELECT count(*) FROM pref WHERE account_id = ?1", [&sys], |r| r.get(0)).unwrap();
    assert_eq!(rebuilt, 2);
    let view = notifier::follower_view(&w.c, &friend, &sys).unwrap().unwrap();
    assert_eq!(view["time"]["mode"], "exact");
}

/// D-069: a feed shared with followers that filters by fronting matches a post for a follower
/// only once the switch behind it has been revealed to them — never earlier than the
/// notification — while its owner sees the match at once.
#[test]
fn a_shared_fronting_feed_waits_for_the_reveal() {
    let (mut w, kai, _, secret) = world();
    w.switch(&[&kai, &secret], NOW);
    let post = |w: &mut World, n: u8, author: &str, at: i64| {
        let payload = json!({"kind": "note", "authors": [author], "text": format!("post {n}"), "entities": [],
            "tags": [], "visibility": {"mode": "followers"}});
        w.push("post.create", &new_id(at as u64, [n; 10]), payload, at);
    };
    post(&mut w, 1, &kai, NOW - 60_000); // before the switch: nobody was fronting
    post(&mut w, 2, &kai, NOW + 1_000);
    post(&mut w, 3, &secret, NOW + 2_000); // Secret is never announced to followers
    let query = "fronting:true";
    let ast: Value = serde_json::from_str(&chorus_core::api::feed_parse(query).unwrap()).unwrap();
    let feed = new_id(NOW as u64, [99; 10]);
    w.push(
        "feed.set",
        &feed,
        json!({"name": "fronting", "query": query, "query_ast": ast, "visibility": {"mode": "followers"}}),
        NOW + 3_000,
    );
    let items = |w: &World, who: &str| -> Vec<String> {
        let v = chorus_server::feeds::items(
            &w.c,
            &chorus_server::api_data::Principal::owner(who),
            &feed,
            &Default::default(),
        )
        .unwrap()
        .expect("shared with followers");
        v["items"].as_array().unwrap().iter().map(|i| i["text"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(items(&w, &w.sys), ["post 3", "post 2"], "the owner knows at once");
    let due = NOW + SETTLE + DELAY;
    notifier::process_due(&w.c, due - 1).unwrap();
    assert!(items(&w, &w.friend).is_empty(), "nothing before the reveal");
    notifier::process_due(&w.c, due).unwrap();
    assert_eq!(w.inbox(), ["Kai is fronting"]);
    assert_eq!(items(&w, &w.friend), ["post 2"], "after it, only what the notification showed");
}

#[test]
fn nothing_is_revealed_before_due_then_the_view_and_inbox_update_together() {
    let (mut w, kai, _, _) = world();
    w.switch(&[&kai], NOW);
    let due = NOW + SETTLE + DELAY;
    notifier::process_due(&w.c, due - 1).unwrap();
    assert!(w.view().is_empty(), "revealed early");
    assert!(w.inbox().is_empty());
    notifier::process_due(&w.c, due).unwrap();
    assert_eq!(w.view(), ["Kai"]);
    assert_eq!(w.inbox(), ["Kai is fronting"]);
    let v = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap();
    assert_eq!(v["since"], NOW); // exact time rule, never after delivery
}

#[test]
fn the_followed_account_reads_what_one_follower_sees_and_nobody_else_does() {
    let (mut w, kai, _, secret) = world();
    let follow: String =
        w.c.query_row("SELECT id FROM follow WHERE follower_account_id = ?1", [&w.friend], |r| r.get(0)).unwrap();
    w.switch(&[&kai, &secret], NOW);
    // before the reveal the followed account sees what the follower sees: nothing yet
    let early = notifier::view_of_follower(&w.c, &w.sys, &follow).unwrap().unwrap();
    assert_eq!(early, notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap());
    assert_eq!(early["entries"], json!([]));
    notifier::process_due(&w.c, NOW + SETTLE + DELAY).unwrap();
    let seen = notifier::view_of_follower(&w.c, &w.sys, &follow).unwrap().unwrap();
    assert_eq!(seen, notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap());
    assert_eq!(seen["entries"].as_array().unwrap().len(), 1, "a hidden member stays hidden here too");
    // the follower can't use it to read their own follow from the other side
    assert!(notifier::view_of_follower(&w.c, &w.friend, &follow).unwrap().is_none());
}

#[test]
fn follower_avatar_hash_is_only_exposed_after_reveal() {
    let (mut w, kai, _, _) = world();
    let hash = "a".repeat(64);
    w.push("member.set", &kai, json!({"avatar_blob": hash}), NOW - 1_000);
    w.switch(&[&kai], NOW);
    let before = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap();
    assert!(before["entries"].as_array().unwrap().is_empty());
    notifier::process_due(&w.c, NOW + SETTLE + DELAY).unwrap();
    let after = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap();
    assert_eq!(after["entries"][0]["avatar_blob"], hash);
}

#[test]
fn hidden_members_are_omitted_and_an_undo_cancels_whats_pending() {
    let (mut w, kai, june, secret) = world();
    w.switch(&[&kai], NOW);
    notifier::process_due(&w.c, NOW + SETTLE + DELAY).unwrap();

    // switch, then undo before the reveal: the follower never hears of it
    let t = NOW + 200_000;
    let sw = w.switch(&[&june, &secret], t);
    w.push("front.retract", &new_id(t as u64 + 1, [7; 10]), json!({"target_op_id": sw}), t + 5_000);
    notifier::process_due(&w.c, t + 10 * 60_000).unwrap();
    assert_eq!(w.view(), ["Kai"]);
    assert_eq!(w.inbox(), ["Kai is fronting"]);

    // for real this time: Secret is never named
    let t = NOW + 400_000;
    w.switch(&[&june, &secret], t);
    notifier::process_due(&w.c, t + SETTLE + DELAY).unwrap();
    assert_eq!(w.view(), ["June"]);
    assert_eq!(w.inbox()[0], "June is fronting");
    let all: String = serde_json::to_string(&notifier::list(&w.c, &w.friend, 50).unwrap()).unwrap();
    assert!(!all.contains("Secret"));
}

#[test]
fn a_burst_of_switches_collapses_into_the_latest_state() {
    let (mut w, kai, june, _) = world();
    w.switch(&[&kai], NOW);
    w.switch(&[&june], NOW + 20_000);
    w.switch(&[&kai, &june], NOW + 40_000);
    notifier::process_due(&w.c, NOW + 40_000 + SETTLE + DELAY).unwrap();
    assert_eq!(w.inbox(), ["Kai & June are fronting"]);
    assert_eq!(w.view().len(), 2);
}

#[test]
fn unfollowing_drops_pending_notifications() {
    let (mut w, kai, _, _) = world();
    w.switch(&[&kai], NOW);
    let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
    follows::end(&w.c, &w.friend, &follow, NOW + 1_000).unwrap();
    notifier::process_due(&w.c, NOW + SETTLE + DELAY).unwrap();
    assert!(w.inbox().is_empty());
    assert!(notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().is_none());
}

#[test]
fn delivery_pushes_the_inbox_text_encrypted_to_the_followers_devices() {
    use chorus_server::push;
    use p256::elliptic_curve::sec1::ToSec1Point;
    let (mut w, kai, _, _) = world();
    // the friend's phone registers its UnifiedPush endpoint and keys
    w.c.execute(
        "INSERT INTO device (id, account_id, short_id, name, platform, public_key, created_at)
         VALUES ('phone', ?1, 'aabbccdd', 'Phone', 'android', 'k', 0)",
        [&w.friend],
    )
    .unwrap();
    let ua = p256::SecretKey::from_slice(&[5; 32]).unwrap();
    let reg = push::Registration {
        endpoint: "https://ntfy.example/upABC?up=1".into(),
        p256dh: push::b64url(ua.public_key().to_sec1_point(false).as_bytes()),
        auth: push::b64url(&[8; 16]),
    };
    push::register(&w.c, "phone", &reg).unwrap();

    w.switch(&[&kai], NOW);
    let row: Value = serde_json::from_str(&pending_for(&w, &w.friend)[0].2).unwrap();
    let cause = row["cause"].as_str().unwrap();
    assert_eq!(cause.len(), 64);
    // SQLite and bundle exports follow the registry. Sync has only the op log, even
    // before access filtering. Exercise both boundaries while the row is still pending.
    assert!(chorus_server::data_locations::TABLES.iter().find(|t| t.name == "notification").unwrap().export.is_none());
    let log = serde_json::to_string(&chorus_server::oplog::applied_after(&w.c, 0, 100).unwrap()).unwrap();
    assert!(!log.contains(cause));
    let early = notifier::process_due(&w.c, NOW + SETTLE + DELAY - 1).unwrap();
    assert!(early.pushes.is_empty(), "nothing may be pushed before the reveal");
    let out = notifier::process_due(&w.c, NOW + SETTLE + DELAY).unwrap();
    assert_eq!(out.pushes.len(), 1);
    assert_eq!(out.pushes[0].endpoint, reg.endpoint);
    let plain = push::decrypt(&ua, &[8; 16], &out.pushes[0].body).expect("decrypts with the device key");
    let v: Value = serde_json::from_slice(&plain).unwrap();
    assert_eq!(v["text"], "Kai is fronting");
    assert_eq!(v["title"], "stars");
    for surface in [
        v.to_string(),
        notifier::list(&w.c, &w.friend, 10).unwrap().to_string(),
        notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap().to_string(),
        String::from_utf8(chorus_server::exports::ops_jsonl(&w.c, &w.friend).unwrap()).unwrap(),
        String::from_utf8(chorus_server::exports::ops_jsonl(&w.c, &w.sys).unwrap()).unwrap(),
    ] {
        assert!(!surface.contains(cause));
    }
    // a gone endpoint is forgotten
    push::record(&w.c, "phone", &push::Sent::Gone).unwrap();
    let left: Option<String> =
        w.c.query_row("SELECT push_endpoint FROM device WHERE id = 'phone'", [], |r| r.get(0)).unwrap();
    assert!(left.is_none());
}

#[test]
fn a_digest_follower_gets_one_summary_for_the_day() {
    let (mut w, kai, june, _) = world();
    let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
    let ceiling = json!({"delay": {"min_s": 60, "max_s": 60}, "time": {"mode": "part_of_day"},
                         "levels": ["front"], "digest_only": true});
    w.push("follow.set_ceiling", &follow, json!({"ceiling": ceiling}), NOW - 2_000);
    let day = NOW - NOW.rem_euclid(86_400_000) + 86_400_000; // next UTC midnight (tz offset 0)
    let h = 3_600_000;
    w.switch(&[&kai], day + 9 * h);
    notifier::process_due(&w.c, day + 9 * h + SETTLE + DELAY).unwrap(); // revealed, held for the digest
    w.switch(&[&june], day + 19 * h);
    notifier::process_due(&w.c, day + 19 * h + SETTLE + DELAY).unwrap();
    assert!(w.inbox().is_empty(), "nothing before the digest");
    assert_eq!(w.view(), ["June"], "the view is still revealed on schedule");
    // the digest goes out at 20:00 plus a stable 0–20 min spread
    let out = notifier::process_due(&w.c, day + 20 * h + 20 * 60_000).unwrap();
    assert_eq!(w.inbox(), ["Kai (morning) · June (evening)"]);
    assert_eq!(out.handled, 2, "both items were due in the same pass");
}

#[test]
fn bucket_ceiling_inherits_and_folds_while_member_policy_restricts_reveal() {
    let mut w = World::new();
    let sys = w.sys.clone();
    let friend = w.friend.clone();
    let close = new_id(2, [31; 10]);
    let inherited = new_id(2, [32; 10]);
    let restricted = w.member("Restricted", json!({"announce": {"buckets": [close]}}));
    let open = w.member("Open", json!({"announce": "everyone"}));
    w.push(
        "account.set",
        &sys,
        json!({"settings": {"follow_ceiling": {
            "delay": {"min_s": 120, "max_s": 120}, "time": {"mode": "part_of_day"}
        }}}),
        NOW - 9_000,
    );
    w.push(
        "bucket.set",
        &close,
        json!({"name": "Close", "ceiling": {
            "delay": {"min_s": 0, "max_s": 0}, "time": {"mode": "exact"}
        }}),
        NOW - 8_000,
    );
    w.push("bucket.set", &inherited, json!({"name": "Inherited", "ceiling": {}}), NOW - 7_000);
    let (follow, _) = follows::request(&w.c, &w.friend, "@stars", NOW - 5_000).unwrap();
    w.push("follow.accept", &follow, json!({}), NOW - 4_000);

    // A restricted member is hidden until this follower is assigned to its bucket.
    w.switch(&[&restricted], NOW);
    notifier::process_due(&w.c, NOW + SETTLE + 120_000).unwrap();
    assert!(w.view().is_empty());
    assert!(w.inbox().is_empty());

    w.push("bucket.assign", &close, json!({"follower_account_id": friend}), NOW + 200_000);
    w.push("bucket.assign", &inherited, json!({"follower_account_id": friend}), NOW + 201_000);
    let t = NOW + 220_000;
    w.switch(&[&open, &restricted], t);
    notifier::process_due(&w.c, t + SETTLE).unwrap();
    assert_eq!(w.view(), ["Restricted", "Open"]);
    let v = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap();
    assert_eq!(v["since"], t);
    assert_eq!(v["time"]["mode"], "exact");

    // The remaining empty bucket inherits the account's 120-second, fuzzy default.
    w.push("bucket.unassign", &close, json!({"follower_account_id": friend}), t + 20_000);
    let later = t + 40_000;
    w.switch(&[&open], later);
    notifier::process_due(&w.c, later + SETTLE + 119_999).unwrap();
    assert_eq!(w.view(), ["Restricted", "Open"]);
    notifier::process_due(&w.c, later + SETTLE + 120_000).unwrap();
    assert_eq!(w.view(), ["Open"]);
    let v = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap();
    assert_eq!(v["time"]["mode"], "part_of_day");
}

/// Reveals still waiting, as (id, due_at).
fn pending_reveals(w: &World) -> Vec<(String, i64)> {
    let mut st = w
        .c
        .prepare("SELECT id, due_at FROM notification WHERE kind = 'switch' AND delivered_at IS NULL AND cancelled_at IS NULL ORDER BY id")
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap()
}

/// D-115: a policy made stricter after a switch applies to its reveal still pending, from the
/// same switch time; a rename or a new icon changes nothing.
#[test]
fn a_stricter_bucket_holds_back_a_reveal_already_pending() {
    let mut w = World::new();
    let friend = w.friend.clone();
    let close = new_id(2, [33; 10]);
    let kai = w.member("Kai", json!({"announce": "everyone"}));
    w.push(
        "bucket.set",
        &close,
        json!({"name": "Close", "ceiling": {"delay": {"min_s": 0, "max_s": 0}, "time": {"mode": "exact"}}}),
        NOW - 8_000,
    );
    let (follow, _) = follows::request(&w.c, &w.friend, "@stars", NOW - 5_000).unwrap();
    w.push("follow.accept", &follow, json!({}), NOW - 4_000);
    w.push("bucket.assign", &close, json!({"follower_account_id": friend}), NOW - 3_000);

    w.switch(&[&kai], NOW);
    let planned = pending_reveals(&w);
    assert_eq!(planned.len(), 1);
    assert_eq!(planned[0].1, NOW + SETTLE);
    // renaming the bucket or giving it an icon leaves the plan alone
    w.push("bucket.set", &close, json!({"name": "Closest", "icon": "friends"}), NOW + 5_000);
    assert_eq!(pending_reveals(&w), planned);

    // ten minutes now, decided before the reveal: it waits ten minutes from the switch
    w.push(
        "bucket.set",
        &close,
        json!({"ceiling": {"delay": {"min_s": 600, "max_s": 600}, "time": {"mode": "exact"}}}),
        NOW + 6_000,
    );
    let replanned = pending_reveals(&w);
    assert_eq!(replanned.len(), 1);
    assert_eq!(replanned[0].1, NOW + SETTLE + 600_000);
    notifier::process_due(&w.c, NOW + SETTLE).unwrap();
    assert!(w.view().is_empty());
    assert!(w.inbox().is_empty());
    notifier::process_due(&w.c, NOW + SETTLE + 600_000).unwrap();
    assert_eq!(w.view(), ["Kai"]);
    let v = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap();
    assert_eq!(v["since"], NOW);
}

#[test]
fn leaving_a_bucket_before_the_reveal_keeps_its_member_hidden() {
    let mut w = World::new();
    let friend = w.friend.clone();
    let close = new_id(2, [34; 10]);
    let restricted = w.member("Restricted", json!({"announce": {"buckets": [close]}}));
    w.push("bucket.set", &close, json!({"name": "Close", "ceiling": {}}), NOW - 8_000);
    let (follow, _) = follows::request(&w.c, &w.friend, "@stars", NOW - 5_000).unwrap();
    w.push("follow.accept", &follow, json!({}), NOW - 4_000);
    w.push(
        "follow.set_ceiling",
        &follow,
        json!({"ceiling": {"delay": {"min_s": 60, "max_s": 60}, "time": {"mode": "exact"}}}),
        NOW - 3_500,
    );
    w.push("bucket.assign", &close, json!({"follower_account_id": friend}), NOW - 3_000);

    w.switch(&[&restricted], NOW);
    assert_eq!(pending_reveals(&w).len(), 1);
    w.push("bucket.unassign", &close, json!({"follower_account_id": friend}), NOW + 10_000);
    notifier::process_due(&w.c, NOW + SETTLE + 60_000).unwrap();
    assert!(w.view().is_empty());
    assert!(w.inbox().is_empty());
    assert_eq!(w.logged(), 0, "nor that anything waited");

    // a stricter follow override, and a member no longer announced, also re-plan what's pending
    w.push("bucket.assign", &close, json!({"follower_account_id": friend}), NOW + 100_000);
    w.switch(&[], NOW + 110_000);
    w.switch(&[&restricted], NOW + 200_000);
    assert_eq!(pending_reveals(&w)[0].1, NOW + 200_000 + SETTLE + 60_000);
    w.push(
        "follow.set_ceiling",
        &follow,
        json!({"ceiling": {"delay": {"min_s": 300, "max_s": 300}, "time": {"mode": "exact"}}}),
        NOW + 201_000,
    );
    assert_eq!(pending_reveals(&w)[0].1, NOW + 200_000 + SETTLE + 300_000);
    w.push("member.set", &restricted, json!({"notify_policy": {"announce": "nobody"}}), NOW + 202_000);
    notifier::process_due(&w.c, NOW + 200_000 + SETTLE + 300_000).unwrap();
    assert!(w.view().is_empty());
}

#[test]
fn a_followers_quiet_hours_are_in_their_own_time_zone() {
    let (mut w, kai, _, _) = world();
    let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
    // NOW is 14:13 UTC; the follower is at UTC+9, where it's 23:13 and "23:00–08:00" applies
    let prefs = json!({"quiet_hours": {"from": "23:00", "to": "08:00"}, "tz_offset_min": 540});
    follows::set_prefs(&w.c, &w.friend, &follow, prefs, NOW - 1_000).unwrap();
    w.switch(&[&kai], NOW);
    let due = NOW + SETTLE + DELAY;
    notifier::process_due(&w.c, due).unwrap();
    assert_eq!(w.view(), ["Kai"], "quiet hours hold the ping, not the reveal");
    assert!(w.inbox().is_empty());
    let morning = NOW - NOW.rem_euclid(86_400_000) + 23 * 3_600_000; // 08:00 at UTC+9
    notifier::process_due(&w.c, morning - 1).unwrap();
    assert!(w.inbox().is_empty());
    notifier::process_due(&w.c, morning).unwrap();
    assert_eq!(w.inbox(), ["Kai is fronting"]);
}

/// NOTIFICATIONS.md §5 over random switch sequences: recording a switch never changes what the
/// follower can see; anything they see changes only in a pass that handled something due; what
/// the view shows is a real past state at least settle + minimum delay old, in order; and a hidden
/// member is never named anywhere. Half the worlds have held review on and replace the hidden member
/// again and again, by remaps with a plan (D-548): neither the remap, nor a decision about it, nor what
/// the server makes of its plan changes a surface at that moment, and a switch the plan moves to Trash
/// is never shown to a follower who had not been shown it.
#[test]
fn follower_surfaces_only_change_at_reveal_times() {
    let tick = 30_000;
    let mut total_reveals = 0;
    // what became of the moves to Trash: of a switch the follower was shown, and of one still to come
    let (mut taken_back, mut never_shown) = (0, 0);
    for seed in 1..=24u64 {
        let _g = chorus_server::held::enable_ident3_for_test();
        let (mut w, kai, june, secret) = world();
        let mut remaps = (seed > 12).then(|| Remaps::new(&mut w, &secret));
        let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
        let max_s = [60, 300, 900][(seed % 3) as usize];
        let stacking = if seed % 4 == 0 { "sequence" } else { "collapse" };
        let ceiling = json!({"delay": {"min_s": 60, "max_s": max_s}, "time": {"mode": "exact"},
                             "levels": ["front"], "stacking": stacking,
                             "share_history": true, "share_stats": true});
        w.push("follow.set_ceiling", &follow, json!({"ceiling": ceiling}), NOW - 2_000);

        let mut rng = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let surfaces = |w: &World, t: i64| {
            let v = notifier::follower_view_at(&w.c, &w.friend, &w.sys, t).unwrap();
            let l = notifier::list(&w.c, &w.friend, 200).unwrap();
            serde_json::to_string(&(v, l)).unwrap()
        };
        let named = |w: &World| -> Vec<String> {
            let mut v = w.view();
            v.sort();
            v
        };
        let mut past = Past {
            states: vec![(NOW - 60_000, Vec::new(), String::new())],
            trashed: Default::default(),
            undone_at: Vec::new(),
        };
        // what the follower was shown when a switch went to Trash, until that changes
        let mut still: Option<Vec<String>> = None;
        let mut matched = 0;
        let mut reveals = 0;
        let mut t = NOW;
        // D-138: Kai's states as they were set (note → when), each note unique
        let mut set_at: std::collections::BTreeMap<String, i64> = Default::default();
        for _ in 0..240 {
            t += tick;
            if next() % 8 == 0 {
                let at = t - (next() % tick as u64) as i64;
                let hidden = remaps.as_ref().map_or(&secret, |r| &r.hidden);
                let who = [(kai.as_str(), Some("Kai")), (june.as_str(), Some("June")), (hidden.as_str(), None)];
                let chosen: Vec<_> = who.iter().filter(|_| next() % 2 == 0).collect();
                let ids: Vec<&str> = chosen.iter().map(|(id, _)| *id).collect();
                let mut names: Vec<String> = chosen.iter().filter_map(|(_, n)| n.map(str::to_string)).collect();
                names.sort();
                let before = surfaces(&w, t);
                let op = w.switch(&ids, at);
                assert_eq!(surfaces(&w, t), before, "seed {seed}: recording a switch changed a follower surface");
                past.states.push((at, names, op));
            }
            if let Some(r) = &mut remaps {
                let recent = past.states[1..].iter().rev().map(|h| h.2.clone());
                let recent: Vec<String> = recent.filter(|op| !past.trashed.contains(op)).take(5).collect();
                let before = surfaces(&w, t);
                let gone = r.step(&mut w, &recent, &mut next, t);
                assert_eq!(surfaces(&w, t), before, "seed {seed}: a remap changed a follower surface at {t}");
                if !gone.is_empty() {
                    let was_shown = past.states[..=matched].iter().filter(|s| gone.contains(&s.2)).count();
                    (taken_back, never_shown) = (taken_back + was_shown, never_shown + gone.len() - was_shown);
                    past.trashed.extend(gone);
                    // who was there before the first of them is in front again, once that is revealed
                    matched = past.last(matched);
                    still = Some(named(&w));
                    past.undone_at.push(past.last(past.states.len() - 1));
                }
            }
            if next() % 6 == 0 {
                // at the tick, after any switch in it: server receipt times only move forward
                let at = t;
                let note = format!("n{at}");
                let value = json!({"tags": ["tired"], "note": note, "at": at, "clear_on_leave": next() % 2 == 0,
                                   "audience": {"mode": "followers"}});
                let before = surfaces(&w, t);
                w.set_state(&kai, value, at);
                assert_eq!(surfaces(&w, t), before, "seed {seed}: setting a state changed a follower surface");
                set_at.insert(note, at);
            }
            let before = surfaces(&w, t);
            let p = notifier::process_due(&w.c, t).unwrap();
            let after = surfaces(&w, t);
            assert!(!after.contains("Secret"), "seed {seed}: a hidden member was named");
            if after != before {
                reveals += 1;
                assert!(p.handled > 0, "seed {seed}: a surface changed with nothing due at {t}");
            }
            let shown = named(&w);
            let old_enough = t - SETTLE - 60_000;
            for (name, state) in w.states() {
                if state.is_null() {
                    continue;
                }
                assert_eq!(name, "Kai", "seed {seed}: a state on {name}");
                let keys: Vec<&String> = state.as_object().unwrap().keys().collect();
                assert!(keys.iter().all(|k| *k == "tags" || *k == "note"), "seed {seed}: state carries {keys:?}");
                let note = state["note"].as_str().unwrap();
                assert!(set_at[note] <= old_enough, "seed {seed}: at {t} a state set at {} shows early", set_at[note]);
            }
            if still.as_ref() == Some(&shown) {
                continue;
            }
            still = None;
            let at =
                (matched..past.states.len()).find(|&i| past.states[i].0 <= old_enough && past.is_shown_as(i, &shown));
            let Some(i) = at else {
                panic!(
                    "seed {seed}: at {t} the view shows {shown:?}, not a past state old enough, in order: {:?}",
                    past.states
                );
            };
            matched = i;
        }
        assert!(past.states.len() >= 12, "seed {seed}: only {} switches", past.states.len());
        total_reveals += reveals;
        // left alone, the follower ends with what is in front
        notifier::process_due(&w.c, t + 86_400_000).unwrap();
        let (last, shown) = (past.last(past.states.len() - 1), named(&w));
        assert!(past.is_shown_as(last, &shown), "seed {seed}: in the end {shown:?}, not {:?}", past.states[last]);
        assert!(!surfaces(&w, t).contains("Secret"), "seed {seed}: a hidden member was named in the end");
    }
    println!("{total_reveals} reveals; moved to Trash: {taken_back} shown, {never_shown} not");
    // Delays are drawn on the server, so count reveals across all seeds, not per seed. Twelve runs gave 313
    // to 343 reveals, 84 to 100 shown, 231 to 247 not.
    assert!(total_reveals >= 80, "too few reveals overall: {total_reveals}");
    assert!(taken_back >= 10 && never_shown >= 10, "moved to Trash: {taken_back} shown, {never_shown} not");
}

/// What really happened in one world of [`follower_surfaces_only_change_at_reveal_times`].
struct Past {
    /// (time, the names a follower may know about, sorted, the switch)
    states: Vec<(i64, Vec<String>, String)>,
    /// The switches moved to Trash.
    trashed: std::collections::BTreeSet<String>,
    /// What was in front after each move to Trash.
    undone_at: Vec<usize>,
}

impl Past {
    fn stands(&self, i: usize) -> bool {
        !self.trashed.contains(&self.states[i].2)
    }

    /// The newest state up to `i` that still counts.
    fn last(&self, i: usize) -> usize {
        (0..=i).rev().find(|&i| self.stands(i)).unwrap()
    }

    /// Whether `shown` is what a follower may be shown of state `i`: everybody in it. Only somebody a move to
    /// Trash found in front may be missing: it brings back who the follower knew and nobody else (D-531), so
    /// one they were never shown stays unsaid for as long as they are in front.
    fn is_shown_as(&self, i: usize, shown: &[String]) -> bool {
        let since_undo = |n: &String, undone: usize| {
            (i.min(undone)..=i.max(undone)).filter(|&i| self.stands(i)).all(|i| self.states[i].1.contains(n))
        };
        let names = &self.states[i].1;
        self.stands(i)
            && shown.iter().all(|n| names.contains(n))
            && names.iter().all(|n| shown.contains(n) || self.undone_at.iter().any(|&u| since_undo(n, u)))
    }
}

/// The remaps of one world of [`follower_surfaces_only_change_at_reveal_times`]: the hidden member is
/// replaced by another hidden one, with a plan, from a device that knows none of the switches.
struct Remaps {
    hidden: String,
    group: String,
    /// The remap that waits: its op, and who it would put in the hidden member's place.
    held: Option<(String, String)>,
    n: usize,
}

impl Remaps {
    fn new(w: &mut World, hidden: &str) -> Remaps {
        let group = new_id(3, [1; 10]);
        let on = json!({"device": "", "key": chorus_core::identity::held::HOLDS_ON, "value": true});
        use chorus_core::sync::{CAP_IDENT2, CAP_IDENT3, CAP_IDENT4};
        w.caps = [CAP_IDENT2, CAP_IDENT3, CAP_IDENT4].map(String::from).to_vec();
        w.push_v("phone", ("pref.set", 1), None, on, NOW - 2_000);
        w.push("group.create", &group, json!({"name": "Littles"}), NOW - 2_000);
        w.push("member.set", hidden, json!({"handles": ["wren"]}), NOW - 2_000);
        Remaps { hidden: hidden.into(), group, held: None, n: 0 }
    }

    /// Now and then write a remap, or decide about the one that waits. Returns the switches moved to Trash.
    fn step(&mut self, w: &mut World, recent: &[String], next: &mut impl FnMut() -> u64, t: i64) -> Vec<String> {
        let marker = |op: &str, part: &str| {
            uuid::Uuid::new_v5(&uuid::Uuid::parse_str(op).unwrap(), format!("{part}:marker").as_bytes()).to_string()
        };
        let stored = |w: &World, id: &str| chorus_server::oplog::by_id(&w.c, id).unwrap().is_some();
        let (op, heir) = match self.held.take() {
            None if next().is_multiple_of(8) && !recent.is_empty() => {
                self.n += 1;
                let heir = w.member(&format!("Secret {}", self.n), json!({"announce": "nobody"}));
                let trash: Vec<&String> = recent.iter().filter(|_| next().is_multiple_of(3)).collect();
                let edits = json!([
                    {"kind": "member.archive", "entity_id": self.hidden, "payload": {}},
                    {"kind": "handle.move", "payload": {"handle": "wren", "from": self.hidden, "to": heir}},
                    {"kind": "group.add_member", "entity_id": self.group, "payload": {"member_id": heir}},
                ]);
                let payload = json!({
                    "effective_at": t, "scope": "partial", "plan": {"edits": edits, "trash": trash},
                    "entries": [{"id": "e1", "from": [self.hidden], "to": [heir], "mode": "recreated", "past": "heirs"}],
                });
                let id = new_id(4, [self.n as u8; 10]);
                (w.push_v("laptop", ("remap.create", 2), Some(&id), payload, t).id, heir)
            }
            Some((op, heir)) if next().is_multiple_of(5) => {
                let whole = chorus_core::identity::held::item_id(&op, &chorus_core::identity::held::Part::Whole);
                let decision = match next() % 6 {
                    0 | 1 => json!({"review_id": whole, "resolution": "hold"}),
                    2 => json!({"review_id": whole, "resolution": "discard", "companion_action": "release"}),
                    _ => json!({"review_id": whole, "resolution": "apply"}),
                };
                w.push_v("phone", ("front.review_resolve", 2), None, decision, t);
                (op, heir)
            }
            waits => {
                self.held = waits;
                return Vec::new();
            }
        };
        if stored(w, &marker(&op, "trash")) {
            let mut made = w.c.prepare("SELECT payload ->> '$.target_op_id' FROM op WHERE device_id = 'server' AND kind = 'front.retract' AND payload ->> '$.target_op_id' IS NOT NULL").unwrap();
            let all: Vec<String> = made.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
            self.hidden = heir;
            return all.into_iter().filter(|op| recent.contains(op)).collect();
        }
        if stored(w, &marker(&op, "edits")) {
            // discarded, its edits made all the same: the next one starts from somebody new
            self.hidden = heir;
        } else {
            self.held = Some((op, heir));
        }
        Vec::new()
    }
}

#[test]
fn shared_history_and_stats_only_contain_revealed_whole_days() {
    let (mut w, kai, june, _) = world();
    let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
    let view = |w: &World, at: i64| notifier::follower_view_at(&w.c, &w.friend, &w.sys, at).unwrap().unwrap();
    let h = 3_600_000;
    let today = NOW - NOW.rem_euclid(86_400_000); // NOW is 14:13 UTC
    let tomorrow = today + 24 * h;

    w.switch(&[&kai], NOW);
    notifier::process_due(&w.c, NOW + SETTLE + DELAY).unwrap();
    assert!(view(&w, NOW + h).get("history").is_none(), "not shared by default");
    assert!(view(&w, NOW + h).get("stats").is_none());

    let ceiling = json!({"delay": {"min_s": 60, "max_s": 60}, "time": {"mode": "exact"}, "levels": ["front"],
                         "share_history": true, "share_stats": true});
    w.push("follow.set_ceiling", &follow, json!({"ceiling": ceiling}), NOW + 60 * 60_000);
    let t = NOW + 2 * h;
    w.switch(&[&june], t);
    let names = |v: &Value| -> Vec<String> {
        v["history"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["entries"][0]["name"].as_str().unwrap_or("").to_string())
            .collect()
    };
    let before = view(&w, t + SETTLE + DELAY - 1);
    assert_eq!(names(&before), ["Kai"], "June isn't revealed yet");
    assert_eq!(before["stats"]["members"], json!([]), "nothing counts until a whole day has passed");

    notifier::process_due(&w.c, t + SETTLE + DELAY).unwrap();
    assert_eq!(names(&view(&w, t + SETTLE + DELAY)), ["June", "Kai"]);
    assert_eq!(view(&w, t + SETTLE + DELAY)["history"][1]["time"]["at"], NOW, "exact rule: the real start");

    // the next day: Kai 14:13–16:13 (2 h), June 16:13–midnight (7 h 47 min) → 20 % and 80 %
    let pending = tomorrow + 30 * 60_000;
    w.switch(&[&kai], pending); // recorded, not yet revealed
    let s = view(&w, tomorrow + h)["stats"].clone();
    assert_eq!(s["members"], json!([{"name": "June", "share_pct": 80}, {"name": "Kai", "share_pct": 20}]));
    assert_eq!(s["days"], 30);
}

/// D-084: an additional front and a custom layer each need an explicit grant, then follow the
/// same delayed reveal; revoking the grant withdraws the front at once.
#[test]
fn additional_fronts_and_custom_layers_reveal_only_with_explicit_grants() {
    let (mut w, kai, june, _) = world();
    let ash = w.member("Ash", json!({"announce": "everyone"}));
    let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
    let head = new_id(NOW as u64, [220; 10]);
    let sys = w.sys.clone();
    let entry = |m: &str, layer: &str| json!({"subject_type": "member", "subject_id": m, "layer_id": layer, "is_primary": false});
    w.push("front.layer", &sys, json!({"layer_id": "quiet", "name": "Quiet", "level": 5}), NOW);
    w.push("front.define", &head, json!({"name": "Headspace", "notification_layers": ["front", "quiet"]}), NOW + 100);
    w.push("front.change", &head, json!({"action": "switch", "entries": [entry(&kai, "front")]}), NOW + 1000);
    notifier::process_due(&w.c, NOW + 1000 + SETTLE + DELAY + 120_000).unwrap();
    let v = notifier::follower_view(&w.c, &w.friend, &sys).unwrap().unwrap();
    assert!(v.get("fronts").is_none(), "Body only until a front is granted");
    assert!(w.inbox().is_empty(), "Headspace's notification layers alone grant nothing");

    let base = json!({"delay": {"min_s": DELAY / 1000, "max_s": DELAY / 1000}, "time": {"mode": "exact"}, "levels": ["front"]});
    let mut granted = base.clone();
    granted["fronts"] = json!([head]);
    let t = NOW + 600_000;
    w.push("follow.set_ceiling", &follow, json!({"ceiling": granted}), t);
    w.push("front.change", &head, json!({"action": "add", "entry": entry(&june, "front")}), t + 1000);
    w.push("front.change", &head, json!({"action": "add", "entry": entry(&ash, "quiet")}), t + 1500);
    let due: i64 = w.c.query_row(
        "SELECT max(due_at) FROM notification WHERE kind='switch' AND cancelled_at IS NULL AND delivered_at IS NULL", [], |r| r.get(0)).unwrap();
    notifier::process_due(&w.c, due - 1).unwrap();
    let v = notifier::follower_view(&w.c, &w.friend, &sys).unwrap().unwrap();
    assert_eq!(v["fronts"], json!([]), "nothing about the granted front before its reveal");
    notifier::process_due(&w.c, due).unwrap();
    let v = notifier::follower_view(&w.c, &w.friend, &sys).unwrap().unwrap();
    assert_eq!(v["fronts"][0]["name"], "Headspace");
    let mut names: Vec<&str> =
        v["fronts"][0]["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["June", "Kai"], "Ash's custom layer is not granted");
    assert!(w.inbox()[0].starts_with("Headspace: "), "{:?}", w.inbox());
    assert!(v["entries"].as_array().unwrap().is_empty(), "Body is unchanged");

    let mut layered = granted.clone();
    layered["layers"] = json!(["quiet"]);
    w.push("follow.set_ceiling", &follow, json!({"ceiling": layered}), due + 1000);
    w.push(
        "front.change",
        &head,
        json!({"action": "remove", "subject_type": "member", "subject_id": june}),
        due + 2000,
    );
    let due: i64 = w.c.query_row(
        "SELECT max(due_at) FROM notification WHERE kind='switch' AND cancelled_at IS NULL AND delivered_at IS NULL", [], |r| r.get(0)).unwrap();
    notifier::process_due(&w.c, due).unwrap();
    let v = notifier::follower_view(&w.c, &w.friend, &sys).unwrap().unwrap();
    let mut seen: Vec<(String, String)> = v["fronts"][0]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["name"].as_str().unwrap().into(), e["level"].as_str().unwrap().into()))
        .collect();
    seen.sort();
    assert_eq!(seen, [("Ash".to_string(), "quiet".to_string()), ("Kai".to_string(), "front".to_string())]);

    // revoking the grant hides the front immediately and stops further reveals
    w.push("follow.set_ceiling", &follow, json!({"ceiling": base}), due + 1000);
    assert!(notifier::follower_view(&w.c, &w.friend, &sys).unwrap().unwrap().get("fronts").is_none());
    w.push("front.change", &head, json!({"action": "add", "entry": entry(&june, "front")}), due + 2000);
    notifier::process_due(&w.c, due + 10 * DELAY).unwrap();
    let rows: i64 =
        w.c.query_row("SELECT count(*) FROM follower_front_view WHERE front_id <> ''", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0, "a revoked front's revealed view is withdrawn");
}

/// Q26/D-150: asking again within 30 minutes after the followed account declined or removed
/// you looks like any new request but writes nothing, so nobody hears of it; after that it goes
/// through. Your own unfollow starts no wait.
#[test]
fn asking_again_soon_after_a_no_goes_nowhere() {
    let mut w = World::new();
    let friend = w.friend.clone();
    let ops = |w: &World| -> i64 {
        w.c.query_row("SELECT count(*) FROM op WHERE kind = 'follow.request'", [], |r| r.get(0)).unwrap()
    };
    let follows_of = |w: &World| -> i64 {
        w.c.query_row("SELECT count(*) FROM follow WHERE follower_account_id = ?1", [&friend], |r| r.get(0)).unwrap()
    };
    let minute = 60_000;

    // asked, then declined by the Stars' phone (an empty follow.end, as the clients write it)
    let asked = follows::ask(&w.c, &friend, "@stars", NOW).unwrap();
    assert!(asked.new && asked.op.is_some());
    w.push("follow.end", &asked.id, json!({}), NOW + minute);
    assert_eq!((ops(&w), follows_of(&w)), (1, 1));

    // asking again 10 minutes later: a fresh id, answered as new, and nothing written
    let again = follows::ask(&w.c, &friend, "@stars", NOW + 11 * minute).unwrap();
    assert!(again.new, "answered like a new request");
    assert!(again.op.is_none());
    assert_ne!(again.id, asked.id);
    assert_eq!((ops(&w), follows_of(&w)), (1, 1), "no op, no follow");
    // and again: still nothing, each time with its own id
    let third = follows::ask(&w.c, &friend, "@stars", NOW + 30 * minute).unwrap();
    assert!(third.op.is_none() && third.id != again.id);

    // 30 minutes after the no, it goes through
    let later = follows::ask(&w.c, &friend, "@stars", NOW + 31 * minute + 1).unwrap();
    assert!(later.new && later.op.is_some());
    assert_eq!((ops(&w), follows_of(&w)), (2, 2));

    // accepted, then removed by the Stars through the API: the same wait
    w.push("follow.accept", &later.id, json!({}), NOW + 32 * minute);
    follows::end(&w.c, &w.sys, &later.id, NOW + 33 * minute).unwrap();
    assert!(follows::ask(&w.c, &friend, "@stars", NOW + 40 * minute).unwrap().op.is_none());

    // Alex's own unfollow starts none
    let after = NOW + 70 * minute;
    let mine = follows::ask(&w.c, &friend, "@stars", after).unwrap();
    assert!(mine.op.is_some());
    follows::end(&w.c, &friend, &mine.id, after + minute).unwrap();
    assert!(follows::ask(&w.c, &friend, "@stars", after + 2 * minute).unwrap().op.is_some());
}

/// D-138: a state's value as the clients write it.
fn state_value(note: &str, at: i64, clear_on_leave: bool, audience: Value) -> Value {
    json!({"tags": ["tired"], "note": note, "at": at, "clear_on_leave": clear_on_leave, "audience": audience,
           "text": format!("Tired · {note}")})
}

fn kai_with(state: Value) -> Vec<(String, Value)> {
    vec![("Kai".to_string(), state)]
}

/// D-138: a state reaches a friend only at a reveal, silently, with tags and note only; the time
/// shown, the inbox and the history don't move.
#[test]
fn a_member_state_shows_to_a_friend_only_at_a_silent_reveal() {
    let (mut w, kai, _, _) = world();
    let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
    let ceiling = json!({"delay": {"min_s": 60, "max_s": 60}, "time": {"mode": "exact"}, "levels": ["front"],
                         "share_history": true, "share_stats": true});
    w.push("follow.set_ceiling", &follow, json!({"ceiling": ceiling}), NOW - 2_000);
    w.switch(&[&kai], NOW);
    notifier::process_due(&w.c, NOW + SETTLE + DELAY).unwrap();
    assert_eq!(w.states(), kai_with(Value::Null));
    let logged = w.logged();

    let t = NOW + 600_000;
    w.set_state(&kai, state_value("Typing only", t, false, json!({"mode": "followers"})), t);
    assert_eq!(w.states(), kai_with(Value::Null), "a state showed when it was set");
    notifier::process_due(&w.c, t + SETTLE + DELAY - 1).unwrap();
    assert_eq!(w.states(), kai_with(Value::Null), "a state showed before its reveal");
    notifier::process_due(&w.c, t + SETTLE + DELAY).unwrap();
    assert_eq!(w.states(), kai_with(json!({"tags": ["tired"], "note": "Typing only"})));

    let v = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap();
    assert_eq!(v["since"], NOW, "a state moved the time shown");
    assert_eq!(w.inbox(), ["Kai is fronting"], "a state pinged");
    assert_eq!(w.logged(), logged, "a state split the history");
    let everything = format!("{v} {}", notifier::list(&w.c, &w.friend, 50).unwrap());
    assert!(!everything.contains(&t.to_string()), "the state's time reached the follower: {everything}");
    assert!(!v["history"].to_string().contains("Typing"), "a state in the history");

    // cleared: gone at the next reveal, not before
    let c = t + 900_000;
    w.set_state(&kai, Value::Null, c);
    notifier::process_due(&w.c, c + SETTLE + DELAY - 1).unwrap();
    assert!(!w.states()[0].1.is_null(), "a clear showed before its reveal");
    notifier::process_due(&w.c, c + SETTLE + DELAY).unwrap();
    assert_eq!(w.states(), kai_with(Value::Null));
}

/// D-138: a state set as someone switches in never shows before its own delay, and their arrival
/// still pings once.
#[test]
fn a_state_set_with_a_switch_waits_its_own_delay_and_keeps_the_ping() {
    let (mut w, kai, _, _) = world();
    w.switch(&[&kai], NOW);
    w.set_state(&kai, state_value("Hi", NOW + 5_000, false, json!({"mode": "followers"})), NOW + 5_000);
    notifier::process_due(&w.c, NOW + SETTLE + DELAY).unwrap();
    assert!(w.view().is_empty(), "the state's own delay holds the reveal it joined");
    notifier::process_due(&w.c, NOW + 5_000 + SETTLE + DELAY).unwrap();
    assert_eq!(w.states(), kai_with(json!({"tags": ["tired"], "note": "Hi"})));
    assert_eq!(w.inbox(), ["Kai is fronting"]);
}

/// D-138: clear on leave on an account with named fronts, where Body's effective history says
/// when Kai's stretch began.
#[test]
fn a_state_that_clears_on_leave_follows_named_front_history() {
    let (mut w, kai, _, _) = world();
    let body = w.sys.clone();
    let change = |w: &mut World, ids: &[&str], at: i64| {
        let entries: Vec<Value> =
            ids.iter().map(|id| json!({"subject_type": "member", "subject_id": id, "layer_id": "front"})).collect();
        w.push("front.change", &body, json!({"action": "switch", "entries": entries}), at);
    };
    change(&mut w, &[&kai], NOW);
    let t = NOW + 600_000;
    w.set_state(&kai, state_value("Back soon", t, true, json!({"mode": "followers"})), t);
    notifier::process_due(&w.c, t + 3_600_000).unwrap();
    assert_eq!(w.states(), kai_with(json!({"tags": ["tired"], "note": "Back soon"})));
    let l = t + 7_200_000;
    change(&mut w, &[], l);
    change(&mut w, &[&kai], l + 120_000);
    notifier::process_due(&w.c, l + 3_600_000).unwrap();
    assert_eq!(w.states(), kai_with(Value::Null));
}

/// D-138: a legacy `{text, at}` state is private, so it never reaches a friend.
#[test]
fn a_legacy_state_stays_private() {
    let (mut w, kai, _, _) = world();
    w.switch(&[&kai], NOW);
    w.set_state(&kai, json!({"text": "Tired", "at": NOW}), NOW + 1_000);
    notifier::process_due(&w.c, NOW + 3_600_000).unwrap();
    assert_eq!(w.states(), kai_with(Value::Null));
    let v = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap();
    assert!(!v.to_string().contains("Tired"));
}

/// D-138: the audience narrows who sees a state: a follower in its bucket does, another doesn't,
/// and leaving the bucket takes it away at the next (silent) reveal.
#[test]
fn a_state_reaches_only_the_followers_in_its_audience() {
    let (mut w, kai, _, _) = world();
    let sam = new_id(1, [3; 10]);
    w.c.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'person', 'sam', 0)", [&sam]).unwrap();
    chorus_server::access::scope::grant(&w.c, &sam, &format!("account:{sam}")).unwrap();
    let (follow, _) = follows::request(&w.c, &sam, "@stars", NOW - 5_000).unwrap();
    w.push("follow.accept", &follow, json!({}), NOW - 4_000);
    let ceiling = json!({"delay": {"min_s": 60, "max_s": 60}, "time": {"mode": "exact"}, "levels": ["front"]});
    w.push("follow.set_ceiling", &follow, json!({"ceiling": ceiling}), NOW - 3_000);
    let close = new_id(2, [33; 10]);
    w.push("bucket.set", &close, json!({"name": "Close", "ceiling": {}}), NOW - 2_500);
    let friend = w.friend.clone();
    w.push("bucket.assign", &close, json!({"follower_account_id": friend}), NOW - 2_000);
    w.switch(&[&kai], NOW);
    let t = NOW + 600_000;
    w.set_state(&kai, state_value("Close only", t, false, json!({"mode": "buckets", "bucket_ids": [close]})), t);
    notifier::process_due(&w.c, t + 3_600_000).unwrap();
    let shared = json!({"tags": ["tired"], "note": "Close only"});
    assert_eq!(w.states(), kai_with(shared.clone()));
    assert_eq!(w.states_of(&sam), kai_with(Value::Null), "a follower outside the bucket saw it");

    let u = t + 7_200_000;
    w.push("bucket.unassign", &close, json!({"follower_account_id": friend}), u);
    assert_eq!(w.states(), kai_with(shared), "an audience change showed before a reveal");
    notifier::process_due(&w.c, u + 3_600_000).unwrap();
    assert_eq!(w.states(), kai_with(Value::Null), "leaving the bucket kept the state");
    assert_eq!(w.inbox(), ["Kai is fronting"]);
}

/// A world on named fronts, where `friend`'s ceiling also grants `fronts` and `levels`.
fn named_world(fronts: &[&str], levels: &[&str]) -> (World, String, String) {
    let (mut w, kai, june, _) = world();
    for (i, f) in fronts.iter().chain([&HIDDEN]).enumerate() {
        w.push("front.define", f, json!({"name": format!("Front {i}"), "notification_layers": null}), NOW - 2_900);
    }
    let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
    let ceiling = json!({"delay": {"min_s": DELAY / 1000, "max_s": DELAY / 1000}, "time": {"mode": "exact"},
                         "levels": levels, "fronts": fronts});
    w.push("follow.set_ceiling", &follow, json!({"ceiling": ceiling}), NOW - 2_800);
    (w, kai, june)
}

/// A front the friend is never granted.
const HIDDEN: &str = "0192f8c2-0000-7000-8000-0000000000f1";
const WORK: &str = "0192f8c2-0000-7000-8000-0000000000f2";
const HOUR: i64 = 3_600_000;

impl World {
    /// Make `who` (`(member, layer)`) the whole of `front`.
    fn change(&mut self, front: &str, who: &[(&str, &str)], at: i64) {
        let entries: Vec<Value> = who
            .iter()
            .map(|(id, layer)| json!({"subject_type": "member", "subject_id": id, "layer_id": layer}))
            .collect();
        self.push("front.change", front, json!({"action": "switch", "entries": entries}), at);
    }

    /// Everything the friend can read or is about to be told: views, inbox and queued rows.
    fn all_for_friend(&self) -> String {
        let rows: Vec<String> =
            self.c
                .prepare("SELECT id || ' ' || due_at || ' ' || coalesce(cancelled_at, '') || ' ' || payload FROM notification ORDER BY id")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
        let stored: Vec<String> = self
            .c
            .prepare(
                "SELECT front_id || ' ' || entries || ' ' || revealed_at FROM follower_front_view ORDER BY front_id",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let view = notifier::follower_view_at(&self.c, &self.friend, &self.sys, NOW + 1_000 * HOUR).unwrap();
        format!("{view:?} {} {rows:?} {stored:?}", notifier::list(&self.c, &self.friend, 50).unwrap())
    }
}

/// D-527: a state set while Kai is away has not been cleared by anything, so it comes in with
/// them: at the arrival's reveal, under the same delay, on both kinds of account. Until then the
/// friend is told nothing, and it goes once Kai leaves.
#[test]
fn a_state_set_while_away_shows_with_the_next_arrival_and_goes_when_they_leave() {
    for named in [false, true] {
        let (mut w, kai, june) = if named {
            named_world(&[], &["front"])
        } else {
            let (w, kai, june, _) = world();
            (w, kai, june)
        };
        let body = w.sys.clone();
        let go = |w: &mut World, id: &str, at: i64| {
            if named { w.change(&body, &[(id, "front")], at) } else { _ = w.switch(&[id], at) }
        };
        go(&mut w, &kai, NOW);
        go(&mut w, &june, NOW + HOUR);
        notifier::process_due(&w.c, NOW + 2 * HOUR).unwrap();
        assert_eq!(w.view(), ["June"], "named {named}");
        let before = w.all_for_friend();
        let t = NOW + 3 * HOUR;
        w.set_state(&kai, state_value("Back soon", t, true, json!({"mode": "followers"})), t);
        notifier::process_due(&w.c, t + HOUR).unwrap();
        assert_eq!(w.all_for_friend(), before, "named {named}: a state set while away told the friend something");

        let a = t + 2 * HOUR;
        go(&mut w, &kai, a);
        notifier::process_due(&w.c, a + SETTLE + DELAY - 1).unwrap();
        assert_eq!(w.view(), ["June"], "named {named}: shown before the arrival's reveal");
        notifier::process_due(&w.c, a + SETTLE + DELAY).unwrap();
        assert_eq!(w.states(), kai_with(json!({"tags": ["tired"], "note": "Back soon"})), "named {named}");

        // gone, then back without it
        go(&mut w, &june, a + HOUR);
        notifier::process_due(&w.c, a + 2 * HOUR).unwrap();
        assert_eq!(w.states(), vec![("June".to_string(), Value::Null)], "named {named}");
        go(&mut w, &kai, a + 3 * HOUR);
        notifier::process_due(&w.c, a + 4 * HOUR).unwrap();
        assert_eq!(w.states(), kai_with(Value::Null), "named {named}: the state came back with Kai");
    }
}

/// D-527: moving between layers the friend is shown is one stretch, so the state stays.
#[test]
fn a_layer_move_the_friend_is_shown_keeps_the_state() {
    let (mut w, kai, _) = named_world(&[], &["front", "cocon"]);
    let body = w.sys.clone();
    w.change(&body, &[(&kai, "front")], NOW);
    let t = NOW + HOUR;
    w.set_state(&kai, state_value("Back soon", t, true, json!({"mode": "followers"})), t);
    w.change(&body, &[(&kai, "cocon")], t + HOUR);
    w.change(&body, &[(&kai, "front")], t + 2 * HOUR);
    notifier::process_due(&w.c, t + 3 * HOUR).unwrap();
    assert_eq!(w.states(), kai_with(json!({"tags": ["tired"], "note": "Back soon"})));
}

/// D-527: a move to a layer the friend is not shown reads as a leave to them, whatever Kai did
/// after it: whether the state is there when Kai is back does not tell a hidden layer from away.
#[test]
fn a_hidden_layer_reads_the_same_as_away() {
    let shown = |hidden_layer: bool| {
        let (mut w, kai, _) = named_world(&[], &["front"]);
        let body = w.sys.clone();
        w.change(&body, &[(&kai, "front")], NOW);
        let t = NOW + HOUR;
        w.set_state(&kai, state_value("Back soon", t, true, json!({"mode": "followers"})), t);
        notifier::process_due(&w.c, t + HOUR).unwrap();
        assert_eq!(w.states(), kai_with(json!({"tags": ["tired"], "note": "Back soon"})));
        let there: &[(&str, &str)] = if hidden_layer { &[(&kai, "present")] } else { &[] };
        w.change(&body, there, t + 2 * HOUR);
        notifier::process_due(&w.c, t + 3 * HOUR).unwrap();
        assert!(w.view().is_empty());
        w.change(&body, &[(&kai, "front")], t + 4 * HOUR);
        notifier::process_due(&w.c, t + 5 * HOUR).unwrap();
        w.states()
    };
    assert_eq!(shown(true), kai_with(Value::Null));
    assert_eq!(shown(true), shown(false));
}

/// D-527: what Kai does in a front the friend is not shown changes nothing the friend has, gets or
/// is going to get: no state goes, none stays longer, and no reveal is queued.
#[test]
fn leaving_a_front_hidden_from_the_friend_changes_nothing_they_receive() {
    let (mut w, kai, _) = named_world(&[], &["front"]);
    let body = w.sys.clone();
    w.change(&body, &[(&kai, "front")], NOW);
    w.change(HIDDEN, &[(&kai, "front")], NOW + 1_000);
    let t = NOW + HOUR;
    w.set_state(&kai, state_value("Back soon", t, true, json!({"mode": "followers"})), t);
    notifier::process_due(&w.c, t + HOUR).unwrap();
    let shared = kai_with(json!({"tags": ["tired"], "note": "Back soon"}));
    assert_eq!(w.states(), shared);
    let before = w.all_for_friend();
    for (i, who) in [vec![], vec![(kai.as_str(), "cocon")], vec![]].iter().enumerate() {
        let at = t + (2 + i as i64) * HOUR;
        w.change(HIDDEN, who, at);
        assert_eq!(w.all_for_friend(), before, "change {i} in a hidden front reached the friend");
        notifier::process_due(&w.c, at + HOUR / 2).unwrap();
        assert_eq!(w.all_for_friend(), before, "change {i} in a hidden front reached the friend later");
    }

    // and Kai still being in the hidden front does not keep it once they leave the one shown
    w.change(HIDDEN, &[(&kai, "front")], t + 6 * HOUR);
    w.change(&body, &[], t + 7 * HOUR);
    w.change(&body, &[(&kai, "front")], t + 8 * HOUR);
    notifier::process_due(&w.c, t + 9 * HOUR).unwrap();
    assert_eq!(w.states(), kai_with(Value::Null));
}

/// D-527: in two fronts the friend is shown, each front's entry goes by that front: leaving Work
/// takes Kai off Work, leaves Body's entry as it was, and Work shows no state when Kai is back.
#[test]
fn each_front_a_friend_is_shown_keeps_its_own_state() {
    let (mut w, kai, _) = named_world(&[WORK], &["front"]);
    let body = w.sys.clone();
    w.change(&body, &[(&kai, "front")], NOW);
    w.change(WORK, &[(&kai, "front")], NOW + 1_000);
    let t = NOW + HOUR;
    w.set_state(&kai, state_value("Back soon", t, true, json!({"mode": "followers"})), t);
    notifier::process_due(&w.c, t + HOUR).unwrap();
    let work =
        |w: &World| notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap()["fronts"][0]["entries"].clone();
    let shared = json!({"tags": ["tired"], "note": "Back soon"});
    assert_eq!(w.states(), kai_with(shared.clone()));
    assert_eq!(work(&w)[0]["state"], shared);
    w.change(WORK, &[], t + 2 * HOUR);
    notifier::process_due(&w.c, t + 3 * HOUR).unwrap();
    assert_eq!(work(&w), json!([]), "Kai is still shown on the front they left");
    assert_eq!(w.states(), kai_with(shared.clone()));
    w.change(WORK, &[(&kai, "front")], t + 4 * HOUR);
    notifier::process_due(&w.c, t + 5 * HOUR).unwrap();
    assert_eq!(work(&w)[0]["name"], "Kai");
    assert_eq!(work(&w)[0].get("state"), None);
    assert_eq!(w.states(), kai_with(shared));
}

/// D-529: a policy change plans each friend's front again from that friend's own pending reveal of
/// that front. Another front's switch, which only someone else is granted, lends it no time, no
/// ping and no reason to reveal.
#[test]
fn a_policy_change_borrows_nothing_from_a_front_the_friend_is_not_granted() {
    // what is queued for `friend`: the switch time, the ping and when it is due
    let queued = |w: &World| -> Vec<(i64, String, i64)> {
        w.c.prepare(
            "SELECT json_extract(payload, '$.occurred_at'), json_extract(payload, '$.notify'), due_at FROM notification
             WHERE recipient_account_id = ?1 AND kind = 'switch' AND cancelled_at IS NULL AND delivered_at IS NULL",
        )
        .unwrap()
        .query_map([&w.friend], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    };
    let run = |body_pending: bool, hidden_switch: bool| {
        let (mut w, kai, june) = named_world(&[], &["front"]);
        let sam = new_id(1, [9; 10]);
        w.c.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'person', 'sam', 0)", [&sam])
            .unwrap();
        let (follow, _) = follows::request(&w.c, &sam, "@stars", NOW - 2_700).unwrap();
        w.push("follow.accept", &follow, json!({}), NOW - 2_600);
        let ceiling = json!({"delay": {"min_s": DELAY / 1000, "max_s": DELAY / 1000}, "time": {"mode": "exact"},
                             "levels": ["front"], "fronts": [HIDDEN]});
        w.push("follow.set_ceiling", &follow, json!({"ceiling": ceiling}), NOW - 2_500);
        let body = w.sys.clone();
        if body_pending {
            w.change(&body, &[(&kai, "front")], NOW);
        }
        if hidden_switch {
            let entries = json!([{"subject_type": "member", "subject_id": june, "layer_id": "front"}]);
            w.push(
                "front.change",
                HIDDEN,
                json!({"action": "switch", "entries": entries, "notify": "now"}),
                NOW + 20_000,
            );
        }
        // sam's rules change, then the account default: both plan everything pending again
        let t = NOW + 30_000; // before Body's reveal is due, so nothing is drawn at random
        w.push("follow.set_ceiling", &follow, json!({"ceiling": ceiling}), t);
        w.push(
            "pref.set",
            &new_id(t as u64, [7; 10]),
            json!({"device": "", "key": "follow_ceiling", "value": {}}),
            t + 1,
        );
        queued(&w)
    };
    let alone = run(true, false);
    assert_eq!(alone.len(), 1);
    assert_eq!(alone[0].0, NOW, "planned again from its own switch time");
    assert_eq!(run(true, true), alone);
    assert_eq!(run(false, true), []);
}

/// D-138: "clear when Kai stops fronting" holds for friends: gone with Kai's entry when Kai is
/// shown leaving, not back when Kai returns, and gone (silently, the shown time unchanged) after
/// a leave and return the follower is never shown.
#[test]
fn a_state_that_clears_on_leave_clears_for_friends_too() {
    let (mut w, kai, june, _) = world();
    w.switch(&[&kai], NOW);
    let t = NOW + 600_000;
    w.set_state(&kai, state_value("Back soon", t, true, json!({"mode": "followers"})), t);
    notifier::process_due(&w.c, t + 3_600_000).unwrap();
    let shared = json!({"tags": ["tired"], "note": "Back soon"});
    assert_eq!(w.states(), kai_with(shared.clone()));

    // a leave and return inside one reveal window: the follower never sees Kai go
    let l = t + 7_200_000;
    let since = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap()["since"].clone();
    let logged = w.logged();
    w.switch(&[], l);
    w.switch(&[&kai], l + 120_000);
    notifier::process_due(&w.c, l + 120_000 + SETTLE + DELAY - 1).unwrap();
    assert_eq!(w.states(), kai_with(shared.clone()), "cleared before the return's delay");
    notifier::process_due(&w.c, l + 120_000 + SETTLE + DELAY).unwrap();
    assert_eq!(w.states(), kai_with(Value::Null));
    let v = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap();
    assert_eq!(v["since"], since, "the hidden leave moved the time shown");
    assert_eq!(w.logged(), logged);
    assert_eq!(w.inbox(), ["Kai is fronting"]);

    // set again, then Kai is shown leaving and coming back
    let s = l + 3_600_000;
    w.set_state(&kai, state_value("Back soon", s, true, json!({"mode": "followers"})), s);
    notifier::process_due(&w.c, s + 3_600_000).unwrap();
    assert_eq!(w.states(), kai_with(shared));
    let m = s + 7_200_000;
    w.switch(&[&june], m);
    notifier::process_due(&w.c, m + 3_600_000).unwrap();
    assert_eq!(w.states(), vec![("June".to_string(), Value::Null)]);
    w.switch(&[&kai], m + 7_200_000);
    notifier::process_due(&w.c, m + 7_200_000 + 3_600_000).unwrap();
    assert_eq!(w.states(), kai_with(Value::Null), "the state came back with Kai");
}

#[test]
fn replan_never_adds_a_later_hidden_arrival_to_an_older_switch() {
    for stacking in ["sequence", "collapse"] {
        let (mut w, kai, june, _) = world();
        let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
        let delay = 1_800_000;
        let ceiling = json!({"delay":{"min_s":1800,"max_s":1800},"stacking":stacking,
                             "hidden_subjects":"omit","time":{"mode":"exact"}});
        w.push("follow.set_ceiling", &follow, json!({"ceiling":ceiling}), NOW - 2000);
        w.push("member.set", &june, json!({"notify_policy":{"announce":"nobody"}}), NOW - 1000);
        w.switch(&[&kai], NOW);
        let original = pending_reveals(&w);
        w.push(
            "front.add",
            &new_id(NOW as u64, [77; 10]),
            json!({"entry":{"subject_type":"member","subject_id":june,"level":"front"},"notify":"silent"}),
            NOW + 25 * 60_000,
        );
        assert_eq!(pending_reveals(&w), original);
        w.push("member.set", &june, json!({"notify_policy":{"announce":"everyone"}}), NOW + 26 * 60_000);
        notifier::process_due(&w.c, NOW + delay + SETTLE).unwrap();
        assert_eq!(w.view(), ["Kai"]);
        assert_eq!(w.inbox().len(), 1);
        assert!(w.inbox()[0].contains("Kai") && !w.inbox()[0].contains("June"));
        let next = NOW + 32 * 60_000;
        w.switch(&[&kai, &june], next);
        notifier::process_due(&w.c, next + delay + SETTLE - 1).unwrap();
        assert_eq!(w.view(), ["Kai"]);
        notifier::process_due(&w.c, next + delay + SETTLE).unwrap();
        assert_eq!(w.view(), ["Kai", "June"]);
        assert_eq!(notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap()["since"], next);
    }
}

fn pending_for(w: &World, who: &str) -> Vec<(String, i64, String)> {
    w.c.prepare(
        "SELECT id,due_at,payload FROM notification WHERE recipient_account_id=?1 AND kind='switch'
        AND delivered_at IS NULL AND cancelled_at IS NULL ORDER BY id",
    )
    .unwrap()
    .query_map([who], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

#[test]
fn replan_leaves_another_friends_draw_and_ping_alone_even_at_due() {
    let (mut w, kai, _) = named_world(&[WORK], &["front"]);
    let alex: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
    let sam = new_id(1, [9; 10]);
    w.c.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person','sam',0)", [&sam]).unwrap();
    let (follow, _) = follows::request(&w.c, &sam, "@stars", NOW - 2700).unwrap();
    w.push("follow.accept", &follow, json!({}), NOW - 2600);
    for id in [&alex, &follow] {
        w.push("follow.set_ceiling", id, json!({"ceiling":{"fronts":[WORK]}}), NOW - 2000);
    }
    w.change(&w.sys.clone(), &[(&kai, "front")], NOW);
    w.change(WORK, &[(&kai, "front")], NOW + 1000);
    // Fix the Gentle draws at 19 minutes for Body and 20 for Work, avoiding a random tie.
    w.c.execute("UPDATE notification SET due_at=?2+CASE WHEN json_extract(payload,'$.front_id')='' THEN 0 ELSE 61000 END,
        payload=json_set(payload,'$.draws.delay',CASE WHEN json_extract(payload,'$.front_id')='' THEN 840000 ELSE 900000 END)
        WHERE recipient_account_id=?1 AND kind='switch'", rusqlite::params![w.friend,NOW+SETTLE+19*60_000]).unwrap();
    let before = pending_for(&w, &w.friend);
    assert_eq!(before.len(), 2);
    let due = before.iter().map(|r| r.1).min().unwrap();
    for (i, at) in [NOW + 60_000, due - 1, due].into_iter().enumerate() {
        let sec = 2000 + i;
        w.push(
            "follow.set_ceiling",
            &follow,
            json!({"ceiling":{"fronts":[WORK],"delay":{"min_s":sec,"max_s":sec}}}),
            at,
        );
        assert_eq!(pending_for(&w, &w.friend), before);
        let changed = pending_for(&w, &sam);
        assert_eq!(changed.len(), 2);
        assert!(changed.iter().all(|r| r.1 >= NOW + SETTLE + sec as i64 * 1000));
    }
    notifier::process_due(&w.c, due).unwrap();
    notifier::process_due(&w.c, due).unwrap();
    assert_eq!(w.logged(), 1);
    assert_eq!(w.inbox().len(), 1);
}

#[test]
fn replan_does_not_activate_a_widening_on_a_state_or_a_private_front() {
    let (mut w, kai, june) = named_world(&[], &["front"]);
    let body = w.sys.clone();
    w.push("member.set", &june, json!({"notify_policy":{"announce":"nobody"}}), NOW - 1);
    w.change(&body, &[(&kai, "front"), (&june, "front")], NOW);
    w.push("member.set", &june, json!({"notify_policy":{"announce":"everyone"}}), NOW + 1000);
    w.set_state(&june, state_value("Hi", NOW + 2000, false, json!({"mode":"followers"})), NOW + 2000);
    w.change(HIDDEN, &[(&june, "front")], NOW + 3000);
    notifier::process_due(&w.c, NOW + 100_000).unwrap();
    assert_eq!(w.view(), ["Kai"]);
    w.change(HIDDEN, &[], NOW + 110_000);
    assert!(pending_reveals(&w).is_empty());
    let next = NOW + 120_000;
    w.change(&body, &[(&kai, "front"), (&june, "front")], next);
    notifier::process_due(&w.c, next + SETTLE + DELAY).unwrap();
    assert_eq!(w.states()[1].1["note"], "Hi");
    assert_eq!(notifier::follower_view(&w.c, &w.friend, &body).unwrap().unwrap()["since"], next);
}

#[test]
fn a_sequence_keeps_its_rows_through_edits_and_never_borrows_a_silent_ping() {
    let (mut w, kai, june, _) = world();
    let id: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
    let ceiling = json!({"stacking":"sequence","delay":{"min_s":60,"max_s":60}});
    w.push("follow.set_ceiling", &id, json!({"ceiling":ceiling}), NOW - 1);
    w.push(
        "front.switch",
        &new_id(NOW as u64, [77; 10]),
        json!({"entries":[{"subject_type":"member","subject_id":kai,"level":"front"}],"notify":"silent"}),
        NOW,
    );
    w.switch(&[&kai, &june], NOW + 1000);
    let both = pending_for(&w, &w.friend);
    assert_eq!(both.len(), 2);
    notifier::on_policy_change(&w.c, &w.sys, NOW + 2000).unwrap();
    assert_eq!(pending_for(&w, &w.friend), both);
    w.push(
        "member.set",
        &kai,
        json!({"notify_policy":{"announce":"everyone","extra_delay_range":{"min_s":120,"max_s":120}}}),
        NOW + 2500,
    );
    assert!(pending_reveals(&w)[0].1 >= NOW + SETTLE + 180_000);
    w.push("member.set", &june, json!({"notify_policy":{"announce":"nobody"}}), NOW + 3000);
    let after = pending_for(&w, &w.friend);
    assert_eq!(after.iter().map(|r| &r.0).collect::<Vec<_>>(), both.iter().map(|r| &r.0).collect::<Vec<_>>());
    notifier::process_due(&w.c, after.iter().map(|r| r.1).max().unwrap()).unwrap();
    assert_eq!(w.view(), ["Kai"]);
    assert!(w.inbox().is_empty());
}

#[test]
fn an_edit_leaves_waiting_rows_alone_and_keeps_a_restrictions_floor() {
    let (mut w, kai, june, _) = world();
    w.switch(&[&kai, &june], NOW);
    let old = pending_for(&w, &w.friend);
    notifier::on_policy_change(&w.c, &w.sys, NOW + 1000).unwrap();
    assert_eq!(old, pending_for(&w, &w.friend));
    let id: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
    w.push("member.set", &june, json!({"notify_policy":{"announce":"nobody"}}), NOW + 3000);
    w.push(
        "follow.set_ceiling",
        &id,
        json!({"ceiling":{"delay":{"min_s":0,"max_s":0},"hidden_subjects":"someone"}}),
        NOW + 4000,
    );
    assert!(pending_reveals(&w)[0].1 >= old[0].1);
    notifier::process_due(&w.c, old[0].1).unwrap();
    assert_eq!(w.view(), ["Kai", "Someone"], "June was planned: hidden, then blurred, as in one edit");
}

#[test]
fn replan_keeps_the_states_own_acceptance_when_delay_grows() {
    let (mut w, kai, _, _) = world();
    let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
    w.switch(&[&kai], NOW);
    let at = NOW + 10_000;
    w.set_state(&kai, state_value("Hi", at, false, json!({"mode":"followers"})), at);
    w.push("follow.set_ceiling", &follow, json!({"ceiling":{"delay":{"min_s":120,"max_s":120}}}), at + 5000);
    let due = at + SETTLE + 120_000;
    notifier::process_due(&w.c, due - 1).unwrap();
    assert!(w.view().is_empty());
    notifier::process_due(&w.c, due).unwrap();
    assert_eq!(w.states(), kai_with(json!({"tags":["tired"],"note":"Hi"})));
    assert_eq!(w.inbox(), ["Kai is fronting"]);
}

const MINUTE: i64 = 60_000;

/// Round 2 of D-531: 30 minutes' delay, exact times, June announced to nobody. `named` picks the
/// kind of account.
fn slow_world(named: bool) -> (World, String, String) {
    let (mut w, kai, june) = if named {
        named_world(&[], &["front"])
    } else {
        let (w, kai, june, _) = world();
        (w, kai, june)
    };
    let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
    let ceiling = json!({"delay":{"min_s":1800,"max_s":1800},"levels":["front"],"time":{"mode":"exact"}});
    w.push("follow.set_ceiling", &follow, json!({"ceiling":ceiling}), NOW - 2000);
    (w, kai, june)
}

impl World {
    fn announce(&mut self, member: &str, to: Value, at: i64) {
        self.push("member.set", member, json!({"notify_policy":{"announce":to}}), at);
    }

    /// A front op on Body in the words of either kind of account; the op's id.
    fn body(&mut self, named: bool, action: &str, payload: Value, at: i64) -> String {
        let o = self.body_op(named, action, payload, at);
        self.accept(o, at).id
    }

    /// [`World::body`], not sent yet.
    fn body_op(&mut self, named: bool, action: &str, mut payload: Value, at: i64) -> Op {
        if named {
            payload["action"] = json!(action);
            let mut rename = |e: &mut Value| {
                if let Some(level) = e.as_object_mut().and_then(|o| o.remove("level")) {
                    e["layer_id"] = level;
                }
            };
            payload["entries"].as_array_mut().into_iter().flatten().for_each(&mut rename);
            rename(&mut payload["entry"]);
            payload.as_object_mut().unwrap().retain(|_, v| !v.is_null());
            let body = self.sys.clone();
            self.op(("front.change", 1), Some(&body), payload, at)
        } else {
            let id = new_id(at as u64, [self.n.wrapping_add(80); 10]);
            self.op((format!("front.{action}").as_str(), 1), Some(&id), payload, at)
        }
    }

    fn put(&mut self, named: bool, who: &[&str], at: i64) -> String {
        let entries: Vec<Value> =
            who.iter().map(|id| json!({"subject_type":"member","subject_id":id,"level":"front"})).collect();
        self.body(named, "switch", json!({"entries":entries}), at)
    }

    fn sorted_view(&self) -> Vec<String> {
        let mut view = self.view();
        view.sort();
        view
    }

    fn id_of(&self, name: &str) -> String {
        self.c.query_row("SELECT id FROM member WHERE name = ?1", [name], |r| r.get(0)).unwrap()
    }

    fn since(&self) -> i64 {
        notifier::follower_view(&self.c, &self.friend, &self.sys).unwrap().unwrap()["since"].as_i64().unwrap()
    }
}

/// Kai is shown by a switch and is in front by an older one too. The first is undone, and then the one that took
/// everybody out: Kai is in front, and was all along as far as the friend knows, so nobody is told that Kai left.
#[test]
fn undos_never_tell_that_somebody_left_who_is_in_front() {
    for (named, stacking) in [(false, "collapse"), (false, "sequence"), (true, "collapse"), (true, "sequence")] {
        let (mut w, kai, june) = slow_world(named);
        w.rules(json!({"stacking": stacking}), NOW - 1_500);
        let [rin, lee] = ["Rin", "Lee"].map(|name| w.member(name, json!({"announce": "everyone"})));
        w.put(named, &[&rin], NOW);
        let first = w.put(named, &[&rin, &kai], NOW + HOUR);
        let kai_too = json!({"entry": {"subject_type": "member", "subject_id": kai, "level": "front"}});
        let late = w.body_op(named, "add", kai_too, NOW + 30 * MINUTE);
        let mut t = NOW + 2 * HOUR;
        w.accept_from("tablet", late, t);
        notifier::process_due(&w.c, t + HOUR).unwrap();
        assert_eq!(w.sorted_view(), ["Kai", "Rin"], "named {named}: precondition");
        t += 2 * HOUR;
        let out = w.put(named, &[], t);
        w.body(named, "retract", json!({"target_op_id": first}), t + MINUTE);
        for (n, who) in [(2, &june), (3, &lee)] {
            let add = json!({"entry": {"subject_type": "member", "subject_id": who, "level": "front"}});
            w.body(named, "add", add, t + n * MINUTE);
        }
        w.body(named, "retract", json!({"target_op_id": out}), t + 4 * MINUTE);
        for minutes in 4..70 {
            notifier::process_due(&w.c, t + minutes * MINUTE).unwrap();
            let view = w.sorted_view();
            assert!(view.contains(&"Kai".to_string()), "named {named}, {stacking}, {minutes} min: {view:?}");
        }
        assert_eq!(w.sorted_view(), ["June", "Kai", "Lee", "Rin"], "named {named}, {stacking}");
    }
}

/// So with a corrected switch: Rin is shown, and a switch to June only turns out to have been before Rin came, or to
/// have had Rin in it. Rin never left, and nobody is told so, also once it is undone and redone.
#[test]
fn a_corrected_switch_never_tells_that_somebody_left_who_is_in_front() {
    for (named, stacking) in [(false, "collapse"), (false, "sequence"), (true, "collapse"), (true, "sequence")] {
        for (how, then) in [("time", &["Rin"][..]), ("list", &["Rin"]), ("redo", &["Rin"]), ("newer", &["June", "Rin"])]
        {
            let at = format!("named {named}, {stacking}, {how}");
            let (mut w, _, june) = slow_world(named);
            w.rules(json!({"stacking": stacking}), NOW - 1_500);
            let [rin, lee] = ["Rin", "Lee"].map(|name| w.member(name, json!({"announce": "everyone"})));
            let entry = |id: &str| json!({"subject_type": "member", "subject_id": id, "level": "front"});
            w.put(named, &[&rin], NOW);
            let t = NOW + 2 * HOUR;
            notifier::process_due(&w.c, t).unwrap();
            assert_eq!((w.view(), w.inbox().len()), (vec!["Rin".to_string()], 1), "{at}: precondition");
            let mut op = w.put(named, &[&june], t);
            if how == "newer" {
                op = w.put(named, &[&june, &lee], t + MINUTE);
            }
            let entries: Vec<Value> = if how == "newer" { vec![entry(&june), entry(&rin)] } else { vec![entry(&rin)] };
            let change = if how == "time" { json!({"occurred_at": NOW - HOUR}) } else { json!({"entries": entries}) };
            let mut amend = json!({"target_op_id": op});
            amend.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            w.body(named, "amend", amend, t + 5 * MINUTE);
            if how == "redo" {
                w.body(named, "retract", json!({"target_op_id": op}), t + 6 * MINUTE);
                w.body(named, "unretract", json!({"target_op_id": op}), t + 7 * MINUTE);
            }
            for minutes in 5..75 {
                notifier::process_due(&w.c, t + minutes * MINUTE).unwrap();
                let view = w.sorted_view();
                assert!(view.contains(&"Rin".to_string()), "{at}, {minutes} min: {view:?}");
            }
            assert_eq!(w.sorted_view(), then, "{at}");
            assert!(w.inbox().iter().all(|text| !text.contains("left")), "{at}: {:?}", w.inbox());
            assert_eq!(w.inbox().len(), then.len(), "{at}: {:?}", w.inbox());
        }
    }
}

/// Review finding 1: June was in front, hidden, since 12:25 and is allowed at 14:00. Nothing but a
/// real switch may show her, and an undo leaves exactly what there was before the mistake.
#[test]
fn only_a_real_switch_brings_in_someone_allowed_meanwhile() {
    for named in [false, true] {
        let (mut w, kai, june) = slow_world(named);
        let rin = w.member("Rin", json!({"announce":"everyone"}));
        w.announce(&june, json!("nobody"), NOW - 1000);
        w.put(named, &[&kai], NOW);
        w.put(named, &[&kai, &june], NOW + 25 * MINUTE);
        notifier::process_due(&w.c, NOW + 31 * MINUTE).unwrap();
        assert_eq!((w.view(), w.inbox().len()), (vec!["Kai".to_string()], 1));
        w.announce(&june, json!("everyone"), NOW + 120 * MINUTE);

        let at = NOW + 180 * MINUTE;
        let calm = |w: &mut World, why: &str, until: i64| {
            notifier::process_due(&w.c, until).unwrap();
            assert_eq!(w.view(), ["Kai"], "named {named}: {why}");
            assert_eq!((w.since(), w.inbox().len(), w.logged()), (NOW, 1, 1), "named {named}: {why}");
        };
        let rin_in = w.put(named, &[&rin], at);
        w.body(named, "retract", json!({"target_op_id": rin_in}), at + 5000);
        calm(&mut w, "an undo", at + 40 * MINUTE);
        w.push(
            "front.review_resolve",
            &new_id(at as u64, [214; 10]),
            json!({"review_id":"r","resolution":"keep_both"}),
            at + 41 * MINUTE,
        );
        calm(&mut w, "a review card", at + 80 * MINUTE);
        let sw = json!({"subject_type":"member","subject_id":june,"position":0});
        w.body(named, "update", sw, at + 81 * MINUTE);
        calm(&mut w, "an update", at + 120 * MINUTE);

        // a forgotten earlier switch changes the past, not who is here now
        if named {
            let entry = json!([{"subject_type":"member","subject_id":kai,"layer_id":"front"}]);
            let body = w.sys.clone();
            w.push(
                "front.change",
                &body,
                json!({"action":"switch","entries":entry,"effective_at":NOW + 10 * MINUTE}),
                at + 121 * MINUTE,
            );
        } else {
            let mut o = front_add(&w, &kai, at + 121 * MINUTE);
            o.kind = "front.switch".into();
            o.payload = json!({"entries":[o.payload["entry"]]});
            (o.device_at, o.time_source) = (NOW + 10 * MINUTE, TimeSource::User);
            w.accept(o, at + 121 * MINUTE);
        }
        calm(&mut w, "a forgotten switch", at + 160 * MINUTE);
        let next = at + 200 * MINUTE;
        w.put(named, &[&kai, &june], next);
        notifier::process_due(&w.c, next + SETTLE + 30 * MINUTE - 1).unwrap();
        assert_eq!(w.view(), ["Kai"]);
        notifier::process_due(&w.c, next + SETTLE + 30 * MINUTE).unwrap();
        assert_eq!((w.view().len(), w.since()), (2, next));
    }
}

/// Undoing a mistaken switch brings back the waiting reveal itself: id, due time, draws, ping.
#[test]
fn an_undo_gives_back_the_reveal_the_mistake_replaced() {
    for named in [false, true] {
        for shown in [false, true] {
            let (mut w, kai, june) = slow_world(named);
            if shown {
                w.put(named, &[&june], NOW - 100 * MINUTE);
                notifier::process_due(&w.c, NOW - 1).unwrap();
            }
            w.put(named, &[&kai], NOW);
            let before = pending_for(&w, &w.friend);
            // with June shown already, the mistake puts her back: it cancels without a new row
            let oops = w.put(named, &[&june], NOW + 10 * MINUTE);
            assert_ne!(pending_for(&w, &w.friend), before);
            w.body(named, "retract", json!({"target_op_id": oops}), NOW + 10 * MINUTE + 5000);
            assert_eq!(pending_for(&w, &w.friend), before, "named {named} shown {shown}");
            notifier::process_due(&w.c, NOW + SETTLE + 30 * MINUTE).unwrap();
            assert_eq!((w.view(), w.since()), (vec!["Kai".to_string()], NOW));
            assert_eq!(w.inbox()[0], "Kai is fronting");
        }
    }
}

/// Placing two people is two ops; undone in either order, the waiting reveal is back.
#[test]
fn an_undo_of_several_ops_gives_the_reveal_back_too() {
    for named in [false, true] {
        for flip in [false, true] {
            let (mut w, kai, june) = slow_world(named);
            let rin = w.member("Rin", json!({"announce":"everyone"}));
            w.put(named, &[&kai], NOW);
            let before = pending_for(&w, &w.friend);
            let mut ops: Vec<String> = [&june, &rin]
                .iter()
                .enumerate()
                .map(|(i, id)| {
                    let entry = json!({"subject_type":"member","subject_id":id,"level":"front"});
                    w.body(named, "add", json!({"entry":entry}), NOW + MINUTE + i as i64)
                })
                .collect();
            if flip {
                ops.reverse();
            }
            for (i, id) in ops.iter().enumerate() {
                w.body(named, "retract", json!({"target_op_id": id}), NOW + 2 * MINUTE + i as i64);
            }
            assert_eq!(pending_for(&w, &w.friend), before, "named {named} flip {flip}");
        }
    }
}

/// The mistake was already revealed: the friend goes back to who they knew, later and quietly.
#[test]
fn an_undo_after_the_reveal_is_a_quiet_correction() {
    for named in [false, true] {
        let (mut w, kai, june) = slow_world(named);
        let rin = w.member("Rin", json!({"announce":"everyone"}));
        w.announce(&june, json!("nobody"), NOW - 1000);
        w.put(named, &[&kai, &june], NOW);
        notifier::process_due(&w.c, NOW + 31 * MINUTE).unwrap();
        let oops = w.put(named, &[&rin], NOW + 60 * MINUTE);
        notifier::process_due(&w.c, NOW + 91 * MINUTE).unwrap();
        assert_eq!(w.view(), ["Rin"]);
        w.announce(&june, json!("everyone"), NOW + 92 * MINUTE);
        let at = NOW + 100 * MINUTE;
        w.body(named, "retract", json!({"target_op_id": oops}), at);
        notifier::process_due(&w.c, at + SETTLE + 30 * MINUTE - 1).unwrap();
        assert_eq!(w.view(), ["Rin"]);
        notifier::process_due(&w.c, at + SETTLE + 30 * MINUTE).unwrap();
        assert_eq!(w.view(), ["Kai"], "named {named}");
        assert_eq!((w.since(), w.inbox().len()), (at, 2), "named {named}");
        // and doing it again after all is as quiet, and lends nobody an old time
        let redo = at + 60 * MINUTE;
        w.body(named, "unretract", json!({"target_op_id": oops}), redo);
        notifier::process_due(&w.c, redo + SETTLE + 30 * MINUTE).unwrap();
        assert_eq!((w.view(), w.since(), w.inbox().len()), (vec!["Rin".to_string()], redo, 2));
    }
}

/// A switch told late (typed, or from an offline phone) keeps its time, unless sharing was edited
/// after that time: then whoever it shows may not have been visible then, so it counts from now.
#[test]
fn a_switch_older_than_the_last_sharing_edit_counts_from_when_it_was_told() {
    for named in [false, true] {
        for edited in [false, true] {
            let (mut w, kai, june) = slow_world(named);
            w.put(named, &[&kai], NOW);
            notifier::process_due(&w.c, NOW + 31 * MINUTE).unwrap();
            if edited {
                w.announce(&june, json!("everyone"), NOW + 120 * MINUTE);
            }
            let (typed, told) = (NOW + 60 * MINUTE, NOW + 180 * MINUTE);
            if named {
                let entry = json!({"subject_type":"member","subject_id":june,"layer_id":"front"});
                let body = w.sys.clone();
                w.push("front.change", &body, json!({"action":"add","entry":entry,"effective_at":typed}), told);
            } else {
                let mut o = front_add(&w, &june, told);
                o.occurred_at = None;
                o.device_at = typed;
                o.time_source = TimeSource::User;
                w.accept(o, told);
            }
            notifier::process_due(&w.c, told + SETTLE + 2 * MINUTE).unwrap();
            assert_eq!(w.view().len(), if edited { 1 } else { 2 }, "named {named}");
            notifier::process_due(&w.c, told + SETTLE + 30 * MINUTE).unwrap();
            assert_eq!((w.view().len(), w.since()), (2, if edited { told } else { typed }), "named {named}");
        }
    }
}

fn front_add(w: &World, who: &str, at: i64) -> Op {
    Op {
        id: new_id(at as u64, [211; 10]),
        kind: "front.add".into(),
        v: 1,
        scope: format!("account:{}", w.sys),
        entity_id: Some(new_id(at as u64, [212; 10])),
        hlc: Hlc::new(at as u64, 211, 1),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"entry":{"subject_type":"member","subject_id":who,"level":"front"}}),
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    }
}

/// Moving someone into a layer the friend sees is their arrival; nobody else comes along.
#[test]
fn a_move_into_a_shared_layer_brings_only_the_one_moved() {
    for named in [false, true] {
        let (mut w, kai, june) = slow_world(named);
        let rin = w.member("Rin", json!({"announce":"everyone"}));
        w.announce(&june, json!("nobody"), NOW - 1000);
        let at = |id: &str, level: &str| json!({"subject_type":"member","subject_id":id,"level":level});
        let all = json!({"entries":[at(&kai, "front"), at(&june, "front"), at(&rin, "cocon")]});
        w.body(named, "switch", all, NOW);
        notifier::process_due(&w.c, NOW + 31 * MINUTE).unwrap();
        w.announce(&june, json!("everyone"), NOW + 32 * MINUTE);
        let key = if named { "layer_id" } else { "level" };
        let moved = json!({"subject_type":"member","subject_id":rin, key:"front"});
        w.body(named, "update", moved, NOW + 60 * MINUTE);
        notifier::process_due(&w.c, NOW + 60 * MINUTE + SETTLE + 30 * MINUTE).unwrap();
        assert_eq!(w.view(), ["Kai", "Rin"], "named {named}");
        assert_eq!((w.since(), w.inbox()[0].as_str()), (NOW + 60 * MINUTE, "Rin is fronting"));
    }
}

/// A member whose create arrives after the switch that named them comes in alone, from then on.
#[test]
fn a_late_parent_brings_only_itself() {
    let (mut w, kai, june) = slow_world(false);
    w.announce(&june, json!("nobody"), NOW - 1000);
    let late = new_id(NOW as u64, [213; 10]);
    w.put(false, &[&kai, &june, &late], NOW);
    notifier::process_due(&w.c, NOW + 31 * MINUTE).unwrap();
    w.announce(&june, json!("everyone"), NOW + 32 * MINUTE);
    let at = NOW + 60 * MINUTE;
    w.push("member.create", &late, json!({"name":"Late"}), at);
    notifier::process_due(&w.c, at + SETTLE + 30 * MINUTE - 1).unwrap();
    assert_eq!(w.view(), ["Kai"]);
    notifier::process_due(&w.c, at + SETTLE + 30 * MINUTE).unwrap();
    assert_eq!((w.view(), w.since()), (vec!["Kai".to_string(), "Late".to_string()], at));
}

/// Review finding 2: edits don't depend on their order, and what one takes away the next gives back.
#[test]
fn two_sharing_edits_in_a_row_leave_the_waiting_switch_as_it_was() {
    for named in [false, true] {
        let (mut w, kai, june) = slow_world(named);
        let friend = w.friend.clone();
        let (close, friends) = (new_id(1, [31; 10]), new_id(1, [32; 10]));
        for b in [&close, &friends] {
            w.push("bucket.set", b, json!({"name":"b","ceiling":{}}), NOW - 900);
        }
        for m in [&kai, &june] {
            w.announce(m, json!({"buckets":[close, friends]}), NOW - 800);
        }
        w.push("bucket.assign", &close, json!({"follower_account_id":friend}), NOW - 700);
        w.put(named, &[&kai], NOW - 60 * MINUTE);
        notifier::process_due(&w.c, NOW - 1).unwrap();
        w.put(named, &[&kai, &june], NOW);
        let due = pending_reveals(&w)[0].1;
        w.push("bucket.unassign", &close, json!({"follower_account_id":friend}), NOW + 5 * MINUTE);
        w.push("bucket.assign", &friends, json!({"follower_account_id":friend}), NOW + 6 * MINUTE);
        notifier::process_due(&w.c, due).unwrap();
        assert_eq!((w.view().len(), w.since()), (2, NOW), "named {named}");
        assert_eq!(w.inbox()[0], "June is fronting");

        // hidden until the due time: nothing at all is told, not even that something waited
        w.put(named, &[&kai], NOW + 100 * MINUTE);
        notifier::process_due(&w.c, NOW + 140 * MINUTE).unwrap();
        let before = (w.all_for_friend_shown(), w.logged());
        w.put(named, &[&kai, &june], NOW + 200 * MINUTE);
        w.announce(&june, json!("nobody"), NOW + 201 * MINUTE);
        notifier::process_due(&w.c, NOW + 240 * MINUTE).unwrap();
        assert_eq!((w.all_for_friend_shown(), w.logged()), before);
        w.announce(&june, json!("everyone"), NOW + 241 * MINUTE);
        notifier::process_due(&w.c, NOW + 300 * MINUTE).unwrap();
        assert_eq!((w.all_for_friend_shown(), w.logged()), before, "too late now: the next switch");
    }
}

impl World {
    fn all_for_friend_shown(&self) -> String {
        let v = notifier::follower_view_at(&self.c, &self.friend, &self.sys, NOW).unwrap();
        format!("{v:?} {:?}", self.inbox())
    }
}

/// Someone planned who left while hidden doesn't come back with the old switch's time.
#[test]
fn someone_planned_who_left_meanwhile_stays_out() {
    for named in [false, true] {
        let (mut w, kai, june) = slow_world(named);
        w.put(named, &[&kai, &june], NOW);
        w.announce(&june, json!("nobody"), NOW + MINUTE);
        w.put(named, &[&kai], NOW + 2 * MINUTE);
        let entry = json!({"subject_type":"member","subject_id":june,"level":"front"});
        w.body(named, "add", json!({"entry":entry}), NOW + 3 * MINUTE);
        w.announce(&june, json!("everyone"), NOW + 4 * MINUTE);
        notifier::process_due(&w.c, NOW + 60 * MINUTE).unwrap();
        assert_eq!(w.view(), ["Kai"], "named {named}");
    }
}

/// Review finding 4: June's state goes with June; it isn't a state change that holds Kai back.
#[test]
fn hiding_someone_with_a_state_keeps_the_others_on_time() {
    let (mut w, kai, june) = slow_world(false);
    w.set_state(&june, state_value("Hi", NOW - 500, false, json!({"mode":"followers"})), NOW - 500);
    w.put(false, &[&kai, &june], NOW);
    let due = pending_reveals(&w)[0].1;
    w.announce(&june, json!("nobody"), NOW + 29 * MINUTE);
    assert_eq!(pending_reveals(&w)[0].1, due);
    notifier::process_due(&w.c, due).unwrap();
    assert_eq!(w.view(), ["Kai"]);
}

/// Turning a name into “Someone” is a narrowing: the waiting reveal keeps its time.
#[test]
fn blurring_a_name_keeps_the_waiting_reveals_time() {
    let (mut w, kai, june) = slow_world(false);
    let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
    let ceiling = json!({"delay":{"min_s":1800,"max_s":1800},"levels":["front"],"time":{"mode":"exact"},
                         "hidden_subjects":"someone"});
    w.push("follow.set_ceiling", &follow, json!({"ceiling":ceiling}), NOW - 1000);
    w.put(false, &[&kai, &june], NOW);
    let due = pending_reveals(&w)[0].1;
    w.announce(&june, json!("nobody"), NOW + 20 * MINUTE);
    assert_eq!(pending_reveals(&w)[0].1, due);
    notifier::process_due(&w.c, due).unwrap();
    assert_eq!((w.view(), w.since()), (vec!["Kai".to_string(), "Someone".to_string()], NOW));
    assert_eq!(w.inbox(), ["Kai & Someone are fronting"], "as if June had been hidden from the start");
}

impl World {
    /// The friend's own rules: 30 minutes, exact times, and whatever `more` says.
    fn rules(&mut self, more: Value, at: i64) {
        let follow: String = self.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
        let mut ceiling = json!({"delay":{"min_s":1800,"max_s":1800},"levels":["front"],"time":{"mode":"exact"}});
        ceiling.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        self.push("follow.set_ceiling", &follow, json!({"ceiling":ceiling}), at);
    }
}

/// When a switch at 12:00 ([`NOW`]) is due under [`slow_world`]'s rules.
const FIRST: i64 = NOW + SETTLE + 30 * MINUTE;

/// Round 3, finding 1: a status made private while its switch waits is never shown, and holds
/// nothing back. Shared again in time, it is there as planned.
#[test]
fn a_status_made_private_while_it_waits_is_never_shown() {
    for named in [false, true] {
        for stacking in ["sequence", "collapse"] {
            for again in [false, true] {
                let (mut w, kai, _) = slow_world(named);
                w.rules(json!({"stacking":stacking}), NOW - 1500);
                let close = new_id(1, [31; 10]);
                w.push("bucket.set", &close, json!({"name":"b","ceiling":{}}), NOW - 1400);
                let friend = w.friend.clone();
                w.push("bucket.assign", &close, json!({"follower_account_id":friend}), NOW - 1300);
                let close_only = json!({"mode":"buckets","bucket_ids":[close]});
                w.set_state(&kai, state_value("Hi", NOW - 1000, false, close_only), NOW - 1000);
                w.put(named, &[&kai], NOW);
                if again {
                    w.push("bucket.unassign", &close, json!({"follower_account_id":friend}), NOW + 5 * MINUTE);
                    w.push("bucket.assign", &close, json!({"follower_account_id":friend}), NOW + 6 * MINUTE);
                } else {
                    let private = state_value("Hi", NOW + 5 * MINUTE, false, json!({"mode":"private"}));
                    w.set_state(&kai, private, NOW + 5 * MINUTE);
                }
                notifier::process_due(&w.c, FIRST).unwrap();
                let shared = if again { json!({"tags":["tired"],"note":"Hi"}) } else { Value::Null };
                assert_eq!(w.states(), kai_with(shared), "named {named} {stacking} again {again}");
                assert_eq!(w.inbox(), ["Kai is fronting"]);
            }
        }
    }
}

/// Round 3, finding 2: what a friend wants to be alerted about never shortens June's extra hour,
/// whether it was there at the switch or added while it waits.
#[test]
fn a_friends_alert_filter_does_not_shorten_the_owners_extra_delay() {
    for named in [false, true] {
        for later in [false, true] {
            let (mut w, kai, june) = slow_world(named);
            let only = json!({"subjects":{"mode":"only","ids":[kai]}}).to_string();
            assert!(serde_json::from_str::<chorus_core::notify::Prefs>(&only).is_ok());
            w.c.execute("UPDATE follow SET prefs = ?1", [&only]).unwrap();
            let hour = json!({"notify_policy":{"announce":"everyone","extra_delay_range":{"min_s":3600,"max_s":3600}}});
            if !later {
                w.push("member.set", &june, hour.clone(), NOW - 1000);
            }
            w.put(named, &[&kai, &june], NOW);
            if later {
                w.push("member.set", &june, hour, NOW + 5 * MINUTE);
            }
            notifier::process_due(&w.c, FIRST).unwrap();
            assert!(w.view().is_empty() && w.inbox().is_empty(), "named {named} later {later}");
            notifier::process_due(&w.c, FIRST + HOUR - 1).unwrap();
            assert!(w.view().is_empty());
            notifier::process_due(&w.c, FIRST + HOUR).unwrap();
            assert_eq!((w.view().len(), w.inbox()), (2, vec!["Kai is fronting".to_string()]));
        }
    }
}

/// Round 3, finding 3: whoever was deleted or archived while the switch waited isn't in it, in the
/// view or the alert, and a deleted tag isn't in a status that waits.
#[test]
fn a_deleted_or_archived_member_is_not_revealed() {
    for named in [false, true] {
        for kind in ["member.delete", "member.archive"] {
            for hidden_between in [false, true] {
                let (mut w, kai, june) = slow_world(named);
                w.put(named, &[&kai, &june], NOW);
                if hidden_between {
                    w.announce(&june, json!("nobody"), NOW + 5 * MINUTE);
                }
                w.push(kind, &june, json!({}), NOW + 10 * MINUTE);
                if hidden_between {
                    w.announce(&june, json!("everyone"), NOW + 15 * MINUTE);
                }
                notifier::process_due(&w.c, FIRST).unwrap();
                assert_eq!(w.view(), ["Kai"], "named {named} {kind} {hidden_between}");
                assert_eq!(w.inbox(), ["Kai is fronting"]);
            }
        }
        let (mut w, kai, _) = slow_world(named);
        let tag = new_id(1, [61; 10]);
        w.push("state.create", &tag, json!({"name":"Foggy"}), NOW - 1200);
        let status = json!({"tags":["tired", format!("state:{tag}")],"note":"Hi","at":NOW - 1000,
                            "clear_on_leave":false,"audience":{"mode":"followers"}});
        w.set_state(&kai, status, NOW - 1000);
        w.put(named, &[&kai], NOW);
        assert!(pending_for(&w, &w.friend)[0].2.contains("Foggy"));
        w.push("state.delete", &tag, json!({}), NOW + 5 * MINUTE);
        notifier::process_due(&w.c, FIRST).unwrap();
        assert_eq!(w.states(), kai_with(json!({"tags":["tired"],"note":"Hi"})), "named {named}");
    }
}

/// Round 3, finding 4: with alerts one by one, coming back to who the friend already sees is a
/// switch like any other.
#[test]
fn a_sequence_tells_a_short_switch_and_the_return() {
    for named in [false, true] {
        let (mut w, kai, june) = slow_world(named);
        w.rules(json!({"stacking":"sequence"}), NOW - 1500);
        w.put(named, &[&kai], NOW - 100 * MINUTE);
        notifier::process_due(&w.c, NOW - 1).unwrap();
        w.put(named, &[&june], NOW);
        w.put(named, &[&kai], NOW + 5 * MINUTE);
        notifier::process_due(&w.c, FIRST).unwrap();
        assert_eq!((w.view(), w.since()), (vec!["June".to_string()], NOW), "named {named}");
        notifier::process_due(&w.c, FIRST + 5 * MINUTE).unwrap();
        assert_eq!((w.view(), w.since()), (vec!["Kai".to_string()], NOW + 5 * MINUTE));
        assert_eq!(w.inbox(), ["Kai is fronting", "June is fronting", "Kai is fronting"]);
    }
}

/// Round 3, finding 5: a reveal queued by the build before this one comes back too, as it was.
#[test]
fn an_undo_gives_back_a_reveal_queued_before_the_upgrade() {
    for named in [false, true] {
        let (mut w, kai, june) = slow_world(named);
        w.put(named, &[&kai], NOW);
        let follow: String = w.c.query_row("SELECT id FROM follow", [], |r| r.get(0)).unwrap();
        // the payload as f2e11422 wrote it
        let old = json!({
            "target_account_id": w.sys, "follow_id": follow,
            "view": [{"t":"subject","subject_type":"member","subject_id":kai,"level":"front","is_primary":false}],
            "names": {&kai: ["Kai", "#C0694E", null]},
            "diff_arrived": [{"t":"subject","subject_type":"member","subject_id":kai,"level":"front","is_primary":false}],
            "diff_left": [], "occurred_at": NOW, "tz_offset_min": 0, "notify": "default",
            "draws": {"delay":1,"extra":2,"late":3,"jitter":4}, "state": "pending", "text": null,
            "displayed": null, "front_id": "", "front_name": null, "layer_names": {}
        });
        w.c.execute("UPDATE notification SET payload = ?1 WHERE kind = 'switch'", [old.to_string()]).unwrap();
        let before = pending_for(&w, &w.friend);
        let oops = w.put(named, &[&june], NOW + 5 * MINUTE);
        w.body(named, "retract", json!({"target_op_id":oops}), NOW + 5 * MINUTE + 5000);
        let back: Vec<_> = pending_for(&w, &w.friend).into_iter().map(|(id, due, _)| (id, due)).collect();
        assert_eq!(back, [(before[0].0.clone(), FIRST)], "named {named}");
        notifier::process_due(&w.c, FIRST).unwrap();
        assert_eq!((w.view(), w.since()), (vec!["Kai".to_string()], NOW));
        assert_eq!(w.inbox(), ["Kai is fronting"]);
    }
}

/// Round 3, finding 6: taking a front's grant away ends what waited there for good, and what that
/// had replaced. Granting it again starts from the next switch.
#[test]
fn an_undo_does_not_reach_past_a_revoked_grant() {
    let (mut w, kai, june) = named_world(&[WORK], &["front"]);
    let grant = |w: &mut World, fronts: &[&str], at| w.rules(json!({"fronts":fronts}), at);
    grant(&mut w, &[WORK], NOW - 1000);
    w.change(WORK, &[(&kai, "front")], NOW);
    let oops = {
        let entries = json!([{"subject_type":"member","subject_id":june,"layer_id":"front"}]);
        w.push("front.change", WORK, json!({"action":"switch","entries":entries}), NOW + 5 * MINUTE).id
    };
    grant(&mut w, &[], NOW + 6 * MINUTE);
    grant(&mut w, &[WORK], NOW + 7 * MINUTE);
    w.push("front.change", WORK, json!({"action":"retract","target_op_id":oops}), NOW + 8 * MINUTE);
    notifier::process_due(&w.c, FIRST).unwrap();
    notifier::process_due(&w.c, NOW + 120 * MINUTE).unwrap();
    assert!(w.inbox().is_empty(), "{:?}", w.inbox());
    let v = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap();
    assert!(!v.to_string().contains("Kai"), "{v}");
}

/// Two mistakes, both revealed: undone in either order, the friend is back to who they knew.
#[test]
fn two_revealed_mistakes_undone_in_either_order_lead_back() {
    for named in [false, true] {
        for flip in [false, true] {
            let (mut w, kai, june) = slow_world(named);
            let rin = w.member("Rin", json!({"announce":"everyone"}));
            w.put(named, &[&kai], NOW);
            notifier::process_due(&w.c, FIRST).unwrap();
            let mut oops = Vec::new();
            for (i, who) in [&june, &rin].into_iter().enumerate() {
                let at = NOW + (i as i64 + 1) * 60 * MINUTE;
                oops.push(w.put(named, &[who], at));
                notifier::process_due(&w.c, at + SETTLE + 30 * MINUTE).unwrap();
            }
            assert_eq!(w.view(), ["Rin"]);
            if !flip {
                oops.reverse();
            }
            let at = NOW + 200 * MINUTE;
            for (i, id) in oops.iter().enumerate() {
                w.body(named, "retract", json!({"target_op_id": id}), at + i as i64);
            }
            notifier::process_due(&w.c, at + SETTLE + 31 * MINUTE).unwrap();
            assert_eq!((w.view(), w.inbox().len()), (vec!["Kai".to_string()], 3), "named {named} flip {flip}");
        }
    }
}

/// A layer taken out of a front's own notification selection is out of what waits there too, named
/// or "someone", at the first tick; with nothing waiting it goes as before, after the delay.
#[test]
fn a_layer_no_longer_selected_is_not_revealed() {
    for granted in [false, true] {
        for hidden in [false, true] {
            let (mut w, kai, _) = named_world(&[WORK], &["front"]);
            w.rules(json!({"fronts":[WORK],"stacking":"sequence","hidden_subjects":"someone"}), NOW - 1500);
            if hidden {
                w.announce(&kai, json!("nobody"), NOW - 1000);
            }
            let front = if granted { WORK.to_string() } else { w.sys.clone() };
            let entries = |w: &World| {
                let v = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap();
                if granted { v["fronts"][0]["entries"].clone() } else { v["entries"].clone() }
            };
            let none = |v: &Value| v.as_array().is_none_or(Vec::is_empty);
            w.change(&front, &[(&kai, "front")], NOW);
            w.push("front.define", &front, json!({"notification_layers":[]}), NOW + 5 * MINUTE);
            notifier::process_due(&w.c, FIRST).unwrap();
            assert!(none(&entries(&w)), "granted {granted} hidden {hidden}: {}", entries(&w));
            notifier::process_due(&w.c, FIRST + 10 * MINUTE).unwrap();
            assert!(none(&entries(&w)) && w.inbox().is_empty() && w.logged() == 0);

            w.push("front.define", &front, json!({"notification_layers":["front"]}), NOW + 60 * MINUTE);
            notifier::process_due(&w.c, NOW + 91 * MINUTE).unwrap();
            assert!(!none(&entries(&w)), "granted {granted} hidden {hidden}: selected again");
            w.push("front.define", &front, json!({"notification_layers":[]}), NOW + 100 * MINUTE);
            notifier::process_due(&w.c, NOW + 130 * MINUTE).unwrap();
            assert!(!none(&entries(&w)), "gone before the delay");
            notifier::process_due(&w.c, NOW + 131 * MINUTE).unwrap();
            assert!(none(&entries(&w)), "granted {granted} hidden {hidden}: still shown");
        }
    }
}

/// The build before D-531 left out the extra delay of someone the friend wants no alerts about.
/// The pass at server start puts such a row right before the worker looks at it, and only once.
#[test]
fn rows_from_an_older_build_get_the_owners_whole_delay_at_start() {
    for named in [false, true] {
        for stacking in ["sequence", "collapse"] {
            let (mut w, kai, june) = slow_world(named);
            w.rules(json!({"stacking":stacking}), NOW - 1500);
            w.c.execute("UPDATE follow SET prefs = ?1", [json!({"subjects":{"mode":"only","ids":[kai]}}).to_string()])
                .unwrap();
            let hour = json!({"notify_policy":{"announce":"everyone","extra_delay_range":{"min_s":3600,"max_s":3600}}});
            w.push("member.set", &june, hour, NOW - 1000);
            w.put(named, &[&kai, &june], NOW);
            w.c.execute(
                "UPDATE notification SET due_at = ?1, payload = json_remove(payload, '$.cause', '$.before', '$.base')",
                [FIRST],
            )
            .unwrap();
            let old = pending_for(&w, &w.friend);
            assert!(Worker::default().pass(&w.c, NOW + 10 * MINUTE).failed.is_none());
            let new = pending_for(&w, &w.friend);
            assert_eq!((&new[0].0, new[0].1), (&old[0].0, FIRST + HOUR), "named {named} {stacking}");
            let draws = |row: &str| serde_json::from_str::<Value>(row).unwrap()["draws"].clone();
            assert_eq!(draws(&new[0].2), draws(&old[0].2));
            assert!(Worker::default().pass(&w.c, NOW + 20 * MINUTE).failed.is_none());
            assert_eq!(pending_for(&w, &w.friend), new);
            notifier::process_due(&w.c, FIRST + HOUR - 1).unwrap();
            assert!(w.view().is_empty() && w.logged() == 0);
            notifier::process_due(&w.c, FIRST + HOUR).unwrap();
            assert_eq!((w.view().len(), w.since()), (2, NOW));
            assert_eq!(w.inbox(), ["Kai is fronting"]);
        }
    }
}

/// The switch that put Kai in front is undone, and Kai is archived or deleted, in either order: the
/// friend goes back to who they knew before, or to nobody, once: after the delay from the undo, with no
/// alert and nothing that says why.
#[test]
fn an_undo_takes_away_someone_archived_or_deleted_in_either_order() {
    let mut cases = Vec::new();
    for named in [false, true] {
        for gone in ["member.archive", "member.delete"] {
            for blurred in [false, true] {
                for june_before in [false, true] {
                    cases.push((named, gone, blurred, june_before));
                }
            }
        }
    }
    for case in cases {
        let (named, gone, blurred, june_before) = case;
        let run = |gone_first: bool| {
            let (mut w, kai, june) = slow_world(named);
            if blurred {
                w.rules(json!({"hidden_subjects":"someone"}), NOW - 1500);
                w.announce(&kai, json!("nobody"), NOW - 1400);
            }
            if june_before {
                w.put(named, &[&june], NOW - 100 * MINUTE);
                notifier::process_due(&w.c, NOW - 1).unwrap();
            }
            let switch = w.put(named, &[&kai], NOW);
            notifier::process_due(&w.c, FIRST).unwrap();
            let shown = if blurred { "Someone" } else { "Kai" };
            assert_eq!(w.view(), [shown], "{case:?}: precondition");
            let (inbox, undo) = (w.inbox(), NOW + 2 * HOUR);
            if gone_first {
                w.push(gone, &kai, json!({}), undo - MINUTE);
            }
            w.body(named, "retract", json!({"target_op_id":switch}), undo);
            if !gone_first {
                w.push(gone, &kai, json!({}), undo + MINUTE);
            }
            let due = undo + SETTLE + 30 * MINUTE;
            notifier::process_due(&w.c, due - 1).unwrap();
            assert_eq!(w.view(), [shown], "{case:?} gone first {gone_first}: not before the delay");
            notifier::process_due(&w.c, due).unwrap();
            let left: &[&str] = if june_before { &["June"] } else { &[] };
            assert_eq!(w.view(), left, "{case:?} gone first {gone_first}");
            assert_eq!(w.inbox(), inbox, "{case:?} gone first {gone_first}: no alert");
            assert!(pending_for(&w, &w.friend).is_empty(), "{case:?}");
            let view = notifier::follower_view(&w.c, &w.friend, &w.sys).unwrap().unwrap().to_string();
            assert!(!view.contains("archiv") && !view.contains("delet"), "{view}");
            view
        };
        // the ids are the clock's and the worlds' own; the rest is the same whichever came first
        let ids = |v: String| v.split('"').filter(|s| !s.starts_with("01")).collect::<Vec<_>>().join("\"");
        assert_eq!(ids(run(true)), ids(run(false)), "{case:?}");
    }
}

/// One old reveal can't be read (damaged, or written by a newer build): an undo passes it over, as the
/// delivery does, and works for the others.
#[test]
fn an_undo_passes_over_a_reveal_it_cannot_read() {
    for named in [false, true] {
        let (mut w, kai, june) = slow_world(named);
        w.put(named, &[&june], NOW - 100 * MINUTE);
        notifier::process_due(&w.c, NOW - 1).unwrap();
        let switch = w.put(named, &[&kai], NOW);
        notifier::process_due(&w.c, FIRST).unwrap();
        assert_eq!(w.view(), ["Kai"], "precondition");
        let newer = "UPDATE notification SET payload = json_set(payload, '$.state', 'of a newer build')
                     WHERE payload LIKE ?1 AND payload NOT LIKE ?2";
        let of = |m: &str| format!("%{m}%");
        assert_eq!(w.c.execute(newer, [of(&june), of(&kai)]).unwrap(), 1);
        w.body(named, "retract", json!({"target_op_id":switch}), NOW + 2 * HOUR);
        notifier::process_due(&w.c, NOW + 9 * HOUR).unwrap();
        assert_eq!(w.view(), ["June"], "named {named}");
    }
}

/// Kai is archived or deleted but still in front, and a mistake from before is undone: nobody left, so
/// the undo changes nothing for the friend. The same when Kai was hidden first, and is "someone" to them
/// by the rules of now.
#[test]
fn an_undo_elsewhere_leaves_someone_archived_who_is_still_in_front() {
    let cases = [false, true].map(|named| [false, true].map(|hidden| (named, hidden)));
    for (named, hidden) in cases.into_iter().flatten() {
        for gone in ["member.archive", "member.delete"] {
            let (mut w, kai, june) = slow_world(named);
            if hidden {
                w.rules(json!({"hidden_subjects":"someone"}), NOW - 1500);
            }
            let old = w.put(named, &[&june], NOW - 100 * MINUTE);
            notifier::process_due(&w.c, NOW - 1).unwrap();
            w.put(named, &[&kai], NOW);
            notifier::process_due(&w.c, FIRST).unwrap();
            assert_eq!(w.view(), ["Kai"], "precondition");
            if hidden {
                w.announce(&kai, json!("nobody"), NOW + HOUR - MINUTE);
            }
            w.push(gone, &kai, json!({}), NOW + HOUR);
            w.body(named, "retract", json!({"target_op_id":old}), NOW + 2 * HOUR);
            let at = format!("named {named} hidden {hidden} {gone}");
            assert!(pending_for(&w, &w.friend).is_empty(), "{at}: nothing to tell");
            notifier::process_due(&w.c, NOW + 9 * HOUR).unwrap();
            assert_eq!(w.view(), ["Kai"], "{at}");
        }
    }
}

/// Kai, archived or deleted, goes back to a layer the friend can't see when a mistake is undone: they are gone
/// from the friend's view, as they would be had nobody been archived.
#[test]
fn an_undo_that_moves_someone_archived_to_a_hidden_layer_takes_them_away() {
    for named in [false, true] {
        for gone in [None, Some("member.archive"), Some("member.delete")] {
            let (mut w, kai, june) = slow_world(named);
            let entry = |m: &str, level: &str| json!({"subject_type":"member","subject_id":m,"level":level});
            let before = json!({"entries": [entry(&kai, "cocon"), entry(&june, "front")]});
            w.body(named, "switch", before, NOW);
            notifier::process_due(&w.c, FIRST).unwrap();
            assert_eq!(w.view(), ["June"], "precondition: the friend sees the front layer only");
            let mistake = json!({"entries": [entry(&kai, "front"), entry(&june, "front")]});
            let mistake = w.body(named, "switch", mistake, NOW + HOUR);
            notifier::process_due(&w.c, FIRST + HOUR).unwrap();
            assert_eq!(w.view().len(), 2, "precondition");
            if let Some(gone) = gone {
                w.push(gone, &kai, json!({}), NOW + 2 * HOUR);
            }
            w.body(named, "retract", json!({"target_op_id":mistake}), NOW + 3 * HOUR);
            notifier::process_due(&w.c, FIRST + 3 * HOUR - 1).unwrap();
            assert_eq!(w.view().len(), 2, "named {named} {gone:?}: after the usual delay");
            notifier::process_due(&w.c, FIRST + 3 * HOUR).unwrap();
            assert_eq!(w.view(), ["June"], "named {named} {gone:?}");
        }
    }
}

impl World {
    /// Held review on, from before what the test does next. `waiting`: one older switch is held and stays so,
    /// and what followers may see leaves it out from then on.
    fn held_review(&mut self, named: bool, waiting: bool) {
        use chorus_core::sync::{CAP_IDENT2, CAP_IDENT3, CAP_IDENT4};
        self.caps = [CAP_IDENT2, CAP_IDENT3, CAP_IDENT4].map(String::from).to_vec();
        let on = json!({"device": "", "key": chorus_core::identity::held::HOLDS_ON, "value": true});
        self.push_v("phone", ("pref.set", 1), None, on, NOW - 1_400);
        if waiting {
            let [old, a, b] = ["Old", "Ash", "Bee"].map(|name| self.member(name, json!({"announce": "everyone"})));
            let payload = json!({
                "effective_at": NOW - 9_000, "scope": "partial",
                "entries": [{"id": "e1", "from": [old], "to": [a, b], "mode": "recreated", "past": "heirs"}],
            });
            self.push_v("phone", ("remap.create", 1), Some(&new_id(4, [250; 10])), payload, NOW - 1_300);
            let held = self.put(named, &[&old], NOW - 1_200);
            let ledger = chorus_server::held::load_ledger(&self.c, &self.sys).unwrap().unwrap();
            assert!(ledger.pub_with_unproven.out.contains(&held), "precondition: it is held");
        }
    }

    /// Lets the worker run every half a minute until `to`; what the friend sees each time it changes.
    fn runs(&self, from: i64, to: i64, seen: &mut Vec<(i64, String)>) {
        for t in (from..to).step_by(30_000) {
            notifier::process_due(&self.c, t).unwrap();
            let now = self.all_for_friend_shown();
            if seen.last().is_none_or(|(_, was)| *was != now) {
                seen.push((t, now));
            }
        }
    }
}

/// Somebody who was shown and leaves while another reveal waits stays in view for the whole delay of their
/// leaving, however they left, with held review on as without it, and whether or not it holds something.
#[test]
fn held_review_shows_a_leave_no_sooner() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Leaves {
        Switch,
        Undo,
        PlanTrash,
        Amend,
        Late,
    }
    use Leaves::*;
    const DELAYED: i64 = SETTLE + 1_800_000;
    for how in [Switch, Undo, PlanTrash, Amend, Late] {
        for (stacking, named) in [("collapse", false), ("collapse", true), ("sequence", false), ("sequence", true)] {
            // `None`: held review is off; otherwise whether something else is held
            for held in [None, Some(false), Some(true)] {
                if (how, held) == (PlanTrash, None) {
                    continue;
                }
                let at = format!("{how:?} {stacking} named={named} {held:?}");
                let _g = chorus_server::held::set_ident3_for_test(held.is_some());
                let (mut w, kai, june) = slow_world(named);
                w.rules(json!({"stacking": stacking}), NOW - 1_500);
                if let Some(waiting) = held {
                    w.held_review(named, waiting);
                }
                let first = w.put(named, &[&june], NOW);
                notifier::process_due(&w.c, NOW + HOUR).unwrap();
                assert_eq!(w.view(), ["June"], "{at}");
                // Kai comes in beside her; while that waits, June leaves
                let came = NOW + 2 * HOUR;
                let entry = json!({"subject_type": "member", "subject_id": kai, "level": "front"});
                let both = match how {
                    Amend => w.put(named, &[&june, &kai], came),
                    _ => w.body(named, "add", json!({"entry": entry}), came),
                };
                let left = came + 29 * MINUTE;
                let mut due = left + DELAYED;
                match how {
                    Switch => drop(w.put(named, &[&kai], left)),
                    Undo => drop(w.body(named, "retract", json!({"target_op_id": first}), left)),
                    Amend => {
                        drop(w.body(named, "amend", json!({"target_op_id": both, "entries": [entry]}), left));
                    }
                    PlanTrash => {
                        let heir = w.member("Heir", json!({"announce": "everyone"}));
                        let gone = w.member("Gone", json!({"announce": "everyone"}));
                        let payload = json!({
                            "effective_at": left, "scope": "partial", "plan": {"edits": [], "trash": [first]},
                            "entries": [{"id": "e1", "from": [gone], "to": [heir], "mode": "recreated", "past": "heirs"}],
                        });
                        w.push_v("phone", ("remap.create", 2), Some(&new_id(4, [1; 10])), payload, left);
                    }
                    Late => {
                        // she left before Kai came, on a tablet that was offline: from then on, as ever
                        let then = came - 10 * MINUTE;
                        // (with `collapse` in the one reveal that shows Kai too: no sooner than his, D-549)
                        due = came + DELAYED + if stacking == "sequence" { 1000 } else { 0 };
                        let gone = json!({"subject_type": "member", "subject_id": june});
                        let o = w.body_op(named, "remove", gone, then);
                        w.accept_from("tablet", o, came + MINUTE);
                    }
                }
                for t in (came + MINUTE..due).step_by(15_000) {
                    notifier::process_due(&w.c, t).unwrap();
                    assert!(w.view().contains(&"June".into()), "{at}: gone {} s early", (due - t) / 1000);
                }
                notifier::process_due(&w.c, due).unwrap();
                assert!(!w.view().contains(&"June".into()), "{at}: {:?}", w.view());
                assert!(how == Late || w.view() == ["Kai"], "{at}: {:?}", w.view());
            }
        }
    }
}

/// With `sequence`, somebody who came and went again before either was told is shown with the switch that
/// brought them in, and leaves with the one that took them out; also while something else is held.
#[test]
fn held_review_shows_who_came_and_went_in_order() {
    for named in [false, true] {
        for waiting in [false, true] {
            let _g = chorus_server::held::enable_ident3_for_test();
            let (mut w, kai, june) = slow_world(named);
            w.rules(json!({"stacking": "sequence"}), NOW - 1_500);
            w.held_review(named, waiting);
            let came = w.put(named, &[&june, &kai], NOW);
            w.put(named, &[&kai], NOW + 5 * MINUTE);
            // its time is corrected: it is still the switch that she came with
            let later = json!({"target_op_id": came, "occurred_at": NOW + MINUTE});
            w.body(named, "amend", later, NOW + 6 * MINUTE);
            notifier::process_due(&w.c, FIRST).unwrap();
            let mut both = w.view();
            both.sort();
            assert_eq!(both, ["June", "Kai"], "named {named} waiting {waiting}");
            notifier::process_due(&w.c, FIRST + 5 * MINUTE).unwrap();
            assert_eq!(w.view(), ["Kai"], "named {named} waiting {waiting}");
        }
    }
}

/// D-549: Rin is known to be in front. `newer` happens at the time returned; five minutes later an offline tablet
/// sends `older`, from 28 minutes before it. Each is an action, who it is about, and the alert it asks for. The
/// friend hears of leaves too.
type Told<'a> = (&'a str, &'a str, &'a str);

fn late_older(named: bool, mut rules: Value, newer: Told, older: Told) -> (World, i64, [String; 2]) {
    let (mut w, kai, june) = slow_world(named);
    let rin = w.member("Rin", json!({"announce": "everyone"}));
    rules["announce_leaving"] = json!(true);
    w.rules(rules, NOW - 1_500);
    w.c.execute("UPDATE follow SET prefs = json_set(prefs, '$.switch_outs', json('true'))", []).unwrap();
    w.put(named, &[&june, &rin], NOW);
    notifier::process_due(&w.c, NOW + HOUR).unwrap();
    let came = NOW + 2 * HOUR;
    let mut op = |(action, who, notify): Told, at| {
        let id = [("Kai", &kai), ("June", &june), ("Rin", &rin)].into_iter().find(|(name, _)| *name == who).unwrap().1;
        let mut payload = match action {
            "add" => json!({"entry": {"subject_type": "member", "subject_id": id, "level": "front"}}),
            _ => json!({"subject_type": "member", "subject_id": id}),
        };
        payload["notify"] = json!(notify);
        w.body_op(named, action, payload, at)
    };
    let (n, o) = (op(newer, came), op(older, came - 28 * MINUTE));
    let ids = [n.id.clone(), o.id.clone()];
    w.accept(n, came);
    w.accept_from("tablet", o, came + 5 * MINUTE);
    (w, came, ids)
}

const KAI_CAME: Told = ("add", "Kai", "default");
const RIN_LEFT: Told = ("remove", "Rin", "default");

/// D-549. Kai came at two and waits for the usual half hour. At five past two an offline tablet sends that Rin had
/// left before that. With `collapse` the reveal of that older change takes the place of Kai's, with Kai in it: it
/// is due when Kai's was, says when Kai came, and alerts as Kai's would have. A leave waits as an arrival does.
#[test]
fn a_late_older_change_shows_nobody_newer_too_soon() {
    for named in [false, true] {
        for (stacking, newer) in
            [("sequence", KAI_CAME), ("collapse", KAI_CAME), ("collapse", ("remove", "June", "default"))]
        {
            let (w, came, _) = late_older(named, json!({"stacking": stacking}), newer, RIN_LEFT);
            let due = came + SETTLE + 30 * MINUTE;
            let known = |w: &World| w.view().contains(&newer.1.to_string()) == (newer.0 == "remove");
            assert!(known(&w));
            for at in (5..31).map(|m| came + m * MINUTE).filter(|at| *at < due).chain([due - 1]) {
                notifier::process_due(&w.c, at).unwrap();
                assert!(known(&w), "named {named} {stacking} {newer:?}: after {} s", (at - came) / 1000);
            }
            if stacking == "collapse" {
                notifier::process_due(&w.c, due).unwrap();
                let (view, text): (&[&str], _) = match newer.0 {
                    "add" => (&["June", "Kai"], "Kai is fronting · Rin left"),
                    _ => (&[], "June & Rin left"),
                };
                assert_eq!(w.sorted_view(), view, "named {named} {newer:?}");
                assert_eq!(w.since(), came, "named {named} {newer:?}");
                assert_eq!((w.inbox().len(), w.inbox()[0].as_str()), (2, text), "named {named} {newer:?}");
            }
        }
    }
}

/// D-549: `now` on the older change does not bring the newer one forward. On the newer one it still tells at once,
/// by the owner's choice, whatever older change arrives before it is told.
#[test]
fn now_on_a_late_older_change_brings_no_newer_one_forward() {
    let rules = json!({"stacking": "collapse", "allow_now": true});
    for named in [false, true] {
        let (w, came, _) = late_older(named, rules.clone(), KAI_CAME, ("remove", "Rin", "now"));
        let due = came + SETTLE + 30 * MINUTE;
        assert_eq!(pending_reveals(&w).iter().map(|(_, at)| *at).collect::<Vec<_>>(), [due], "named {named}");
        // …and a newer change sent with it takes the place of all that waits
        let (mut w, came, _) = late_older(named, rules.clone(), KAI_CAME, RIN_LEFT);
        let june = json!({"subject_type": "member", "subject_id": w.id_of("June"), "notify": "now"});
        let at = came + 6 * MINUTE;
        w.body(named, "remove", june, at);
        notifier::process_due(&w.c, at + SETTLE).unwrap();
        assert_eq!((w.view(), w.since()), (vec!["Kai".to_string()], at), "named {named}");
    }
}

/// D-549: the reveal alerts as the newest change in it asked: a silent newer one gives none, and a silent older one
/// takes none away. A silent correction that waits is no change with an alert or a time of its own.
#[test]
fn a_late_older_change_keeps_the_newer_ones_alert() {
    let rules = json!({"stacking": "collapse"});
    let end = SETTLE + 30 * MINUTE;
    for named in [false, true] {
        for (newer, older, alerts) in [("silent", "default", 1), ("default", "silent", 2), ("silent", "silent", 1)] {
            let (w, came, _) = late_older(named, rules.clone(), ("add", "Kai", newer), ("remove", "Rin", older));
            notifier::process_due(&w.c, came + end).unwrap();
            assert_eq!((w.since(), w.inbox().len()), (came, alerts), "named {named}: {newer} then {older}");
        }
        // Kai was a mistake already shown; its quiet correction waits when June's older leave arrives
        let (mut w, came, [kai, _]) = late_older(named, rules.clone(), KAI_CAME, RIN_LEFT);
        notifier::process_due(&w.c, came + end).unwrap();
        let undone = came + 2 * HOUR;
        w.body(named, "retract", json!({"target_op_id": kai}), undone);
        let june = json!({"subject_type": "member", "subject_id": w.id_of("June")});
        let left = came + HOUR;
        let o = w.body_op(named, "remove", june, left);
        w.accept_from("tablet", o, undone + MINUTE);
        notifier::process_due(&w.c, undone + end - 1).unwrap();
        assert_eq!(w.sorted_view(), ["June", "Kai"], "named {named}");
        notifier::process_due(&w.c, undone + end).unwrap();
        assert_eq!((w.view().len(), w.since(), w.inbox().len()), (0, left, 3), "named {named}");
    }
}

/// D-549: another older change, and a longer delay set meanwhile, keep the limit; an undo of the older change
/// gives the newer one's reveal back exactly as it was, and one of the newer leaves the older its own time.
#[test]
fn a_late_older_change_keeps_the_limit_through_what_follows() {
    let rules = json!({"stacking": "collapse"});
    for named in [false, true] {
        let world = || late_older(named, rules.clone(), KAI_CAME, RIN_LEFT);
        let due = |w: &World| pending_reveals(w).iter().map(|(_, at)| *at).collect::<Vec<_>>();
        let (mut w, came, [kai, rin]) = world();
        let end = came + SETTLE + 30 * MINUTE;
        let one = pending_for(&w, &w.friend);
        let june = json!({"subject_type": "member", "subject_id": w.id_of("June")});
        let o = w.body_op(named, "remove", june, came - 27 * MINUTE);
        let again = w.accept_from("tablet", o, came + 6 * MINUTE).id;
        assert_eq!(due(&w), [end], "named {named}: another older change");
        w.body(named, "retract", json!({"target_op_id": again}), came + 7 * MINUTE);
        assert_eq!(pending_for(&w, &w.friend), one, "named {named}");
        w.body(named, "retract", json!({"target_op_id": rin}), came + 8 * MINUTE);
        let back = pending_for(&w, &w.friend);
        assert!(back.len() == 1 && back[0].1 == end && !back[0].2.contains("carries"), "named {named}: {back:?}");
        notifier::process_due(&w.c, end).unwrap();
        assert_eq!(w.sorted_view(), ["June", "Kai", "Rin"], "named {named}");
        assert_eq!(w.since(), came, "named {named}");
        assert_eq!(w.inbox()[0], "Kai is fronting");

        // the newer one undone: what is left is Rin's, and says when Rin left
        let (mut w, _, _) = world();
        w.body(named, "retract", json!({"target_op_id": kai}), came + 7 * MINUTE);
        assert_eq!(due(&w), [end], "named {named}: nothing brings a reveal forward");
        notifier::process_due(&w.c, end).unwrap();
        assert_eq!((w.view(), w.since()), (vec!["June".to_string()], came - 28 * MINUTE), "named {named}");
        assert_eq!(w.inbox()[0], "Rin left");

        // a longer delay counts from when Kai came
        let (mut w, _, _) = world();
        w.rules(json!({"stacking": "collapse", "delay": {"min_s": 3600, "max_s": 3600}}), came + 7 * MINUTE);
        assert_eq!(due(&w), [came + SETTLE + HOUR], "named {named}: a longer delay");
        // …and once a reveal was moved for it, neither a shorter one nor another older change brings it back:
        // that change counts from when it was told, now that sharing was edited, and so does a redo of it
        w.rules(json!({"stacking": "collapse"}), came + 8 * MINUTE);
        let june = json!({"subject_type": "member", "subject_id": w.id_of("June")});
        let o = w.body_op(named, "remove", june, came - 27 * MINUTE);
        let o = w.accept_from("tablet", o, came + 9 * MINUTE).id;
        assert_eq!(due(&w), [came + SETTLE + HOUR], "named {named}: a shorter delay");
        w.body(named, "retract", json!({"target_op_id": o}), came + 10 * MINUTE);
        let redo = came + 11 * MINUTE;
        w.body(named, "unretract", json!({"target_op_id": o}), redo);
        assert_eq!(due(&w), [came + SETTLE + HOUR], "named {named}: a redo");
        notifier::process_due(&w.c, came + SETTLE + HOUR).unwrap();
        assert_eq!((w.view(), w.since()), (vec!["Kai".to_string()], redo), "named {named}");
        assert_eq!(w.inbox()[0], "Kai is fronting", "named {named}: as Kai's asked");
    }
}

/// D-549 for a correction that joined the reveal that waits: it takes away somebody shown, or gives somebody back,
/// a whole delay after it was made. A change from before it that syncs later takes that reveal's place, with the
/// correction in it, and brings it no closer, `now` or not. Undone, it gives the reveal back as it was.
#[test]
fn a_late_change_brings_no_correction_forward() {
    let rules = json!({"stacking": "collapse", "allow_now": true});
    for named in [false, true] {
        for (how, notify) in ["undo", "amend", "give back"].into_iter().flat_map(|h| [(h, "default"), (h, "now")]) {
            let at = format!("named {named}: {how}, then {notify}");
            let (mut w, kai, june) = slow_world(named);
            let [rin, lee] = ["Rin", "Lee"].map(|name| w.member(name, json!({"announce": "everyone"})));
            w.rules(rules.clone(), NOW - 1_500);
            let entry = |id: &str| json!({"subject_type": "member", "subject_id": id, "level": "front"});
            w.put(named, &[&june, &rin], NOW);
            let first = match how {
                "undo" => {
                    w.put(named, &[&rin], NOW);
                    w.body(named, "add", json!({"entry": entry(&june)}), NOW + MINUTE)
                }
                "amend" => w.put(named, &[&june, &rin], NOW + MINUTE),
                _ => w.body(named, "remove", json!({"subject_type": "member", "subject_id": june}), NOW + MINUTE),
            };
            notifier::process_due(&w.c, NOW + HOUR).unwrap();
            let gives = how == "give back";
            assert_eq!(w.view().contains(&"June".to_string()), !gives, "precondition: {at}");
            // Kai's arrival waits; then June's part is corrected
            let came = NOW + 2 * HOUR;
            w.body(named, "add", json!({"entry": entry(&kai)}), came);
            let corrected = came + 20 * MINUTE;
            match how {
                "amend" => {
                    w.body(named, "amend", json!({"target_op_id": first, "entries": [entry(&rin)]}), corrected);
                }
                _ => drop(w.body(named, "retract", json!({"target_op_id": first}), corrected)),
            }
            let due = corrected + SETTLE + 30 * MINUTE;
            let one = pending_for(&w, &w.friend);
            assert_eq!(one.iter().map(|r| r.1).collect::<Vec<_>>(), [due], "precondition: {at}");
            // and an offline tablet tells that Lee came two minutes after Kai
            let o = w.body_op(named, "add", json!({"entry": entry(&lee), "notify": notify}), came + 2 * MINUTE);
            let late = w.accept_from("tablet", o, corrected + MINUTE).id;
            assert_eq!(pending_reveals(&w).iter().map(|r| r.1).collect::<Vec<_>>(), [due], "{at}");
            w.body(named, "retract", json!({"target_op_id": late}), corrected + 2 * MINUTE);
            assert_eq!(pending_for(&w, &w.friend), one, "{at}: undone");
            w.body(named, "unretract", json!({"target_op_id": late}), corrected + 3 * MINUTE);
            // (the redo counts from when it was made, unless it asked for `now`)
            let due = if notify == "now" { due } else { due + 3 * MINUTE };
            notifier::process_due(&w.c, due - 1).unwrap();
            assert_eq!(w.view().contains(&"June".to_string()), !gives, "{at}: too soon");
            notifier::process_due(&w.c, due).unwrap();
            let all: &[&str] = if gives { &["June", "Kai", "Lee", "Rin"] } else { &["Kai", "Lee", "Rin"] };
            assert_eq!(w.sorted_view(), all, "{at}");
            let text = if gives { "Kai, June & Lee are fronting" } else { "Kai & Lee are fronting" };
            assert_eq!(w.inbox()[0], text, "{at}");
        }
    }
}

/// D-549 for a redo that waits: it tells its change a whole delay after it was made, however old the change is.
/// A change from before the redo that syncs later brings it no closer, and keeps its own time and alert.
#[test]
fn a_late_change_brings_no_redo_forward() {
    let rules = json!({"stacking": "collapse", "allow_now": true});
    for named in [false, true] {
        for notify in ["default", "now"] {
            let (mut w, kai, june) = slow_world(named);
            let rin = w.member("Rin", json!({"announce": "everyone"}));
            w.rules(rules.clone(), NOW - 1_500);
            let entry = |id: &str| json!({"subject_type": "member", "subject_id": id, "level": "front"});
            w.put(named, &[&rin], NOW);
            let kai_in = w.body(named, "add", json!({"entry": entry(&kai)}), NOW + MINUTE);
            notifier::process_due(&w.c, NOW + HOUR).unwrap();
            w.body(named, "retract", json!({"target_op_id": kai_in}), NOW + HOUR);
            notifier::process_due(&w.c, NOW + 2 * HOUR).unwrap();
            assert_eq!(w.view(), ["Rin"], "precondition");
            let redo = NOW + 3 * HOUR;
            w.body(named, "unretract", json!({"target_op_id": kai_in}), redo);
            let came = redo - 29 * MINUTE;
            let o = w.body_op(named, "add", json!({"entry": entry(&june), "notify": notify}), came);
            w.accept_from("tablet", o, redo + 3 * MINUTE);
            let due = redo + SETTLE + 30 * MINUTE;
            notifier::process_due(&w.c, due - 1).unwrap();
            assert_eq!(w.view(), ["Rin"], "named {named} {notify}: too soon");
            notifier::process_due(&w.c, due).unwrap();
            assert_eq!((w.view().len(), w.since()), (3, came), "named {named} {notify}");
            assert_eq!(w.inbox()[0], "Kai & June are fronting", "named {named} {notify}");
        }
    }
}

/// With `sequence`, somebody whom a correction takes out of a waiting reveal's switch stays in that reveal when
/// they had left again anyway (D-531). Held review that holds nothing leaves it so.
#[test]
fn a_corrected_switch_is_revealed_alike_with_held_review_that_holds_nothing() {
    for named in [false, true] {
        for held in [false, true] {
            let _g = chorus_server::held::set_ident3_for_test(held);
            let (mut w, kai, june) = slow_world(named);
            w.rules(json!({"stacking": "sequence"}), NOW - 1_500);
            if held {
                w.held_review(named, false);
            }
            let came = w.put(named, &[&june, &kai], NOW);
            w.put(named, &[&kai], NOW + 5 * MINUTE);
            let entry = json!({"subject_type": "member", "subject_id": kai, "level": "front"});
            w.body(named, "amend", json!({"target_op_id": came, "entries": [entry]}), NOW + 6 * MINUTE);
            notifier::process_due(&w.c, FIRST).unwrap();
            let mut both = w.view();
            both.sort();
            assert_eq!(both, ["June", "Kai"], "named {named} held {held}");
        }
    }
}

/// Held review that holds nothing changes nothing for a follower: the same random history gives the same
/// rows, the same times and the same views with it and without it. Nor does a switch that is held from
/// before all of it, as long as the past isn't corrected while several reveals wait (then a person whom the
/// correction took out of a reveal is no longer in it, which without held review they still are).
#[test]
fn held_review_that_holds_nothing_changes_nothing() {
    let run = |seed: u64, stacking: &str, named: bool, held: Option<bool>, corrections: bool| {
        let _g = chorus_server::held::set_ident3_for_test(held.is_some());
        let (mut w, kai, june) = slow_world(named);
        w.rules(json!({"stacking": stacking}), NOW - 1_500);
        let rin = w.member("Rin", json!({"announce": "everyone"}));
        // the ops of both runs get the same ids
        let n = w.n + 6;
        if let Some(waiting) = held {
            w.held_review(named, waiting);
        }
        assert!(w.n <= n);
        w.n = n;
        let mut rng = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut next = move |n: u64| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng % n) as usize
        };
        let (who, mut told, mut seen) = ([&kai, &june, &rin], Vec::new(), Vec::new());
        let mut t = NOW;
        for _ in 0..16 {
            let from = t;
            t += (1 + next(11) as i64) * MINUTE;
            w.runs(from, t, &mut seen);
            let one = who[next(3)];
            let entry = |m: &str| json!({"subject_type": "member", "subject_id": m, "level": "front"});
            let some: Vec<&str> = who.iter().filter(|_| next(2) == 0).map(|m| m.as_str()).collect();
            match next(if corrections { 12 } else { 8 }) {
                0..=3 => told.push(w.put(named, &some, t)),
                4 | 5 => told.push(w.body(named, "add", json!({"entry": entry(one)}), t)),
                6 => told.push(w.body(named, "remove", json!({"subject_type": "member", "subject_id": one}), t)),
                7 => {
                    let to = ["nobody", "everyone", "everyone"][next(3)];
                    w.announce(one, json!(to), t);
                }
                8 if !told.is_empty() => {
                    let target = told[told.len().saturating_sub(1 + next(4))].clone();
                    let action = ["retract", "retract", "unretract"][next(3)];
                    w.body(named, action, json!({"target_op_id": target}), t);
                }
                9 if !told.is_empty() => {
                    let target = told[told.len().saturating_sub(1 + next(4))].clone();
                    let entries: Vec<Value> = some.iter().map(|m| entry(m)).collect();
                    w.body(named, "amend", json!({"target_op_id": target, "entries": entries}), t);
                }
                _ => {
                    let (action, payload) = [
                        ("add", json!({"entry": entry(one)})),
                        ("remove", json!({"subject_type": "member", "subject_id": one})),
                    ][next(2)]
                    .clone();
                    // from a tablet that was offline for a while, but not so long that it is told at once
                    let o = w.body_op(named, action, payload, t - 9 * MINUTE);
                    told.push(w.accept_from("tablet", o, t).id);
                }
            }
        }
        w.runs(t, t + 3 * HOUR, &mut seen);
        let mut st =
            w.c.prepare(
                "SELECT json_set(json_remove(payload, '$.draws', '$.base', '$.follow_id'), '$.carries',
                          (SELECT json_group_array(json_remove(value, '$.draws')) FROM json_each(payload, '$.carries')),
                          '$.handed',
                          (SELECT json_group_array(json_remove(value, '$.draws')) FROM json_each(payload, '$.handed'))),
                        created_at, due_at, delivered_at,
                        cancelled_at, collapsed_into IS NOT NULL
                   FROM notification WHERE kind = 'switch' ORDER BY created_at, rowid",
            )
            .unwrap();
        let rows = st.query_map([], |r| {
            let times = [1, 2, 3, 4].map(|i| r.get::<_, Option<i64>>(i).unwrap());
            Ok(format!("{times:?} {} {}", r.get::<_, bool>(5)?, r.get::<_, String>(0)?))
        });
        (rows.unwrap().collect::<Result<Vec<_>, _>>().unwrap(), seen)
    };
    let mut reveals = 0;
    for seed in 1..=8 {
        for (stacking, named) in [("collapse", false), ("collapse", true), ("sequence", false), ("sequence", true)] {
            for corrections in [true, false] {
                let (rows, seen) = run(seed, stacking, named, None, corrections);
                reveals += seen.len();
                for waiting in [false, true] {
                    if waiting && corrections && stacking == "sequence" {
                        continue;
                    }
                    let at = format!("{seed} {stacking} named={named} corrections={corrections} waiting={waiting}");
                    let (with, then) = run(seed, stacking, named, Some(waiting), corrections);
                    for (n, (a, b)) in seen.iter().zip(&then).enumerate() {
                        assert_eq!(a, b, "{at}: view {n} (left: without held review)");
                    }
                    assert_eq!(seen.len(), then.len(), "{at}");
                    for (n, (a, b)) in rows.iter().zip(&with).enumerate() {
                        assert_eq!(a, b, "{at}: row {n} (left: without held review)");
                    }
                    assert_eq!(rows.len(), with.len(), "{at}");
                }
            }
        }
    }
    assert!(reveals > 200, "{reveals}");
}
