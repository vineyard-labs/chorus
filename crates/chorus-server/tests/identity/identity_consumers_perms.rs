//! `docs/IDENTITY.md` §2's server rows for `perms.rs`, pinned as they are today.
//!
//! | call site | what it decides today, and from which inputs |
//! | --- | --- |
//! | `perms::listed_in` | the members of the **speaking** account named in a channel's `member_ids`, in list order, and only when the channel's space is a `dm` space (a thread uses its parent message's channel). A listed id whose member row belongs to another account, or does not exist, is dropped; archived and deleted members are **not** dropped here. Stored JSON that is not valid reads as an empty list, i.e. no restriction at all. |
//! | `perms::with_parts` (gone since I3f r2: the kept set is core's `kept_open`, `chat_at`'s own, asked by `ChatReader::kept_chat_rule`; the rule below is what its `see` reach answers) | every listed member who is a subsystem (pref `member_subsystem:<id>` → a live `subsystem` group) includes that group's present, live, non-archived members, to any depth, in member-id order, each once. Never upward: a listed part does not include its subsystem. |
//! | `perms::kept_answer` | (Batch 1 Site 1) stage 4's explicit open, members, or closed notification policy. |
//! | `perms::private_chat` | (Batch 1 Site 2) stage 4's `ChatPolicy.speakers` for each attribution the op's projector stores (a message's authors and each segment's, after an edit's fold over the stored rows; a reaction's `member_id`) in a DM chat or a chat with an exclusion (D-264); the `member_ids` editing rule stays, only in a `dm` space (D-155). |
//! | `perms::write_denied` | answers `read_only` first (D-271: an archived or deleted chain, a deleted space, an erased thread parent), then calls `private_chat` for every non-internal space (D-264); `member_ids` in a shared space is still an ordinary channel. |
//!
//! The rewiring (`IDENTITY.md` §2: stage 4 `ChatAccess.kept`, "lineage-read list, reached back
//! through `see`") must not change any answer below. Every case goes through the real ingest
//! path, so these are the refusals a device gets.

use crate::common;

use chorus_server::perms;
use common::identity::{World, dm};
use serde_json::json;

/// The refusal every wrong speaker gets in a kept chat (the wording §2 says must not change).
const KEPT: &str = "this private chat is kept to some of your members";

fn kept(w: &World, account: &str, channel: &str) -> Vec<String> {
    match chorus_server::access::identity::kept(&w.c, account, channel, chorus_server::now_ms()).unwrap() {
        perms::Kept::Open => Vec::new(),
        perms::Kept::Members(members) => members.as_slice().to_vec(),
        perms::Kept::Closed => panic!("expected a live chat"),
    }
}

/// Push a message that must be refused, and answer why.
fn refused_speaker(w: &mut World, who: &str, space: &str, channel: &str, author: &str) -> String {
    let id = w.id();
    w.refused(
        who,
        "message.send",
        &format!("space:{space}"),
        &id,
        json!({"channel_id": channel, "authors": [author], "text": "x", "entities": []}),
    )
}

fn say(w: &mut World, who: &str, space: &str, channel: &str, author: &str) {
    w.say(who, space, channel, &[author], "x");
}

/// D-110: a chat kept to a subsystem is kept to everyone inside it, to any depth, and to nobody
/// above a part.
#[test]
fn a_listed_subsystem_includes_its_parts_to_any_depth_but_never_upward() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    // Garden (subsystem) → Moss (subsystem) → Fern → June: three levels of expansion.
    let (garden, garden_group) = w.subsystem_named(&a, "Garden");
    let (moss, moss_group) = w.subsystem_named(&a, "Moss");
    let fern = w.member(&a, "Fern");
    let june = w.member(&a, "June");
    w.group_member(&a, &garden_group, &moss);
    w.group_member(&a, &moss_group, &fern);
    let fern_group = w.group(&a, "Fern's", "subsystem");
    w.subsystem(&a, &fern, &fern_group);
    w.group_member(&a, &fern_group, &june);

    let chat = w.private_channel(&a, &space, "Garden", &[&garden]);
    assert_eq!(
        kept(&w, &a, &chat),
        vec![garden.clone(), moss.clone(), fern.clone(), june.clone()],
        "the listed member first, then each subsystem's present members in member-id order"
    );
    for who in [&garden, &moss, &fern, &june] {
        say(&mut w, &a, &space, &chat, who);
    }
    // The peer's own account is not kept at all: its members speak freely there.
    let robin = w.member(&b, "Robin");
    say(&mut w, &b, &space, &chat, &robin);
    // A member outside the tree may not.
    let july = w.member(&a, "July");
    assert!(refused_speaker(&mut w, &a, &space, &chat, &july).contains(KEPT));

    // Never upward: a chat kept to Fern does not include Moss or Garden.
    let only_fern = w.private_channel(&a, &space, "Fern", &[&fern]);
    assert_eq!(kept(&w, &a, &only_fern), vec![fern.clone(), june.clone()]);
    for who in [&garden, &moss] {
        assert!(refused_speaker(&mut w, &a, &space, &only_fern, who).contains(KEPT), "{who} reached up");
    }
    say(&mut w, &a, &space, &only_fern, &fern);
    say(&mut w, &a, &space, &only_fern, &june);
}

