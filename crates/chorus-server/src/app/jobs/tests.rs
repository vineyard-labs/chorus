//! The worker loop itself: one account whose repair fails, beside everybody else's work.

use std::time::Duration;

use serde_json::Value;

use super::*;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;

/// Accounts with one member each, on a server that has been running for a while.
struct World {
    conn: Connection,
    now: i64,
}

fn id() -> String {
    chorus_core::id::new_id(1, rand::random())
}

impl World {
    fn new() -> World {
        let mut conn = db::open_memory().unwrap();
        db::migrate(&mut conn).unwrap();
        World { conn, now: now_ms() }
    }

    /// An account and its one member, announced to everyone `extra_s` later than the rest.
    fn account(&self, handle: &str, extra_s: i64) -> (String, String) {
        let (account, member) = (id(), id());
        self.conn
            .execute(
                "INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', ?2, 0)",
                [account.as_str(), handle],
            )
            .unwrap();
        crate::access::scope::grant(&self.conn, &account, &format!("account:{account}")).unwrap();
        let policy = json!({"announce": "everyone", "extra_delay_range": {"min_s": extra_s, "max_s": extra_s}});
        let member_of = json!({"name": format!("{handle}'s"), "notify_policy": policy});
        self.own(&account, "member.create", &member, member_of, 3 * HOUR);
        (account, member)
    }

    /// An op of `account` in `scope`, `ago` milliseconds ago.
    fn op(&self, account: &str, kind: &str, scope: &str, entity: &str, payload: Value, ago: i64) {
        ingest::server_op(&self.conn, account, kind, scope, Some(entity), payload, self.now - ago).unwrap();
    }

    fn own(&self, account: &str, kind: &str, entity: &str, payload: Value, ago: i64) {
        self.op(account, kind, &format!("account:{account}"), entity, payload, ago);
    }

    /// `friend` follows `account` with a minute's delay.
    fn follow(&self, friend: &str, account: &str, handle: &str) {
        let (follow, _) = crate::follows::request(&self.conn, friend, handle, self.now - 3 * HOUR).unwrap();
        self.own(account, "follow.accept", &follow, json!({}), 3 * HOUR);
        let ceiling = json!({"delay": {"min_s": 60, "max_s": 60}, "time": {"mode": "exact"}, "levels": ["front"]});
        self.own(account, "follow.set_ceiling", &follow, json!({"ceiling": ceiling}), 3 * HOUR);
    }

    fn switch(&self, account: &str, member: &str, ago: i64) {
        let entries = json!([{"subject_type": "member", "subject_id": member, "level": "front"}]);
        self.own(account, "front.switch", &id(), json!({"entries": entries}), ago);
    }
}

fn count(state: &AppState, sql: &str) -> i64 {
    state.db.write(Class::Other).query_row(sql, [], |r| r.get(0)).unwrap()
}

/// **P12, by the loop that runs in the server.** A's repair at start fails for good. B's switch, the chat
/// push to C and the fronting a space sees go out all the same, and A's waiting switch does not.
#[tokio::test]
async fn an_account_whose_repair_fails_holds_back_only_itself() {
    let w = World::new();
    let (a, kai) = w.account("a", 7200);
    let (b, june) = w.account("b", 0);
    let (c, rin) = w.account("c", 0);
    let (v, _) = w.account("v", 0);
    w.follow(&v, &a, "@a");
    w.follow(&v, &b, "@b");
    let space = id();
    let scope = format!("space:{space}");
    let general = id();
    for who in [&b, &c] {
        crate::access::scope::grant(&w.conn, who, &scope).unwrap();
    }
    w.op(&b, "space.create", &scope, &space, json!({"kind": "shared", "name": "Club"}), 3 * HOUR);
    for who in [&b, &c] {
        w.op(&b, "space.join", &scope, &space, json!({"account_id": who}), 3 * HOUR);
    }
    let channel = json!({"space_id": space, "kind": "text", "name": "general"});
    w.op(&b, "channel.create", &scope, &general, channel, 3 * HOUR);
    w.op(&c, "space.set_sharing", &scope, &space, json!({"fronts": true, "fronts_delay_min": 10}), 3 * HOUR);
    w.switch(&a, &kai, HOUR);
    w.switch(&b, &june, HOUR);
    w.switch(&c, &rin, HOUR);
    let mention = json!([{"type": "mention", "offset": 3, "length": 4, "target_type": "member", "target_id": rin}]);
    let message = json!({"channel_id": general, "authors": [june], "text": "hi @Rin", "entities": mention});
    w.op(&b, "message.send", &scope, &id(), message, HOUR);
    // A's row is an older build's, without the extra delay; the repair that puts it right fails
    let row =
        |set: &str| format!("UPDATE notification SET {set} WHERE json_extract(payload,'$.target_account_id')='{a}'");
    w.conn.execute(&row("due_at = created_at + 75000"), []).unwrap();
    w.conn
        .execute_batch(&format!(
            "CREATE TEMP TRIGGER broken BEFORE UPDATE OF due_at ON notification
             WHEN json_extract(OLD.payload, '$.target_account_id') = '{a}'
             BEGIN SELECT RAISE(ABORT, 'injected'); END"
        ))
        .unwrap();
    let mut cfg = Config::default();
    let dir = TestDir::new("chorus-jobs");
    cfg.server.data_dir = dir.path().into();
    let state = Shared::new(w.conn, cfg).unwrap();
    run_notifier(state.clone(), Duration::from_millis(100));

    let view = |who: &str| format!("SELECT count(*) FROM follower_front_view WHERE target_account_id = '{who}'");
    let chat = "SELECT count(*) FROM notification WHERE kind = 'mention' AND delivered_at IS NOT NULL";
    let space = format!("SELECT count(*) FROM space_front_view WHERE account_id = '{c}' AND entries IS NOT NULL");
    let sent = async {
        while [&view(&b), chat, &space].iter().any(|sql| count(&state, sql) == 0) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let done = tokio::time::timeout(Duration::from_secs(4), sent).await;
    let got = [&view(&b), chat, &space].map(|sql| count(&state, sql));
    assert!(done.is_ok(), "B's switch, C's chat, the space's fronting: {got:?}");
    assert_eq!(count(&state, &view(&a)), 0, "A's switch was shown before its repair (D-531)");

    // The loop remembers from one pass to the next: A is healthy again, but its pause isn't over
    let due =
        format!("SELECT due_at - created_at FROM notification WHERE json_extract(payload,'$.target_account_id')='{a}'");
    state
        .db
        .write(Class::Other)
        .execute_batch("DROP TRIGGER broken; UPDATE notification SET delivered_at = NULL WHERE kind = 'mention'")
        .unwrap();
    let again = async {
        while count(&state, chat) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(4), again).await.expect("another pass");
    assert_eq!((count(&state, &due), count(&state, &view(&a))), (75_000, 0), "tried again at once");
    state.shutdown();
}
