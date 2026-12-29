//! Batch 1 Site 2 (`perms::private_chat`/`rules::write_decision`) switched to stage 4: the four narrowed
//! rows, each naming the rule it follows.
//!
//! | row | rule |
//! | --- | --- |
//! | stored `member_ids` that is not a list refuses every speaker | UI11b / §1.2: malformed is never unrestricted, and the resolver fails closed |
//! | an archived or deleted DM chat refuses its speakers | §2 `CurrentView`/stage 4: a chat with the channel's flags is hidden, so nobody speaks |
//! | an exclusion refuses the excluded author in a DM | D-264 / §5.7: exclusions are hard outside our own space |
//! | an exclusion refuses the excluded author in a shared space | D-264: the explicit exclusion rule is our `chat_exclude:` pref, whichever non-internal space (with its own refusal text: a shared room is not a private chat) |
//!
//! Each of these answered "allowed" before the switch (the old code kept the malformed chat
//! unrestricted, ignored the channel flags, and never looked at `chat_exclude:`); the tests would
//! fail on the parent commit.

use crate::common;
use chorus_core::identity::access::Kept;

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::TimeSource;
use common::identity::{World, dm};
use serde_json::json;

const KEPT: &str = "this private chat is kept to some of your members";
const EXCLUDED: &str = "this chat is closed to some of your members";
/// D-271: the code a write into an archived or deleted chat, a deleted space or an erased thread
/// parent is refused with (it lands in Sync issues with the reason).
const READ_ONLY: &str = "chat_read_only";
const KEPT_FULL: &str = "this private chat is kept to some of your members: only they can speak here";
const EXCLUDED_FULL: &str = "this chat is closed to some of your members: they can't speak here";

/// The refusal a write into a nested chat with `damage` gets: D-271's reason when the chain is
/// archived, deleted or broken, else the speaker rule's own text (`policy`).
/// 2.3's permission text for a write into a chat its chain cannot reach, by the op's kind (review
/// r4 high 1: a thread whose parent row is gone without a D-463 tombstone answers as unknown).
fn perm_text(kind: &str) -> &'static str {
    match kind {
        "message.send" | "message.forward" => "you don't have the send permission in this channel",
        "reaction.add" | "reaction.remove" => "you don't have the react permission in this channel",
        _ => "you don't have the view permission in this channel",
    }
}

fn closed_reason(damage: &str, policy: &'static str) -> &'static str {
    match damage {
        "archived" => "This channel was archived",
        "deleted" => "This channel was deleted",
        "deleted space" => "This space was deleted",
        "missing parent" => "The message this thread belongs to was deleted",
        "cycle" | "other space" => "This thread's chat can't be found",
        _ => policy,
    }
}

fn send_op(space: &str, channel: &str, member: &str, at: i64) -> Op {
    Op {
        id: new_id(at as u64, [0x61; 10]),
        kind: "message.send".into(),
        v: 1,
        scope: format!("space:{space}"),
        entity_id: Some(new_id(at as u64, [0x62; 10])),
        hlc: Hlc::new(at as u64, 0, 7),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"channel_id": channel, "authors": [member], "text": "x", "entities": []}),
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    }
}

/// What the server would answer an author's send in `channel`, as `rules::write_decision` does at ingest.
fn denied(w: &World, viewer: &str, space: &str, channel: &str, member: &str) -> Option<String> {
    let op = send_op(space, channel, member, chorus_server::now_ms());
    crate::common::identity::chat_rules(&w.c, viewer, &op)
}

/// A hand-written table edit stands in for an op the projector would have bumped the space's chats
/// revision for (ACCESS-0). Without it the `Chats` cache would answer from before the edit: only ops
/// bump.
fn plant(w: &World) {
    w.c.execute("UPDATE space SET chats_seq = chats_seq + 1, chats_op_id = chats_op_id || 'x'", []).unwrap();
}

#[test]
fn malformed_member_ids_refuses_every_speaker() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let chat = w.private_channel(&a, &space, "Kept", &[kai.as_str(), june.as_str()]);
    // The column's CHECK keeps it valid JSON, so this is the shape a bad writer can leave.
    w.c.execute("UPDATE channel SET member_ids = ?2 WHERE id = ?1", rusqlite::params![chat, r#"{"a": 1}"#]).unwrap();
    for member in [&kai, &june] {
        let why = denied(&w, &a, &space, &chat, member);
        assert!(why.as_deref().is_some_and(|w| w.contains(KEPT)), "UI11b: {member} must be refused: {why:?}");
    }
}

#[test]
fn an_archived_or_deleted_dm_chat_refuses_speakers() {
    for archived in [true, false] {
        let mut w = World::new();
        let a = w.account("system", "a");
        let b = w.account("person", "b");
        let (space, _general) = dm(&mut w, &a, &b);
        let kai = w.member(&a, "Kai");
        let rin = w.member(&a, "Rin");
        let chat = w.private_channel(&a, &space, "Kept", &[kai.as_str()]);
        let scope = format!("space:{space}");
        w.op(&a, if archived { "channel.archive" } else { "channel.delete" }, &scope, &chat, json!({}));
        // D-271: read-only for everyone, with its own reason rather than D-098's
        let text = if archived { "This channel was archived" } else { "This channel was deleted" };
        for member in [&kai, &rin] {
            let why = denied(&w, &a, &space, &chat, member);
            assert_eq!(
                why.as_deref(),
                Some(text),
                "archived={archived}: a flagged chat refuses its speakers (unlisted included)"
            );
        }
    }
}

#[test]
fn a_dm_exclusion_refuses_the_excluded_author() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let chat = w.private_channel(&a, &space, "Kept", &[kai.as_str(), june.as_str()]);
    w.pref(&a, &format!("chat_exclude:{chat}"), json!([kai]));
    let why = denied(&w, &a, &space, &chat, &kai);
    assert!(why.as_deref().is_some_and(|w| w.contains(KEPT)), "D-264: the excluded author is refused: {why:?}");
    assert!(denied(&w, &a, &space, &chat, &june).is_none(), "D-264: everyone else of ours may still speak");
}