/// D-521: any number of members may contain one subsystem group (a dual's halves share theirs).
/// A chat kept to either container includes everyone inside, never the other container; a chat
/// kept to a part includes neither container.
#[test]
fn two_containers_of_one_group_each_include_its_parts_d521() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let (foxglove, group) = w.subsystem_named(&a, "Foxglove");
    let san_tiago = w.member(&a, "San Tiago");
    w.subsystem(&a, &san_tiago, &group);
    let ivy = w.member(&a, "Ivy");
    let wren = w.member(&a, "Wren");
    w.group_member(&a, &group, &ivy);
    w.group_member(&a, &group, &wren);
    let mut inside = [ivy.clone(), wren.clone()];
    inside.sort();

    for (container, other) in [(&foxglove, &san_tiago), (&san_tiago, &foxglove)] {
        let chat = w.private_channel(&a, &space, "kept", &[container]);
        let mut want = vec![container.clone()];
        want.extend(inside.iter().cloned());
        assert_eq!(kept(&w, &a, &chat), want, "a chat kept to {container} includes the shared group's parts");
        for who in [container, &ivy, &wren] {
            say(&mut w, &a, &space, &chat, who);
        }
        assert!(refused_speaker(&mut w, &a, &space, &chat, other).contains(KEPT), "never sideways to {other}");
    }

    let only_ivy = w.private_channel(&a, &space, "Ivy", &[&ivy]);
    assert_eq!(kept(&w, &a, &only_ivy), vec![ivy.clone()]);
    for who in [&foxglove, &san_tiago] {
        assert!(refused_speaker(&mut w, &a, &space, &only_ivy, who).contains(KEPT), "{who} reached up");
    }
}

/// Parts count only while they are present in the subsystem's group and live: a part taken out of
/// the group, an archived part and a deleted part are not kept.
#[test]
fn a_part_taken_out_archived_or_deleted_is_not_kept() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let (garden, group) = w.subsystem_named(&a, "Garden");
    let moss = w.member(&a, "Moss");
    let fern = w.member(&a, "Fern");
    let june = w.member(&a, "June");
    let kai = w.member(&a, "Kai");
    for m in [&moss, &fern, &june, &kai] {
        w.group_member(&a, &group, m);
    }
    let scope = format!("account:{a}");
    w.op(&a, "group.remove_member", &scope, &group, json!({"member_id": fern}));
    w.archive(&a, &june);
    w.delete(&a, &kai);

    let chat = w.private_channel(&a, &space, "Garden", &[&garden]);
    assert_eq!(kept(&w, &a, &chat), vec![garden.clone(), moss.clone()]);
    say(&mut w, &a, &space, &chat, &moss);
    for who in [&fern, &june, &kai] {
        assert!(refused_speaker(&mut w, &a, &space, &chat, who).contains(KEPT), "{who} was kept");
    }
}

/// A subsystem pref that names a group of another kind, a deleted group, or a group the account
/// does not own expands to nobody: only the listed member itself is kept.
#[test]
fn only_a_live_owned_subsystem_group_expands() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let member = w.member(&a, "Garden");
    let inside = w.member(&a, "Moss");
    let chat = w.private_channel(&a, &space, "Garden", &[&member]);
    assert_eq!(kept(&w, &a, &chat), vec![member.clone()], "no pref yet: just the listed member");

    // A group of the wrong kind.
    let plain = w.group(&a, "Plain", "group");
    w.group_member(&a, &plain, &inside);
    w.subsystem(&a, &member, &plain);
    assert_eq!(kept(&w, &a, &chat), vec![member.clone()]);

    // A subsystem group, then the same group deleted.
    let subsystem = w.group(&a, "Garden's", "subsystem");
    w.group_member(&a, &subsystem, &inside);
    w.subsystem(&a, &member, &subsystem);
    assert_eq!(kept(&w, &a, &chat), vec![member.clone(), inside.clone()]);
    let scope = format!("account:{a}");
    w.op(&a, "group.delete", &scope, &subsystem, json!({}));
    assert_eq!(kept(&w, &a, &chat), vec![member.clone()], "a deleted group expands to nobody");
}

