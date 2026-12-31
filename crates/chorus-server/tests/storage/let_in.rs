//! When a guest was let into a channel (`channel_permission.let_in_at`, migration 0052, D-454, `docs/ACCESS.md`
//! §4.4): the server time of the earliest `view` grant after the latest removal, kept in server order, the same
//! after a rebuild and after the migration has filled an older database, and the floor every reader gives a guest.

use chorus_core::hlc::Hlc;
use chorus_core::op::Op;
use chorus_core::sync::Digest;
use chorus_server::access::read;
use chorus_server::api_data::Principal;
use chorus_server::{db, digests, messages, oplog, project};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use crate::common::identity::{NOW, World};

/// Alice's shared space with #open; Bob is outside it until a test says otherwise.
struct Shared {
    w: World,
    alice: String,
    bob: String,
    ash: String,
    space: String,
    scope: String,
    open: String,
}

impl Shared {
    fn new() -> Shared {
        let mut w = World::new();
        let alice = w.account("system", "alice");
        let bob = w.account("system", "bob");
        let ash = w.member(&alice, "Ash");
        let space = w.space(&alice, "shared", "Grove");
        let open = w.channel(&alice, &space, "text", "open", json!({}));
        let scope = format!("space:{space}");
        Shared { w, alice, bob, ash, space, scope, open }
    }

    fn set(&mut self, allow: &[&str], deny: &[&str]) -> Op {
        let payload = self.rule(allow, deny);
        self.w.op(&self.alice.clone(), "channel.set_permission", &self.scope, &self.open, payload)
    }

    fn rule(&self, allow: &[&str], deny: &[&str]) -> Value {
        json!({"target_type": "account", "target_id": self.bob, "allow": allow, "deny": deny})
    }

    fn say(&mut self, text: &str) -> String {
        self.w.say(&self.alice, &self.space, &self.open, &[&self.ash], text)
    }

    /// Whether Bob reads `m` over REST; sync and its digest must say the same of its send.
    fn reads(&self, m: &str) -> bool {
        let rest = messages::one(&self.w.c, &Principal::owner(&self.bob), m).unwrap().is_some();
        let send = oplog::for_entity(&self.w.c, m).unwrap().remove(0);
        assert_eq!(read::op_visible_to(&self.w.c, &self.bob, &send).unwrap(), rest, "sync and REST agree");
        rest
    }

    /// The stored digest is what a full refold gives (a row the last op left stale would differ).
    fn digest_is_current(&self) {
        let stored = digests::digest_in(&self.w.c, &self.bob, &self.scope, None).unwrap();
        assert_eq!(stored, read::visible_digest(&self.w.c, &self.bob, &self.scope).unwrap());
    }
}