#[test]
fn a_shared_chat_exclusion_refuses_the_excluded_author() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let shared = w.space(&a, "shared", "Shared");
    let room = w.channel(&a, &shared, "text", "room", json!({}));
    w.pref(&a, &format!("chat_exclude:{room}"), json!([kai]));
    let why = denied(&w, &a, &shared, &room, &kai);
    // D3 r3 finding 6: a shared room is not a private chat, so D-098's sentence would be false here
    assert!(
        why.as_deref().is_some_and(|w| w.contains(EXCLUDED) && !w.contains(KEPT)),
        "D-264 in a shared space: {why:?}"
    );
    assert!(denied(&w, &a, &shared, &room, &june).is_none(), "D-264: everyone else of ours may still speak");
}

/// D3 r3 finding 1: the loader leaves out every channel of a soft-deleted space (`CHANNELS` filters
/// `s.deleted_at IS NULL`), and `space.delete` keeps `scope_access`, so the write gate still lets a
/// device push into it. A chat the resolver did not load but whose row exists is closed, never
/// open: legacy `listed_in` read the row and refused the unlisted member, and `kept_answer` calls
/// the same state `Closed`. After a restore the message would otherwise sit in Kai's chat.
#[test]
fn a_dm_chat_in_a_deleted_space_refuses_speakers() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let rin = w.member(&a, "Rin");
    let chat = w.private_channel(&a, &space, "Kept", &[kai.as_str()]);
    assert!(denied(&w, &a, &space, &chat, &kai).is_none(), "control: Kai speaks in Kai's chat");
    assert!(denied(&w, &a, &space, &chat, &rin).is_some(), "control: Rin is refused while the space is live");
    w.op(&a, "space.delete", &format!("space:{space}"), &space, json!({}));
    for member in [&kai, &rin] {
        let why = denied(&w, &a, &space, &chat, member);
        assert_eq!(
            why.as_deref(),
            Some("This space was deleted"),
            "a chat in a deleted DM space is closed (D-271): {member} must be refused"
        );
    }
}

/// D3 r3 finding 1, the thread variant: a thread whose parent message is gone has no parent to be
/// as private as, so stage 4 answers it undetermined (`may_speak` is false) and the write path
/// refuses. Legacy allowed it (its coalesce fell back to the thread's own, empty list); this is the
/// fail-closed reading the notification path (`Kept::Closed`) already had.
#[test]
fn a_dm_thread_whose_parent_is_gone_refuses_speakers() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let rin = w.member(&a, "Rin");
    let chat = w.private_channel(&a, &space, "Kept", &[kai.as_str()]);
    let parent = w.say(&a, &space, &chat, &[kai.as_str()], "start");
    let thread = w.channel(&a, &space, "thread", "t", json!({"parent_message_id": parent}));
    assert!(denied(&w, &a, &space, &thread, &kai).is_none(), "control: Kai speaks in Kai's thread");
    assert!(denied(&w, &a, &space, &thread, &rin).is_some(), "control: Rin is refused in Kai's thread");
    // a purge leaves the thread row with a parent that no longer resolves
    w.c.execute("DELETE FROM message WHERE id = ?1", [&parent]).unwrap();
    for member in [&kai, &rin] {
        let why = denied(&w, &a, &space, &thread, member);
        // review r4 high 1: a parent row deleted without a D-463 tombstone is the never-arrived
        // case, so the sender takes 2.3's permission text, not the deleted-parent reason
        assert_eq!(
            why.as_deref(),
            Some("you don't have the send permission in this channel"),
            "a DM thread with no parent row is refused as unknown (D-271): {member} must be refused"
        );
    }
}

/// What `rules::write_decision` answers for `member`'s send, and how many cold resolves it paid.
fn denied_loads(w: &World, viewer: &str, space: &str, channel: &str, member: &str) -> (Option<String>, u64) {
    let before = chorus_server::access::identity::loads_on_this_thread();
    let why = denied(w, viewer, space, channel, member);
    (why, chorus_server::access::identity::loads_on_this_thread() - before)
}

/// D3 r3 finding 2, r10 finding 4b: outside a DM the speaker rule is only D-264's, which needs a
/// `chat_exclude:` pref on the op's own chain. With none there, the write path answers from one
/// indexed `pref` lookup and never runs the loader; the answer is the one the full path gives (no
/// exclusion and not a DM: `None`), so the shortcut changes no decision. A DM, or an account with an
/// exclusion on this channel (or on the root channel of its thread), still pays the resolve.
#[test]
fn a_shared_write_without_an_exclusion_skips_the_resolve() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let shared = w.space(&a, "shared", "Shared");
    let room = w.channel(&a, &shared, "text", "room", json!({}));
    let other = w.channel(&a, &shared, "text", "other", json!({}));
    // a shared channel whose stored list would be a D-098 limit in a DM has none here (D-155)
    let listed = w.channel(&a, &shared, "member_dm", "listed", json!({"member_ids": [kai]}));
    for channel in [&room, &listed] {
        for member in [&kai, &june] {
            assert_eq!(denied_loads(&w, &a, &shared, channel, member), (None, 0), "no exclusion: no resolve");
        }
    }
    // a DM's private chat always has a rule to read: it resolves once, then the identity cache
    // answers it without loading again (ACCESS-0)
    let (dm_space, _general) = dm(&mut w, &a, &b);
    let chat = w.private_channel(&a, &dm_space, "Kept", &[kai.as_str()]);
    assert_eq!(denied_loads(&w, &a, &dm_space, &chat, &kai), (None, 1), "a DM resolves once");
    let (why, loads) = denied_loads(&w, &a, &dm_space, &chat, &june);
    assert_eq!(loads, 0, "and the cache answers the next");
    assert_eq!(why.as_deref(), Some(KEPT_FULL), "the kept set still refuses June");
    // an exclusion on a channel that is not on this chain leaves the shortcut in place (r10 4b):
    // writing in `room` still costs no resolve ...
    w.pref(&a, &format!("chat_exclude:{other}"), json!([kai]));
    assert_eq!(denied_loads(&w, &a, &shared, &room, &kai), (None, 0), "an exclusion elsewhere: no resolve");
    // ... while an exclusion on THIS channel resolves once (its own pref changed the config) and
    // refuses the excluded author
    let (why, loads) = denied_loads(&w, &a, &shared, &other, &kai);
    assert!(why.is_some() && loads == 1, "the excluded author is refused after one resolve: {why:?} {loads}");
    // and a thread whose root channel carries the exclusion is on the chain too: the config did not
    // change, so the cache has the answer and still refuses
    let first = w.say(&a, &shared, &other, &[june.as_str()], "start");
    let thread = w.channel(&a, &shared, "thread", "under the exclusion", json!({"parent_message_id": first}));
    let (why, loads) = denied_loads(&w, &a, &shared, &thread, &kai);
    assert!(
        why.is_some() && loads == 0,
        "an exclusion on the thread's root channel refuses from the cache: {why:?} {loads}"
    );
    // a cleared exclusion is still a row: the conservative reading keeps resolving
    w.pref(&a, &format!("chat_exclude:{other}"), json!(null));
    assert_eq!(denied_loads(&w, &a, &shared, &other, &kai), (None, 1), "a cleared exclusion: resolved, allowed");
}