/// A listed id that belongs to another account, or no account at all, never restricts the
/// speaker: the list holds only this account's members that the server can see.
#[test]
fn a_foreign_or_unknown_listed_member_never_restricts() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("system", "b");
    let (space, general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let robin = w.member(&b, "Robin");
    // Written directly: naming an outsider's member is refused at ingest (the next test), so this
    // is the stored state only a restore or a stale row could leave behind.
    w.c.execute(
        "UPDATE channel SET member_ids = ?2 WHERE id = ?1",
        rusqlite::params![general, json!([robin, "not-a-member-id"]).to_string()],
    )
    .unwrap();
    assert_eq!(kept(&w, &a, &general), Vec::<String>::new());
    assert_eq!(kept(&w, &b, &general), vec![robin.clone()]);
    // Nothing is kept for A, so all of A's own members speak; B is kept to Robin.
    say(&mut w, &a, &space, &general, &kai);
    say(&mut w, &a, &space, &general, &june);
    say(&mut w, &b, &space, &general, &robin);
    let robin_alt = w.member(&b, "Robin's alias");
    assert!(refused_speaker(&mut w, &b, &space, &general, &robin_alt).contains(KEPT));
}

/// `listed_in` does not filter archived or deleted members, so a chat kept to a member that was
/// later archived or deleted still lets **that member** speak there; only the expansion of parts
/// skips them.
// TODAY, NOT NECESSARILY RIGHT: IDENTITY.md §2, the `perms::kept_to` row's "active members only"
// — today that applies to the expanded parts, not to the listed member itself.
#[test]
fn a_listed_member_who_is_archived_or_deleted_still_speaks() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let archived = w.member(&a, "Archived");
    let deleted = w.member(&a, "Deleted");
    let chat = w.private_channel(&a, &space, "Chat", &[&archived, &deleted]);
    w.archive(&a, &archived);
    w.delete(&a, &deleted);
    assert_eq!(kept(&w, &a, &chat), vec![archived.clone(), deleted.clone()]);
    say(&mut w, &a, &space, &chat, &archived);
    say(&mut w, &a, &space, &chat, &deleted);
}

/// A thread is kept as its parent message's channel: the kept set is the chat's, not the thread's
/// own (empty) `member_ids`.
#[test]
fn a_thread_uses_its_parent_messages_channel() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let chat = w.private_channel(&a, &space, "Kai", &[&kai]);
    let first = w.say(&a, &space, &chat, &[&kai], "hi");
    let thread = w.channel(&a, &space, "thread", "Thread", json!({"parent_message_id": first}));
    assert_eq!(kept(&w, &a, &thread), vec![kai.clone()]);
    assert!(refused_speaker(&mut w, &a, &space, &thread, &june).contains(KEPT));
    say(&mut w, &a, &space, &thread, &kai);
}

/// `member_ids` limits speech only in a `dm` space (D-155). The channel's kind is not what decides
/// it: an ordinary `text` channel in a DM is kept too, and a `member_dm` in the account's own
/// internal space is not.
#[test]
fn member_ids_limits_only_in_a_dm_space() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (dm_space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let text_kept = w.channel(&a, &dm_space, "text", "side", json!({"member_ids": [kai]}));
    assert_eq!(kept(&w, &a, &text_kept), vec![kai.clone()], "a dm space is enough");
    assert!(refused_speaker(&mut w, &a, &dm_space, &text_kept, &june).contains(KEPT));
    say(&mut w, &a, &dm_space, &text_kept, &kai);

    // The account's own internal space: a member_dm with the same list is not a D-098 chat.
    let own = common::identity::internal(&mut w, &a);
    let member_dm = w.channel(&a, &own, "member_dm", "Kai", json!({"member_ids": [kai]}));
    assert!(kept(&w, &a, &member_dm).is_empty(), "internal spaces are soft (D-097), not D-098");
    say(&mut w, &a, &own, &member_dm, &june);

    // A shared space with a member list is an ordinary channel too.
    let c = w.account("person", "c");
    let shared = w.space(&a, "shared", "Garden");
    w.join(&a, &shared, &c);
    let listed = w.channel(&a, &shared, "text", "Garden", json!({"member_ids": [kai]}));
    assert!(kept(&w, &a, &listed).is_empty());
    say(&mut w, &a, &shared, &listed, &june);
}