#[test]
fn notice_log_names_the_whole_received_subtree_and_no_other_chat() {
    let mut s = Shared::new();
    s.set(&["view", "history"], &[]);
    let parent = s.say("parent");
    let thread = s.w.channel(&s.alice, &s.space, "thread", "thread", json!({"parent_message_id":parent}));
    let child = s.w.say(&s.alice, &s.space, &thread, &[&s.ash], "child");
    let nested = s.w.channel(&s.alice, &s.space, "thread", "nested", json!({"parent_message_id":child}));
    s.w.channel(&s.alice, &s.space, "text", "private", json!({}));
    let mut channels = vec![s.open.clone(), thread, nested];
    channels.sort();
    for (allow, state) in [(&[][..], "gone"), (&["view", "history"][..], "back")] {
        let op = s.set(allow, &[]);
        let actual = s
            .w
            .c
            .prepare(
                "SELECT channel_id FROM access_notice WHERE account_id=?1 AND seq=?2 AND kind=?3 ORDER BY channel_id",
            )
            .unwrap()
            .query_map(rusqlite::params![s.bob, op.seq, state], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(actual, channels);
    }
}

fn let_in(c: &Connection, channel: &str, account: &str) -> Option<i64> {
    c.query_row(
        "SELECT let_in_at FROM channel_permission WHERE channel_id = ?1 AND target_type = 'account' AND target_id = ?2",
        [channel, account],
        |r| r.get(0),
    )
    .optional()
    .unwrap()
    .flatten()
}

fn every_let_in(c: &Connection) -> Vec<(String, String, Option<i64>)> {
    let mut st = c
        .prepare("SELECT channel_id, target_type || '|' || target_id, let_in_at FROM channel_permission ORDER BY 1, 2")
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().collect::<Result<_, _>>().unwrap()
}

#[test]
fn let_in_is_the_first_grant_after_the_last_removal_in_server_order() {
    let mut s = Shared::new();
    let at = |o: &Op| o.received_at;
    assert_eq!(let_in(&s.w.c, &s.open, &s.bob), None);
    let first = s.set(&["view"], &[]);
    assert_eq!(let_in(&s.w.c, &s.open, &s.bob), at(&first));
    s.set(&["view", "send"], &[]);
    assert_eq!(let_in(&s.w.c, &s.open, &s.bob), at(&first), "still let in: more rights move nothing");
    // Joining and leaving the space grant and remove no override.
    s.w.join(&s.alice.clone(), &s.space.clone(), &s.bob.clone());
    s.w.op(&s.bob.clone(), "space.leave", &s.scope, &s.space, json!({"account_id": s.bob}));
    assert_eq!(let_in(&s.w.c, &s.open, &s.bob), at(&first), "membership moves nothing");
    // A removal that reached the server late, but was written before the rule in force, wins nothing.
    let stale = s.rule(&[], &["view"]);
    s.w.push_hlc(
        &s.alice.clone(),
        "channel.set_permission",
        &s.scope.clone(),
        &s.open.clone(),
        stale,
        Hlc::new(NOW as u64, 0, 1),
    )
    .unwrap();
    assert_eq!(let_in(&s.w.c, &s.open, &s.bob), at(&first), "a rule that lost takes nothing away");
    s.set(&["view"], &["view"]);
    assert_eq!(let_in(&s.w.c, &s.open, &s.bob), None, "deny beats allow: out again");
    s.set(&[], &[]);
    assert_eq!(let_in(&s.w.c, &s.open, &s.bob), None);
    let again = s.set(&["view", "history"], &[]);
    assert_eq!(let_in(&s.w.c, &s.open, &s.bob), at(&again), "a re-grant counts from the re-grant");
    // A role is nobody's guest.
    let role = json!({"target_type": "role", "target_id": "member", "allow": ["view"], "deny": []});
    s.w.op(&s.alice.clone(), "channel.set_permission", &s.scope, &s.open, role);
    let live = every_let_in(&s.w.c);
    assert!(live.iter().any(|(_, t, at)| t == "role|member" && at.is_none()), "{live:?}");
    project::rebuild(&mut s.w.c).unwrap();
    assert_eq!(every_let_in(&s.w.c), live, "a rebuild gives the same");
}

#[test]
fn a_guest_reads_from_when_they_were_let_in_unless_allowed_its_history() {
    let mut s = Shared::new();
    let before = s.say("before");
    s.set(&["view"], &[]);
    let after = s.say("after");
    s.digest_is_current();
    assert!(!s.reads(&before) && s.reads(&after), "from the let-in on");
    s.set(&["view", "history"], &[]);
    s.digest_is_current();
    assert!(s.reads(&before) && s.reads(&after), "older messages when an admin allows them");
    s.set(&["view"], &["history"]);
    s.digest_is_current();
    assert!(!s.reads(&before) && s.reads(&after));
    s.set(&[], &[]);
    let gap = s.say("while they were out");
    assert!(!s.reads(&after));
    s.set(&["view"], &[]);
    let back = s.say("back");
    s.digest_is_current();
    assert!(!s.reads(&after) && !s.reads(&gap) && s.reads(&back), "a re-grant starts over");
    // Unknown fails closed.
    s.w.c.execute("UPDATE channel_permission SET let_in_at = NULL", []).unwrap();
    assert!(!s.reads(&back));
}

/// Q54: whichever floor is earlier; and `history` on the channel is the guest floor's alone, so it cannot take a
/// present member's away.
#[test]
fn a_guest_who_joins_keeps_the_earlier_floor() {
    let mut s = Shared::new();
    let everyone = json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["history"]});
    s.w.op(&s.alice.clone(), "space.set_permission", &s.scope, &s.space, everyone);
    let before = s.say("before");
    s.set(&["view"], &[]);
    let between = s.say("let in, not joined");
    s.w.join(&s.alice.clone(), &s.space.clone(), &s.bob.clone());
    assert!(!s.reads(&before) && s.reads(&between), "joining hides nothing they already saw");
    s.w.op(&s.bob.clone(), "space.leave", &s.scope, &s.space, json!({"account_id": s.bob}));
    assert!(!s.reads(&before) && s.reads(&between), "nor does leaving");

    let mut m = Shared::new();
    let before = m.say("before");
    m.w.join(&m.alice.clone(), &m.space.clone(), &m.bob.clone());
    m.set(&["view"], &["history"]);
    assert!(m.reads(&before), "a member's history is the space's to give");
}