/// D3 r3 finding 4: D-155 gives `member_ids` no effect outside a DM, so a shared chat whose stored
/// list is unreadable is still an ordinary chat for speaking: only D-264's exclusion refuses there.
/// Before, the malformed list made stage 4 undetermined, and with an exclusion present every one
/// of our members was refused (a narrowing). The same holds for a thread in a shared room whose own
/// list is unreadable: its parent decides.
#[test]
fn a_malformed_list_in_a_shared_space_refuses_only_the_excluded() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let shared = w.space(&a, "shared", "Shared");
    let room = w.channel(&a, &shared, "text", "room", json!({}));
    let first = w.say(&a, &shared, &room, &[june.as_str()], "start");
    let thread = w.channel(&a, &shared, "thread", "t", json!({"parent_message_id": first}));
    w.pref(&a, &format!("chat_exclude:{room}"), json!([kai]));
    for channel in [&room, &thread] {
        w.c.execute("UPDATE channel SET member_ids = ?2 WHERE id = ?1", rusqlite::params![channel, r#"{"a": 1}"#])
            .unwrap();
    }
    for channel in [&room, &thread] {
        assert!(denied(&w, &a, &shared, channel, &kai).is_some(), "D-264: Kai is still refused");
        let why = denied(&w, &a, &shared, channel, &june);
        assert!(why.is_none(), "D-155: the unreadable list has no effect in a shared space: {why:?}");
    }
}

#[test]
fn empty_authors_cannot_write_into_a_closed_or_kept_dm_chat() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let chat = w.private_channel(&a, &space, "Kept", &[&kai]);
    let parent = w.say(&a, &space, &chat, &[&kai], "start");
    let mut edit = send_op(&space, &chat, &kai, w.at());
    edit.kind = "message.edit".into();
    edit.entity_id = Some(parent.clone());
    edit.payload = json!({"message_id": parent, "text": "edited"});
    let send = |w: &World, account: &str, channel: &str| {
        let mut op = send_op(&space, channel, &kai, chorus_server::now_ms());
        op.payload["authors"] = json!([]);
        crate::common::identity::chat_rules(&w.c, account, &op)
    };
    assert!(send(&w, &a, &general).is_none(), "an unrestricted DM accepts account speech");
    assert!(send(&w, &a, &chat).is_some(), "a kept DM requires a member author");
    assert!(crate::common::identity::chat_rules(&w.c, &a, &edit).is_none(), "body-only edit in a live kept DM");
    w.c.execute("UPDATE channel SET member_ids = '{}' WHERE id = ?1", [&chat]).unwrap();
    plant(&w);
    assert!(send(&w, &b, &chat).is_some(), "a malformed DM refuses an empty author list");
    w.op(&a, "channel.archive", &format!("space:{space}"), &chat, json!({}));
    assert!(send(&w, &b, &chat).is_some(), "an archived DM refuses an empty author list");
    assert!(crate::common::identity::chat_rules(&w.c, &a, &edit).is_some(), "an archived DM refuses a body-only edit");
}

#[test]
fn shared_write_answers_do_not_depend_on_unrelated_exclusions() {
    for damage in ["missing parent", "deleted space"] {
        let mut w = World::new();
        let a = w.account("system", "a");
        let kai = w.member(&a, "Kai");
        let june = w.member(&a, "June");
        let space = w.space(&a, "shared", "Shared");
        let room = w.channel(&a, &space, "text", "room", json!({}));
        let other = w.channel(&a, &space, "text", "other", json!({}));
        let parent = w.say(&a, &space, &room, &[&june], "start");
        let thread = w.channel(&a, &space, "thread", "thread", json!({"parent_message_id": parent}));
        assert!(denied(&w, &a, &space, &thread, &june).is_none());
        if damage == "missing parent" {
            w.c.execute("DELETE FROM message WHERE id = ?1", [&parent]).unwrap();
        } else {
            w.op(&a, "space.delete", &format!("space:{space}"), &space, json!({}));
        }
        let target = if damage == "missing parent" { &thread } else { &room };
        let before = denied(&w, &a, &space, target, &june);
        for pref in [json!([kai]), json!(null)] {
            w.pref(&a, &format!("chat_exclude:{other}"), pref);
            assert_eq!(denied(&w, &a, &space, target, &june), before, "{damage}: an unrelated rule changed the answer");
            if damage == "missing parent" {
                assert!(denied(&w, &a, &space, &room, &june).is_none(), "the live room remains writable");
            }
        }
        assert!(before.is_some(), "{damage}: an unavailable target must refuse even without exclusions");
    }
}