/// Only the account whose members they are changes its own entries in `member_ids`; the other side
/// may change its own, and a repeated `channel.create` is held to the same rule.
#[test]
fn only_an_account_changes_its_own_entries() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let robin = w.member(&b, "Robin");
    let chat = w.private_channel(&a, &space, "Kai", &[&kai]);
    let scope = format!("space:{space}");

    let why = w.refused(&b, "channel.set", &scope, &chat, json!({"member_ids": [june]}));
    assert!(why.contains("only an account changes"), "{why}");
    // Adding its own member is B's business, and A's listing must survive untouched.
    w.op(&b, "channel.set", &scope, &chat, json!({"member_ids": [kai, robin]}));
    assert_eq!(kept(&w, &a, &chat), vec![kai.clone()]);
    // A repeated create cannot clear them either (Create is an LWW upsert).
    let why = w.refused(
        &b,
        "channel.create",
        &scope,
        &chat,
        json!({"space_id": space, "kind": "member_dm", "name": "open", "member_ids": []}),
    );
    assert!(why.contains("only an account changes"), "{why}");
    // A's own change is fine, as long as B's entries stay as they are.
    w.op(&a, "channel.set", &scope, &chat, json!({"member_ids": [kai, june, robin]}));
    assert_eq!(kept(&w, &a, &chat), vec![kai.clone(), june.clone()]);
    say(&mut w, &a, &space, &chat, &june);
}

/// A listed member must belong to an account in this DM at all: naming an outsider's member is
/// refused, while a member the server does not have yet is left alone (an early reference).
#[test]
fn a_listed_member_must_belong_to_an_account_in_the_dm() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let c = w.account("system", "c");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let outsider = w.member(&c, "Outsider");
    let scope = format!("space:{space}");
    let id = w.id();
    let why = w.refused(
        &a,
        "channel.create",
        &scope,
        &id,
        json!({"space_id": space, "kind": "member_dm", "name": "x", "member_ids": [kai, outsider]}),
    );
    assert!(why.contains("accounts in it"), "{why}");
    // An id nobody has yet waits in the log like any early op.
    let unknown = w.id();
    let id = w.id();
    w.op(
        &a,
        "channel.create",
        &scope,
        &id,
        json!({"space_id": space, "kind": "member_dm", "name": "y", "member_ids": [unknown]}),
    );
}

/// Stored `member_ids` that is not a list of ids is never unrestricted: nothing is kept, and (since
/// Batch 1 Site 2 switched `private_chat` to stage 4) every speaker is refused, UI11b. Before the
/// switch this test called `say` and the message was accepted, which is the difference the resolver
/// closes.
#[test]
fn malformed_stored_membership_refuses_speakers() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    w.c.execute("UPDATE channel SET member_ids = ?2 WHERE id = ?1", rusqlite::params![general, r#"{"a": 1}"#]).unwrap();
    assert_eq!(
        chorus_server::access::identity::kept(&w.c, &a, &general, chorus_server::now_ms()).unwrap(),
        perms::Kept::Closed
    );
    let why = refused_speaker(&mut w, &a, &space, &general, &kai);
    assert!(why.contains(KEPT), "UI11b: {why}");
}

/// The speaker rule reads every place a message names a speaker: `authors`, each segment's
/// `authors`, and a reaction's `member_id`.
#[test]
fn every_speaker_field_is_checked() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let robin = w.member(&b, "Robin");
    let chat = w.private_channel(&a, &space, "Kai", &[&kai]);
    let scope = format!("space:{space}");

    let mut joint = json!({"channel_id": chat.clone(), "authors": [kai.clone()], "text": "us\nJune", "entities": []});
    joint["segments"] = json!([
        {"offset": 0, "length": 2, "authors": [kai]},
        {"offset": 3, "length": 4, "authors": [june]},
    ]);
    let id = w.id();
    let why = w.refused(&a, "message.send", &scope, &id, joint);
    assert!(why.contains(KEPT), "{why}");

    let m = w.say(&b, &space, &chat, &[&robin], "hey");
    let id = w.id();
    let why = w.refused(
        &a,
        "reaction.add",
        &scope,
        &id,
        json!({"target_type": "message", "target_id": m.clone(), "emoji": "💜", "member_id": june}),
    );
    assert!(why.contains(KEPT), "{why}");
    w.op(
        &a,
        "reaction.add",
        &scope,
        &m,
        json!({"target_type": "message", "target_id": m, "emoji": "💜", "member_id": kai}),
    );
    let _ = general;
}