/// The upgrade: a database from before 0052 gets each guest's let-in time from its log, without a rebuild, and the
/// digests stored under the old rule are not served.
#[test]
fn the_migration_fills_the_time_from_the_log_of_an_older_database() {
    let mut s = Shared::new();
    let carol = s.w.account("system", "carol");
    let before = s.say("before");
    s.set(&["view"], &[]);
    s.set(&["view", "send"], &[]);
    let after = s.say("after");
    let shut = json!({"target_type": "account", "target_id": carol, "allow": [], "deny": ["view"]});
    s.w.op(&s.alice.clone(), "channel.set_permission", &s.scope, &s.open, shut);
    let live = every_let_in(&s.w.c);
    assert!(live.iter().any(|(_, _, at)| at.is_some()));
    digests::digest_in(&s.w.c, &s.bob, &s.scope, None).unwrap();

    let at = db::MIGRATIONS.iter().position(|(n, _)| *n == "0052_let_in").unwrap();
    s.w.c.execute_batch("ALTER TABLE channel_permission DROP COLUMN let_in_at").unwrap();
    // what the old rule stored for Bob, stamped with its version
    s.w.c.execute("UPDATE scope_digest SET op_count = 99 WHERE account_id = ?1", [&s.bob]).unwrap();
    db::set_meta(&s.w.c, "digest_rule_version", "4").unwrap();
    db::set_meta(&s.w.c, "schema_version", &at.to_string()).unwrap();
    db::set_meta(&s.w.c, "last_migration", db::MIGRATIONS[at - 1].0).unwrap();
    assert_eq!(db::migrate(&mut s.w.c).unwrap(), db::MIGRATIONS.len() - at);

    assert_eq!(every_let_in(&s.w.c), live, "filled from the log");
    s.digest_is_current();
    assert!(!s.reads(&before) && s.reads(&after));
    project::rebuild(&mut s.w.c).unwrap();
    assert_eq!(every_let_in(&s.w.c), live, "and equal to a rebuild, so no projection version moves");
}