#[test]
fn a_null_space_kind_uses_the_internal_write_rules() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let space = w.space(&a, "internal", "Internal");
    let room = w.channel(&a, &space, "text", "room", json!({}));
    w.pref(&a, &format!("chat_exclude:{room}"), json!([kai]));
    w.op(&a, "space.delete", &format!("space:{space}"), &space, json!({}));
    let internal = denied_loads(&w, &a, &space, &room, &kai);
    w.c.execute("UPDATE space SET kind = NULL WHERE id = ?1", [&space]).unwrap();
    assert_eq!(denied_loads(&w, &a, &space, &room, &kai), internal);
    assert_eq!(internal, (None, 0), "internal spaces never enforce a hard chat exclusion");
}

#[test]
fn closed_nested_chats_refuse_each_access_consumer() {
    use chorus_core::identity::{self, Moment, access};

    for damage in ["archived", "deleted", "malformed", "cycle", "missing parent", "deleted space", "other space"] {
        let mut w = World::new();
        let a = w.account("system", "a");
        let b = w.account("person", "b");
        let (space, general) = dm(&mut w, &a, &b);
        let kai = w.member(&a, "Kai");
        let robin = w.member(&b, "Robin");
        let chat = w.private_channel(&a, &space, "Kept", &[&kai]);
        let first = w.say(&a, &space, &chat, &[&kai], "start");
        let thread = w.channel(&a, &space, "thread", "first", json!({"parent_message_id": first}));
        let second = w.say(&a, &space, &thread, &[&kai], "continue");
        let nested = w.channel(&a, &space, "thread", "second", json!({"parent_message_id": second}));
        let target = w.say(&a, &space, &nested, &[&kai], "target");
        let scope = format!("space:{space}");
        w.pref(&a, &format!("notify_member:{kai}"), json!({"dms": "always"}));
        w.pref(&a, "notify_chat", json!({"reply_as_mentioned": true}));
        let at = w.at();
        let baseline = chorus_server::access::identity::policy(&w.c, &a, &nested, at).unwrap();
        assert!(matches!(baseline.kept, Kept::Members(_)));
        assert!(baseline.speakers.allows(Some(&kai)));
        assert!(!baseline.speakers.allows(None));
        match damage {
            "archived" => {
                w.op(&a, "channel.archive", &scope, &chat, json!({}));
            }
            "deleted" => {
                w.op(&a, "channel.delete", &scope, &chat, json!({}));
            }
            "malformed" => {
                w.c.execute("UPDATE channel SET member_ids = '{}' WHERE id = ?1", [&thread]).unwrap();
            }
            "cycle" => {
                w.c.execute("UPDATE channel SET parent_message_id = ?2 WHERE id = ?1", [&thread, &target]).unwrap();
            }
            "missing parent" => {
                w.c.execute("DELETE FROM message WHERE id = ?1", [&first]).unwrap();
            }
            "deleted space" => {
                w.op(&a, "space.delete", &scope, &space, json!({}));
            }
            "other space" => {
                let other = w.space(&a, "shared", "Other");
                let room = w.channel(&a, &other, "text", "other", json!({}));
                let message = w.say(&a, &other, &room, &[&kai], "wrong space");
                w.c.execute("UPDATE channel SET parent_message_id = ?2 WHERE id = ?1", [&thread, &message]).unwrap();
            }
            _ => unreachable!(),
        }
        // the hand-written edits above stand in for ops, which are what bump the chats revision
        if matches!(damage, "malformed" | "cycle" | "missing parent" | "other space") {
            plant(&w);
        }

        let at = w.at();
        let loaded = chorus_server::access::identity::load(&w.c, &a, at).unwrap();
        let moment = Moment { at, presence: &loaded.presence, reader: None };
        let resolution = identity::resolve(&loaded.config, &moment);
        let counted = resolution.counted.value();
        let display = access::chat(&loaded.config, counted, &loaded.chats, &nested, Some(&kai));
        assert!(!display.visible, "{damage}: closed chat is hidden");
        assert!(!access::may_speak(&loaded.config, counted, &loaded.chats, &nested, &kai), "{damage}");
        for account in [&a, &b] {
            assert_eq!(
                chorus_server::access::identity::kept(&w.c, account, &nested, chorus_server::now_ms()).unwrap(),
                Kept::Closed,
                "{damage}"
            );
            let policy = chorus_server::access::identity::policy(&w.c, account, &nested, at).unwrap();
            assert_eq!(policy.speakers, access::Speakers::Closed, "{damage}");
            assert!(!policy.speakers.allows(None), "{damage}: closed chat refuses unattributed speech");
        }
        let send = send_op(&space, &nested, &kai, at);
        for (kind, payload) in [
            ("message.send", send.payload.clone()),
            ("message.send", json!({"channel_id": nested, "authors": [], "text": "x"})),
            ("message.send", json!({"channel_id": nested, "text": "x"})),
            ("message.forward", json!({"channel_id": nested, "authors": []})),
            ("message.edit", json!({"message_id": target, "text": "edited"})),
            ("message.edit", json!({"message_id": target, "segments": [{"authors": [kai]}]})),
            ("reaction.add", json!({"target_id": target, "emoji": "heart"})),
            ("reaction.remove", json!({"target_id": target, "emoji": "heart", "member_id": kai})),
        ] {
            let mut op = send.clone();
            op.kind = kind.to_string();
            op.payload = payload;
            if !kind.starts_with("message.send") && !kind.starts_with("message.forward") {
                // as clients write them: an edit's or a reaction's entity is the message it changes
                op.entity_id = Some(target.clone());
            }
            let why = crate::common::identity::chat_rules(&w.c, &a, &op);
            // review r4 high 1: a raw-deleted parent row is unknown, so the send takes 2.3's text
            let expected = if damage == "missing parent" { perm_text(kind) } else { closed_reason(damage, KEPT_FULL) };
            assert_eq!(why.as_deref(), Some(expected), "{damage}: {kind} into closed chat");
        }

        let mut preserved = send_op(&space, &nested, &robin, at);
        preserved.account_id = Some(b.clone());
        preserved.payload["authors"] = json!([]);
        preserved.payload["entities"] = json!([World::mention(&kai)]);
        chorus_server::activity::on_op(&w.c, &preserved, at).unwrap();
        let queued: bool = w
            .c
            .query_row("SELECT EXISTS (SELECT 1 FROM notification WHERE source_op_id = ?1)", [&preserved.id], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(!queued, "{damage}: no notification of any kind may leak the body or reply speaker");
        if damage != "deleted space" {
            let mut open = send_op(&space, &general, &kai, at);
            open.payload["authors"] = json!([]);
            assert!(crate::common::identity::chat_rules(&w.c, &a, &open).is_none(), "unrestricted DM control");
        }
    }
}

#[test]
fn an_exclusion_cannot_be_bypassed_with_empty_authors() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let (space, general) = dm(&mut w, &a, &b);
    let kept = w.private_channel(&a, &space, "Kept", &[&kai]);
    let shared = w.space(&a, "shared", "Shared");
    let room = w.channel(&a, &shared, "text", "Room", json!({}));
    for (space, channel) in [(&space, &general), (&space, &kept), (&shared, &room)] {
        w.pref(&a, &format!("chat_exclude:{channel}"), json!([kai]));
        assert!(denied(&w, &a, space, channel, &kai).is_some());
        let proposed_id = w.id();
        let why = w.refused(
            &a,
            "message.send",
            &format!("space:{space}"),
            &proposed_id,
            json!({"channel_id": channel, "authors": [], "text": "x", "entities": []}),
        );
        assert!(why.contains(KEPT) || why.contains(EXCLUDED), "{why}");
        assert_eq!(denied(&w, &a, space, channel, &june).is_some(), channel == &kept);
    }
}

/// The words and segment speakers stored for a message, as the projector left them.
fn stored(w: &World, message: &str) -> (String, Vec<String>) {
    let text = w.c.query_row("SELECT text FROM message WHERE id = ?1", [message], |r| r.get(0)).unwrap();
    let mut st =
        w.c.prepare("SELECT member_id FROM message_segment_author WHERE message_id = ?1 ORDER BY idx, position")
            .unwrap();
    let speakers = st.query_map([message], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    (text, speakers)
}

/// D3 r5 Astra 1: the projector revises the envelope's entity, so that is the message every check
/// must judge. An edit whose payload names an open message while its entity is a message in Kai's
/// kept chat used to be judged against the open one and then rewrote Kai's message under Rin.
#[test]
fn an_edit_is_judged_against_the_message_it_changes() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let rin = w.member(&a, "Rin");
    let kept = w.private_channel(&a, &space, "Kept", &[&kai]);
    let open = w.say(&a, &space, &general, &[&rin], "open words");
    let secret = w.say(&a, &space, &kept, &[&kai], "kai's words");
    let scope = format!("space:{space}");
    let before = stored(&w, &secret);
    let edit = |message: &str| {
        json!({"message_id": message, "text": "rin's words", "entities": [],
               "segments": [{"offset": 0, "length": 11, "authors": [rin]}]})
    };
    let (code, why) = w.refusal(&a, "message.edit", &scope, &secret, edit(&open));
    assert_eq!(code, "bad_request", "a payload id that disagrees with the entity is refused: {why}");
    assert_eq!(stored(&w, &secret), before, "Kai's message is unchanged");
    // judged against its own entity, the same edit is the speaker rule's refusal
    let why = w.refused(&a, "message.edit", &scope, &secret, edit(&secret));
    assert!(why.contains(KEPT), "{why}");
    assert_eq!(stored(&w, &secret), before, "Kai's message is unchanged");
    // control: an edit of the open message, naming itself, is accepted
    w.op(&a, "message.edit", &scope, &open, edit(&open));
    assert_eq!(stored(&w, &open), ("rin's words".to_string(), vec![rin.clone()]));
}

/// D3 r5 Astra 2: each projector reads its own attribution fields. A message is attributed by
/// `authors` and its segments' `authors`; a reaction by its `member_id`. A field the projector
/// ignores must never count as a speaker: an unattributed message carrying `member_id: Kai`, or a
/// reaction with no `member_id` carrying `authors: [Kai]`, would otherwise pass Kai's kept chat and
/// be stored as speech by nobody.
#[test]
fn only_the_attribution_a_projector_reads_counts_as_a_speaker() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let kept = w.private_channel(&a, &space, "Kept", &[&kai]);
    let target = w.say(&a, &space, &kept, &[&kai], "start");
    let check = |kind: &str, payload: serde_json::Value| {
        let mut op = send_op(&space, &kept, &kai, chorus_server::now_ms());
        op.kind = kind.into();
        if !matches!(kind, "message.send" | "message.forward") {
            op.entity_id = Some(target.clone());
        }
        op.payload = payload;
        crate::common::identity::chat_rules(&w.c, &a, &op)
    };
    let ignored = [
        ("message.send", json!({"channel_id": kept, "authors": [], "member_id": kai, "text": "x"})),
        ("message.send", json!({"channel_id": kept, "member_id": kai, "text": "x"})),
        ("message.forward", json!({"channel_id": kept, "authors": [], "member_id": kai})),
        ("reaction.add", json!({"target_type": "message", "target_id": target, "emoji": "heart", "authors": [kai]})),
        (
            "reaction.add",
            json!({"target_type": "message", "target_id": target, "emoji": "heart",
                   "segments": [{"offset": 0, "length": 1, "authors": [kai]}]}),
        ),
        ("reaction.remove", json!({"target_type": "message", "target_id": target, "emoji": "heart", "authors": [kai]})),
    ];
    for (kind, payload) in ignored {
        let why = check(kind, payload.clone());
        assert!(why.as_deref().is_some_and(|w| w.contains(KEPT)), "{kind} {payload}: unattributed: {why:?}");
    }
    // An edit can't change a message's `authors` (D-227, ENCRYPTION §3.3): an edit's empty `authors`
    // (and a `member_id` the projector ignores) leaves Kai's stored attribution, so it is judged as
    // Kai, who may speak in Kai's kept chat
    for payload in [
        json!({"message_id": target, "authors": [], "member_id": kai, "text": "x"}),
        json!({"message_id": target, "segments": [], "authors": [], "member_id": kai}),
    ] {
        assert_eq!(check("message.edit", payload.clone()), None, "message.edit {payload}: stays Kai's");
    }
    // a segment the projector stores with nobody is unattributed speech too
    let unattributed_segment = json!({"channel_id": kept, "authors": [kai], "text": "xy",
        "segments": [{"offset": 0, "length": 1, "authors": [kai]}, {"offset": 1, "length": 1, "authors": []}]});
    assert!(check("message.send", unattributed_segment).is_some(), "a segment by nobody");
    // controls: the fields each projector reads
    let read = [
        ("message.send", json!({"channel_id": kept, "authors": [kai], "text": "x"})),
        (
            "message.send",
            json!({"channel_id": kept, "authors": [kai], "text": "x",
                   "segments": [{"offset": 0, "length": 1, "authors": [kai]}]}),
        ),
        ("message.forward", json!({"channel_id": kept, "authors": [kai]})),
        ("message.edit", json!({"message_id": target, "authors": [kai], "text": "x"})),
        ("reaction.add", json!({"target_type": "message", "target_id": target, "emoji": "heart", "member_id": kai})),
        ("reaction.remove", json!({"target_type": "message", "target_id": target, "emoji": "heart", "member_id": kai})),
    ];
    for (kind, payload) in read {
        assert_eq!(check(kind, payload.clone()), None, "{kind} {payload}");
    }
    // through ingest: refused, and nothing is stored as speech by nobody
    let id = w.id();
    let (code, why) = w.refusal(
        &a,
        "message.send",
        &format!("space:{space}"),
        &id,
        json!({"channel_id": kept, "authors": [], "member_id": kai, "text": "x", "entities": []}),
    );
    assert_eq!(code, "forbidden", "{why}");
    assert_eq!(w.count("SELECT count(*) FROM message WHERE id = ?1", &[&id]), 0);
}