/// The history rule has one answer for a damaged chat, on every path. A chat with no recorded root and a message
/// with no channel are hidden from everybody but the author, and live delivery (`op_visible_to`), the digests, REST
/// and the channel list say so alike, as does the view that keeps its answers (search, its neighbours, avatars), in
/// whatever order it is asked.
#[test]
fn a_chat_with_no_recorded_root_is_hidden_the_same_way_everywhere() {
    let mut s = Shared::new();
    let (alice, bob, space, open) = (s.alice.clone(), s.bob.clone(), s.space.clone(), s.open.clone());
    let carol = s.w.account("system", "carol");
    s.w.join(&alice, &space, &carol);
    s.set(&["view"], &[]);
    let said = s.say("in the chat");
    let thread = s.w.channel(&alice, &space, "thread", "t", json!({"parent_message_id": said}));
    let reply = s.w.say(&alice, &space, &thread, &[&s.ash.clone()], "in the thread");
    let ids = [said.as_str(), reply.as_str()];
    let shows = |s: &Shared, account: &str| -> [bool; 2] {
        let ops = oplog::scope_after(&s.w.c, &s.scope, 0, 100_000).unwrap();
        let mut live = Digest::default();
        for o in ops.iter().filter(|o| read::op_visible_to(&s.w.c, account, o).unwrap()) {
            live.add(&o.id);
        }
        assert_eq!(read::visible_digest(&s.w.c, account, &s.scope).unwrap(), live, "digest and live, {account}");
        ids.map(|m| {
            let rest = messages::one(&s.w.c, &Principal::owner(account), m).unwrap().is_some();
            let send = ops.iter().find(|o| o.kind == "message.send" && o.entity() == Some(m)).unwrap();
            assert_eq!(read::op_visible_to(&s.w.c, account, send).unwrap(), rest, "sync and REST, {account}");
            rest
        })
    };
    let listed = |s: &Shared, account: &str| -> Vec<String> {
        let list = messages::channels(&s.w.c, &Principal::owner(account), &space).unwrap().unwrap();
        list["items"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap().to_owned()).collect()
    };
    for (damage, others) in [
        ("SELECT 1", [true, true]),
        ("UPDATE channel SET root_channel_id = NULL WHERE kind = 'thread'", [true, false]),
        ("UPDATE channel SET root_channel_id = NULL WHERE kind <> 'thread'", [false, true]),
        ("UPDATE channel SET root_channel_id = NULL", [false, false]),
        // the thread hangs under a message that is in no chat
        ("UPDATE message SET channel_id = NULL WHERE text = 'in the chat'", [false, false]),
    ] {
        s.w.c.execute_batch("SAVEPOINT damage").unwrap();
        s.w.c.execute_batch(damage).unwrap();
        for account in [&bob, &carol] {
            assert_eq!(shows(&s, account), others, "{damage}: {account}");
            let chats = listed(&s, account);
            if !damage.contains("message") {
                let rooted = |id: &str| -> bool {
                    s.w.count("SELECT root_channel_id IS NOT NULL FROM channel WHERE id = ?1", &[&id]) == 1
                };
                assert_eq!(chats.contains(&open), rooted(&open), "{damage}: {account}'s chats");
                assert_eq!(chats.contains(&thread), rooted(&thread), "{damage}: {account}'s threads");
            }
            let p = Principal::owner(account);
            for order in [[&open, &thread], [&thread, &open]] {
                let mut view = read::CurrentView::new_at(&s.w.c, &p, NOW).unwrap();
                for ch in order {
                    let live = read::channel_visible(&s.w.c, account, ch).unwrap();
                    assert_eq!(view.channel_visible(ch).unwrap(), live, "{damage}: {account}'s view of {ch}");
                }
                for (m, sees) in ids.iter().zip(others) {
                    assert_eq!(view.message(m).unwrap(), sees, "{damage}: {account}'s view of {m}");
                }
            }
        }
        // nobody loses sight of their own words in sync
        for m in ids {
            let send = oplog::for_entity(&s.w.c, m).unwrap().remove(0);
            assert!(read::op_visible_to(&s.w.c, &alice, &send).unwrap(), "{damage}: the author's own");
        }
        s.w.c.execute_batch("ROLLBACK TO damage; RELEASE damage").unwrap();
    }
}

/// Migration 0052 runs again over a snapshot that already has the column (`docs/NOTES.md`): a time the log no longer
/// supports goes, as it does in a rebuild.
#[test]
fn the_migration_run_again_leaves_no_time_the_log_does_not_give() {
    let mut s = Shared::new();
    s.set(&["view"], &[]);
    let role = json!({"target_type": "role", "target_id": "member", "allow": ["view"], "deny": []});
    s.w.op(&s.alice.clone(), "channel.set_permission", &s.scope, &s.open, role);
    let live = every_let_in(&s.w.c);
    // a role's row, and an account's whose grant is not in the log
    s.w.c.execute("UPDATE channel_permission SET let_in_at = 7 WHERE target_type = 'role'", []).unwrap();
    s.w.c
        .execute(
            "INSERT INTO channel_permission(channel_id, target_type, target_id, allow, deny, let_in_at, hlc)
         VALUES (?1, 'account', 'nobody', '[\"view\"]', '[]', 7, '0')",
            [&s.open],
        )
        .unwrap();
    let at = db::MIGRATIONS.iter().position(|(n, _)| *n == "0052_let_in").unwrap();
    db::set_meta(&s.w.c, "schema_version", &at.to_string()).unwrap();
    db::set_meta(&s.w.c, "last_migration", db::MIGRATIONS[at - 1].0).unwrap();
    db::migrate(&mut s.w.c).unwrap();
    assert_eq!(let_in(&s.w.c, &s.open, "nobody"), None, "no grant in the log, no time");
    s.w.c.execute("DELETE FROM channel_permission WHERE target_id = 'nobody'", []).unwrap();
    assert_eq!(every_let_in(&s.w.c), live);
}