/// D3 r5 Astra 3: a thread has its root channel's permissions however deep it is nested. The
/// permission SQL followed one parent, so a thread under a thread fell back to the first thread's
/// own row and the root's account deny was lost, both for writing and for who a message there may
/// notify (the recipient filter uses the same rule).
#[test]
fn a_nested_shared_thread_keeps_its_root_channels_denial() {
    let mut w = World::new();
    let owner = w.account("system", "owner");
    let denied_account = w.account("person", "denied");
    let allowed_account = w.account("person", "allowed");
    let space = w.space(&owner, "shared", "Shared");
    w.join(&owner, &space, &denied_account);
    w.join(&owner, &space, &allowed_account);
    let speaker = w.member(&owner, "Ivy");
    let dee = w.member(&denied_account, "Dee");
    let al = w.member(&allowed_account, "Al");
    let scope = format!("space:{space}");
    let root = w.channel(&owner, &space, "text", "root", json!({}));
    w.op(
        &owner,
        "channel.set_permission",
        &scope,
        &root,
        json!({"target_type": "account", "target_id": denied_account, "allow": [], "deny": ["view"]}),
    );
    let first = w.say(&owner, &space, &root, &[&speaker], "start");
    let thread = w.channel(&owner, &space, "thread", "first", json!({"parent_message_id": first}));
    let second = w.say(&owner, &space, &thread, &[&speaker], "continue");
    let nested = w.channel(&owner, &space, "thread", "second", json!({"parent_message_id": second}));
    for channel in [&root, &thread, &nested] {
        for perm in ["view", "send"] {
            assert!(
                !chorus_server::access::rights::can(&w.c, &denied_account, channel, perm).unwrap(),
                "{perm} in {channel}: root deny"
            );
            assert!(
                chorus_server::access::rights::can(&w.c, &allowed_account, channel, perm).unwrap(),
                "{perm} in {channel}: control"
            );
        }
    }
    let why = denied(&w, &denied_account, &space, &nested, &dee);
    assert!(why.as_deref().is_some_and(|w| w.contains("permission")), "a denied write: {why:?}");
    assert_eq!(denied(&w, &allowed_account, &space, &nested, &al), None, "the allowed account writes");
    // a message in the nested thread mentioning both accounts' members notifies only the allowed one
    let message = w.id();
    let mut al_mention = World::mention(&al);
    al_mention["offset"] = json!(5);
    w.op(
        &owner,
        "message.send",
        &scope,
        &message,
        json!({"channel_id": nested, "authors": [speaker], "text": "@Dee @Al",
               "entities": [World::mention(&dee), al_mention]}),
    );
    let total = |w: &World, account: &str| {
        w.count("SELECT count(*) FROM notification WHERE recipient_account_id = ?1", &[&account.to_string()])
    };
    assert_eq!(total(&w, &denied_account), 0, "no notification for the denied account");
    assert_eq!(w.queued(&allowed_account, "mention").len(), 1, "control: the allowed account is mentioned");
}

/// D-271 (owner, 2026-11-22; Opus r5 M1): an archived or deleted channel, a deleted space and a
/// thread whose parent message was erased are read-only for everyone, a write that raced the change
/// included. The refusal has its own code and says what happened, never the exclusion text, in
/// both write paths: an account with no exclusion (the shortcut) and one with an unrelated one.
#[test]
fn a_closed_chat_is_read_only_for_everyone_with_its_reason() {
    const ARCHIVED: &str = "This channel was archived";
    const DELETED: &str = "This channel was deleted";
    const SPACE: &str = "This space was deleted";
    const PARENT: &str = "The message this thread belongs to was deleted";
    for damage in ["archived", "deleted", "deleted space", "erased parent"] {
        let mut w = World::new();
        let owner = w.account("system", "owner");
        let person = w.account("person", "person");
        let space = w.space(&owner, "shared", "Shared");
        w.join(&owner, &space, &person);
        let ivy = w.member(&owner, "Ivy");
        let pat = w.member(&person, "Pat");
        let scope = format!("space:{space}");
        let room = w.channel(&owner, &space, "text", "room", json!({}));
        let other = w.channel(&owner, &space, "text", "other", json!({}));
        // the owner's write takes the resolving path: an exclusion elsewhere
        w.pref(&owner, &format!("chat_exclude:{other}"), json!([ivy]));
        let first = w.say(&person, &space, &room, &[&pat], "start");
        let thread = w.channel(&owner, &space, "thread", "first", json!({"parent_message_id": first}));
        let second = w.say(&person, &space, &thread, &[&pat], "continue");
        let nested = w.channel(&owner, &space, "thread", "second", json!({"parent_message_id": second}));
        let (targets, text) = match damage {
            "archived" => {
                w.op(&owner, "channel.archive", &scope, &room, json!({}));
                (vec![&room, &thread, &nested], ARCHIVED)
            }
            "deleted" => {
                w.op(&owner, "channel.delete", &scope, &room, json!({}));
                (vec![&room, &thread, &nested], DELETED)
            }
            "deleted space" => {
                w.op(&owner, "space.delete", &scope, &space, json!({}));
                (vec![&room, &thread, &nested], SPACE)
            }
            "erased parent" => {
                w.c.execute("DELETE FROM message WHERE id = ?1", [&first]).unwrap();
                (vec![&thread, &nested], PARENT)
            }
            _ => unreachable!(),
        };
        for (account, member) in [(&owner, &ivy), (&person, &pat)] {
            for target in &targets {
                let id = w.id();
                let (code, why) = w.refusal(
                    account,
                    "message.send",
                    &scope,
                    &id,
                    json!({"channel_id": target, "authors": [member], "text": "late", "entities": []}),
                );
                // review r4 high 1: a parent row deleted without a tombstone is the never-arrived
                // case, which D-480 answers with the live destination-channel hold
                let expected = if damage == "erased parent" {
                    ("unknown_parent", perm_text("message.send"))
                } else {
                    (READ_ONLY, text)
                };
                assert_eq!((code.as_str(), why.as_str()), expected, "{damage}: a send into {target}");
            }
        }
        if damage != "erased parent" {
            // an edit and a reaction on a message already there are refused the same way
            let edit = json!({"message_id": second, "text": "changed", "entities": [], "authors": [pat]});
            let (code, why) = w.refusal(&person, "message.edit", &scope, &second, edit);
            assert_eq!((code.as_str(), why.as_str()), (READ_ONLY, text), "{damage}: an edit");
            let reaction = json!({"target_type": "message", "target_id": second, "emoji": "heart", "member_id": pat});
            let (code, why) = w.refusal(&person, "reaction.add", &scope, &second, reaction);
            assert_eq!((code.as_str(), why.as_str()), (READ_ONLY, text), "{damage}: a reaction");
        }
        if damage != "deleted space" {
            // control: the space's other room still takes writes
            let id = w.id();
            w.op(&person, "message.send", &scope, &id, json!({"channel_id": other, "authors": [pat], "text": "ok"}));
        }
    }
}

/// D3 r5 Opus M2: a text-only edit keeps the message's stored attribution, so it puts new words
/// under whoever the message is by. Those members must still be allowed to speak in the chat: an
/// edit of Kai's message in a room Kai is excluded from (D-264), or of June's in a chat re-kept to
/// Kai alone (D-098), would otherwise show new words under a member the chat refuses.
#[test]
fn a_body_edit_cannot_put_words_under_a_refused_member() {
    // D-264: a shared room with Kai excluded after Kai wrote there
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let space = w.space(&a, "shared", "Shared");
    let room = w.channel(&a, &space, "text", "room", json!({}));
    let by_kai = w.say(&a, &space, &room, &[&kai], "kai's words");
    let by_june = w.say(&a, &space, &room, &[&june], "june's words");
    w.pref(&a, &format!("chat_exclude:{room}"), json!([kai]));
    let scope = format!("space:{space}");
    let body = |message: &str| json!({"message_id": message, "text": "new words", "entities": []});
    let why = w.refused(&a, "message.edit", &scope, &by_kai, body(&by_kai));
    assert!(why.contains(EXCLUDED), "D-264: new words under excluded Kai: {why}");
    assert_eq!(stored(&w, &by_kai).0, "kai's words");
    w.op(&a, "message.edit", &scope, &by_june, body(&by_june));
    assert_eq!(stored(&w, &by_june).0, "new words", "control: June may still fix her typo");

    // D-098: a DM chat re-kept from [Kai, June] to [Kai]
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let chat = w.private_channel(&a, &space, "Kept", &[&kai, &june]);
    let by_kai = w.say(&a, &space, &chat, &[&kai], "kai's words");
    let by_june = w.say(&a, &space, &chat, &[&june], "june's words");
    let scope = format!("space:{space}");
    w.op(&a, "channel.set", &scope, &chat, json!({"member_ids": [kai]}));
    let why = w.refused(&a, "message.edit", &scope, &by_june, body(&by_june));
    assert!(why.contains(KEPT), "D-098: new words under June in Kai's chat: {why}");
    assert_eq!(stored(&w, &by_june).0, "june's words");
    w.op(&a, "message.edit", &scope, &by_kai, body(&by_kai));
    assert_eq!(stored(&w, &by_kai).0, "new words", "control: Kai may still edit Kai's message");
    // a segment-only edit keeps the stored authors too: Kai's segment can't keep June's name on top
    let segments = json!({"message_id": by_june, "text": "new words", "entities": [],
        "segments": [{"offset": 0, "length": 9, "authors": [kai]}]});
    let why = w.refused(&a, "message.edit", &scope, &by_june, segments);
    assert!(why.contains(KEPT), "the stored authors [June] are still the message's: {why}");
}

/// D3 r5 Opus L4: the consumer matrix for shared spaces, both write paths. `a` has an exclusion
/// that applies to the chain (Kai, on the root), so its writes resolve (the slow path); `b` has none,
/// so its writes take the indexed shortcut. Every damage is driven through ingest and the exact
/// code and text are asserted, with the notification and policy consumers beside them. A malformed
/// list has no effect in a shared space (D-155), except that a nested malformed thread keeps the
/// narrower rule for an account an exclusion applies to.
#[test]
fn closed_nested_shared_chats_refuse_each_access_consumer() {
    for damage in [
        "archived",
        "deleted",
        "malformed",
        "malformed root",
        "cycle",
        "missing parent",
        "deleted space",
        "other space",
    ] {
        let mut w = World::new();
        let a = w.account("system", "a");
        let b = w.account("person", "b");
        let space = w.space(&a, "shared", "Shared");
        w.join(&a, &space, &b);
        let kai = w.member(&a, "Kai");
        let june = w.member(&a, "June");
        let robin = w.member(&b, "Robin");
        let scope = format!("space:{space}");
        let root = w.channel(&a, &space, "text", "root", json!({}));
        let first = w.say(&a, &space, &root, &[&june], "start");
        let thread = w.channel(&a, &space, "thread", "first", json!({"parent_message_id": first}));
        let second = w.say(&a, &space, &thread, &[&june], "continue");
        let nested = w.channel(&a, &space, "thread", "second", json!({"parent_message_id": second}));
        let by_june = w.say(&a, &space, &nested, &[&june], "june's");
        let by_robin = w.say(&b, &space, &nested, &[&robin], "robin's");
        w.pref(&a, &format!("chat_exclude:{root}"), json!([kai]));
        w.pref(&a, &format!("notify_channel:{nested}"), json!("all"));
        match damage {
            "archived" => drop(w.op(&a, "channel.archive", &scope, &root, json!({}))),
            "deleted" => drop(w.op(&a, "channel.delete", &scope, &root, json!({}))),
            "malformed" => {
                w.c.execute("UPDATE channel SET member_ids = '{}' WHERE id = ?1", [&thread]).unwrap();
            }
            "malformed root" => {
                w.c.execute("UPDATE channel SET member_ids = '{}' WHERE id = ?1", [&root]).unwrap();
            }
            "cycle" => {
                w.c.execute("UPDATE channel SET parent_message_id = ?2 WHERE id = ?1", [&thread, &by_june]).unwrap();
            }
            "missing parent" => {
                w.c.execute("DELETE FROM message WHERE id = ?1", [&first]).unwrap();
            }
            "deleted space" => drop(w.op(&a, "space.delete", &scope, &space, json!({}))),
            "other space" => {
                let other = w.space(&a, "shared", "Other");
                let room = w.channel(&a, &other, "text", "other", json!({}));
                let message = w.say(&a, &other, &room, &[&june], "wrong space");
                w.c.execute("UPDATE channel SET parent_message_id = ?2 WHERE id = ?1", [&thread, &message]).unwrap();
            }
            _ => unreachable!(),
        }
        let read_only = !closed_reason(damage, "").is_empty();
        let at = w.at();
        // the policy consumers
        for account in [&a, &b] {
            let policy = chorus_server::access::identity::policy(&w.c, account, &nested, at).unwrap();
            if read_only {
                assert_eq!(
                    chorus_server::access::identity::kept(&w.c, account, &nested, chorus_server::now_ms()).unwrap(),
                    Kept::Closed,
                    "{damage}"
                );
                assert_eq!(policy.speakers, chorus_core::identity::access::Speakers::Closed, "{damage}");
            } else {
                assert_ne!(
                    chorus_server::access::identity::kept(&w.c, account, &nested, chorus_server::now_ms()).unwrap(),
                    Kept::Closed,
                    "{damage}"
                );
            }
        }
        // the write consumers, through ingest: (writer, its member, a message of its own)
        for (writer, member, own) in [(&a, &june, &by_june), (&b, &robin, &by_robin)] {
            let shapes = [
                (
                    "message.send",
                    w.id(),
                    json!({"channel_id": nested, "authors": [member], "text": "x", "entities": []}),
                ),
                ("message.send", w.id(), json!({"channel_id": nested, "authors": [], "text": "x", "entities": []})),
                ("message.forward", w.id(), json!({"channel_id": nested, "authors": [member]})),
                ("message.edit", own.clone(), json!({"message_id": own, "text": "edited", "entities": []})),
                (
                    "reaction.add",
                    own.clone(),
                    json!({"target_type": "message", "target_id": own, "emoji": "heart", "member_id": member}),
                ),
            ];
            for (kind, entity, payload) in shapes {
                let unattributed = payload.get("authors").is_some_and(|v| v == &json!([]));
                // the slow path keeps a nested chain with a malformed list anywhere in it closed for
                // `a`, whose exclusion applies (`server_chat_policy`); `b` has no speaker rule
                let narrowed = writer == &a && damage.starts_with("malformed");
                let expected = if read_only
                    && matches!(kind, "message.send" | "message.forward")
                    && matches!(damage, "missing parent" | "cycle" | "other space")
                {
                    // D-480: the destination channel's chain cannot be walked, so the channel is
                    // hidden and the send holds — the same answer a never-seen channel gets.
                    Some(("unknown_parent", perm_text(kind)))
                } else if read_only && damage == "missing parent" {
                    // review r4 high 1: the deletion reason needs a purge tombstone; a raw-deleted
                    // parent row is the never-arrived case and takes 2.3's kind-specific text
                    Some(("forbidden", perm_text(kind)))
                } else if read_only {
                    Some((READ_ONLY, closed_reason(damage, "")))
                } else if narrowed || (writer == &a && unattributed) {
                    Some(("forbidden", EXCLUDED_FULL))
                } else {
                    None
                };
                if let Some((code, text)) = expected {
                    let (got_code, got) = w.refusal(writer, kind, &scope, &entity, payload.clone());
                    assert_eq!(
                        (got_code.as_str(), got.as_str()),
                        (code, text),
                        "{damage}: {kind} by {writer} {payload}"
                    );
                } else {
                    w.op(writer, kind, &scope, &entity, payload.clone());
                }
            }
        }
        // the notification consumer: a preserved message (as a restore replays it) queues nothing
        // for a read-only chain
        let mut preserved = send_op(&space, &nested, &robin, at);
        preserved.account_id = Some(b.clone());
        preserved.payload["entities"] = json!([World::mention(&june)]);
        chorus_server::activity::on_op(&w.c, &preserved, at).unwrap();
        let queued = w.count(
            "SELECT count(*) FROM notification WHERE source_op_id = ?1 AND recipient_account_id = ?2",
            &[&preserved.id, &a],
        );
        assert_eq!(queued > 0, !read_only, "{damage}: notified only while the chain is live");
    }
}
