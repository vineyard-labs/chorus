//! `docs/IDENTITY.md` §2's server rows for `polls.rs` (tallies and the nudge check) and
//! `access::write::owner::foreign_reference`, pinned as they are today.
//!
//! | call site | what it decides today, and from which inputs |
//! | --- | --- |
//! | `polls::recount` (after every `poll.vote`, a parent's delete/restore/visibility, or a close) | the counts-only tally of a poll, from the `poll_vote` rows whose **account can still read the parent now** (a vote by an account that left the space or lost the channel stops counting), each vote once, empty or invalid choices skipped. Nothing names a voter (D-086). An archived or deleted member's vote still counts (D-161). After a close the last tally is final: no later recount publishes (D-136). |
//! | `access::write::poll::denied` | whether a live `poll.nudge` is refused: a poll the author's account cannot read, a closed poll, a member or `by_member_id` that is not one of the account's own live members, the same member nudged in the last 4 hours (`nudge_cooldown`, with the wait), or more than 30 nudged names in an hour (`rate_limited`). A member who has already voted is not refused: the nudge just does not ring for them (`activity.rs`). |
//! | `access::write::owner::foreign_reference` | which payload ids must be the author's own: a `field.set_value`'s member and field, a `relationship.set`'s `from_member_id` and type, a highlight's profile, a `group.add_member`'s member, a `member_status` or `chat_exclude:` pref's member(s), and the attachment ids a message, edit, forward or post carries. An id the server does not know yet passes (an early offline reference). |

use crate::common;

use common::identity::{World, dm};
use serde_json::{Value, json};

const POLL: &str = r#"{"question": "Dinner?", "options": [{"id": "a", "text": "Soup"}, {"id": "b", "text": "Rice"}], "multiple": true}"#;

fn tally(w: &World, poll: &str) -> Value {
    w.c.query_row(
        "SELECT json_object('counts', json(counts), 'voters', voters) FROM poll_tally WHERE poll_id = ?1",
        [poll],
        |r| r.get::<_, String>(0),
    )
    .map(|s| serde_json::from_str(&s).unwrap())
    .unwrap_or(Value::Null)
}

/// Counts only; a withdrawn vote stops counting; an archived voter still counts; an account that
/// left stops counting; and a closed poll's last tally is final.
#[test]
fn a_tally_counts_the_votes_whose_account_can_still_read_the_poll() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("system", "b");
    let space = w.space(&a, "shared", "Garden");
    w.join(&a, &space, &b);
    let general = w.channel(&a, &space, "text", "general", json!({}));
    let kai = w.member(&a, "Kai");
    let robin = w.member(&b, "Robin");
    let _robin_too = w.member(&b, "Robin's other");
    let at = w.at();
    let poll = w.say_at(
        &a,
        &space,
        &general,
        &[&kai],
        "Dinner?",
        at,
        json!({"poll": serde_json::from_str::<Value>(POLL).unwrap()}),
    );
    let vote = |w: &mut World, who: &str, member: &str, choices: Value| {
        let scope = format!("account:{who}");
        w.op(who, "poll.vote", &scope, &poll, json!({"member_id": member, "choices": choices}));
    };
    vote(&mut w, &b, &robin, json!(["a"]));
    vote(&mut w, &a, &kai, json!(["b"]));
    assert_eq!(tally(&w, &poll), json!({"counts": {"a": 1, "b": 1}, "voters": 2}));

    // A withdrawn vote is no vote.
    vote(&mut w, &b, &robin, json!([]));
    assert_eq!(tally(&w, &poll), json!({"counts": {"a": 0, "b": 1}, "voters": 1}));
    vote(&mut w, &b, &robin, json!(["a", "b"]));
    assert_eq!(tally(&w, &poll), json!({"counts": {"a": 1, "b": 2}, "voters": 2}), "multiple choice counts both");

    // An archived member's vote still counts; the next recount recomputes with it.
    w.archive(&b, &robin);
    vote(&mut w, &a, &kai, json!(["a"]));
    assert_eq!(tally(&w, &poll)["voters"], 2, "an archived member's vote still counts");

    // An account that left the space can no longer read the poll, so its vote stops counting.
    let scope = format!("space:{space}");
    w.op(&b, "space.leave", &scope, &space, json!({"account_id": b}));
    vote(&mut w, &a, &kai, json!(["b"]));
    assert_eq!(tally(&w, &poll), json!({"counts": {"a": 0, "b": 1}, "voters": 1}), "a departed voter's vote stops");

    // Closing publishes one last count and then nothing more changes.
    w.op(&a, "message.poll_close", &format!("space:{space}"), &poll, json!({"channel_id": general}));
    let final_tally = tally(&w, &poll);
    let why = w.refused(&a, "poll.vote", &format!("account:{a}"), &poll, json!({"member_id": kai, "choices": ["a"]}));
    assert!(why.contains("closed"), "{why}");
    assert_eq!(tally(&w, &poll), final_tally, "the closed poll's tally is final");
}

/// A nudge may name only the account's own live members, once per member per four hours, and no
/// more than thirty in an hour.
#[test]
fn a_nudge_is_limited_to_own_members_and_the_cooldown() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let space = w.space(&a, "shared", "Garden");
    w.join(&a, &space, &b);
    let general = w.channel(&a, &space, "text", "general", json!({}));
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let robin = w.member(&b, "Robin");
    let at = w.at();
    let poll = w.say_at(
        &a,
        &space,
        &general,
        &[&kai],
        "Dinner?",
        at,
        json!({"poll": serde_json::from_str::<Value>(POLL).unwrap()}),
    );
    let nudge = |w: &mut World, members: Value| -> String {
        let at = w.at();
        let scope = format!("account:{a}");
        let (ack, new) = chorus_server::ingest::op_as(
            &w.c,
            &a,
            "phone",
            "poll.nudge",
            &scope,
            Some(&poll),
            json!({"member_ids": members}),
            at,
            None,
        )
        .unwrap();
        if new.is_some() {
            return String::new();
        }
        ack.error.map(|e| e.code).unwrap_or_default()
    };
    assert_eq!(nudge(&mut w, json!([kai])), "", "the first nudge is fine");
    assert_eq!(nudge(&mut w, json!([kai])), "nudge_cooldown");
    assert_eq!(nudge(&mut w, json!([june])), "", "another member is fine");
    // A member who is not the account's own is refused.
    assert_eq!(nudge(&mut w, json!([robin])), "forbidden");
    // Thirty nudged names in an hour is the cap; this one nudge fills it, so one more does not fit.
    let mut many = Vec::new();
    for i in 0..28 {
        many.push(w.member(&a, &format!("Extra {i}")));
    }
    let ids: Vec<Value> = many.iter().map(|m| json!(m)).collect();
    assert_eq!(nudge(&mut w, json!(ids)), "", "up to the cap fits");
    let one = w.member(&a, "One more");
    assert_eq!(nudge(&mut w, json!([one])), "rate_limited");
}

/// `foreign_reference`: the ids a payload must own; an id the server has not seen yet passes, and a
/// relationship's target is not checked today.
#[test]
fn payload_ids_must_be_the_authors_own() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let kai = w.member(&a, "Kai");
    let robin = w.member(&b, "Robin");
    let a_field = w.id();
    let scope_a = format!("account:{a}");
    w.op(&a, "field.define", &scope_a, &a_field, json!({"name": "Role", "type": "text"}));
    let b_field = w.id();
    let scope_b = format!("account:{b}");
    w.op(&b, "field.define", &scope_b, &b_field, json!({"name": "Role", "type": "text"}));
    let kind = w.id();
    w.op(&a, "reltype.set", &scope_a, &kind, json!({"name": "partner"}));
    let b_kind = w.id();
    w.op(&b, "reltype.set", &scope_b, &b_kind, json!({"name": "partner"}));

    let value = w.id();
    let why = w.refused(
        &a,
        "field.set_value",
        &scope_a,
        &value,
        json!({"member_id": robin, "field_id": a_field, "value": "x"}),
    );
    assert!(why.contains("member belongs to another account"), "{why}");
    let why = w.refused(
        &a,
        "field.set_value",
        &scope_a,
        &value,
        json!({"member_id": kai, "field_id": b_field, "value": "x"}),
    );
    assert!(why.contains("field belongs to another account"), "{why}");
    w.op(&a, "field.set_value", &scope_a, &value, json!({"member_id": kai, "field_id": a_field, "value": "x"}));

    // A relationship's `from_member_id` and type are checked…
    let rel = w.id();
    let why = w.refused(
        &a,
        "relationship.set",
        &scope_a,
        &rel,
        json!({"from_member_id": robin, "to_kind": "external", "to_label": "x", "type_id": kind,
               "visibility": {"mode": "private"}}),
    );
    assert!(why.contains("member belongs to another account"), "{why}");
    let why = w.refused(
        &a,
        "relationship.set",
        &scope_a,
        &rel,
        json!({"from_member_id": kai, "to_kind": "external", "to_label": "x", "type_id": b_kind,
               "visibility": {"mode": "private"}}),
    );
    assert!(why.contains("relationship type belongs to another account"), "{why}");
    // …and its target is checked only by the profile-visibility rule, not by `foreign_reference`:
    // once that member's profile is open to the author, another account's member can be a target.
    // TODAY, NOT NECESSARILY RIGHT: IDENTITY.md §2, the `access::write::owner::foreign_reference` row — the
    // resolver's slice adds "also relation ends, composition parts, remap members, exclusions,
    // follow_layers", so this write becomes a refusal.
    w.visible(&b, &robin, json!({"mode": "server"}), json!({}));
    w.op(
        &a,
        "relationship.set",
        &scope_a,
        &rel,
        json!({"from_member_id": kai, "to_kind": "member", "to_id": robin, "type_id": kind,
               "visibility": {"mode": "private"}}),
    );

    // Putting another account's member into one's own group is refused; taking it out is not.
    let group = w.group(&a, "Garden", "group");
    let why = w.refused(&a, "group.add_member", &scope_a, &group, json!({"member_id": robin}));
    assert!(why.contains("member belongs to another account"), "{why}");
    w.op(&a, "group.remove_member", &scope_a, &group, json!({"member_id": robin}));
    // A member's state is about the account's own members.
    let status = w.id();
    let why = w.refused(
        &a,
        "pref.set",
        &scope_a,
        &status,
        json!({"device": "", "key": format!("member_status:{robin}"), "value": {"text": "tired"}}),
    );
    assert!(why.contains("member belongs to another account"), "{why}");
    // An id the server has not seen yet passes (it may be an offline member on its way).
    let unknown = w.id();
    w.op(&a, "group.add_member", &scope_a, &group, json!({"member_id": unknown}));

    // Chat exclusions (D-189/D-264) name only this account's own members; unknown ids pass, and
    // the shape check runs before ownership (a malformed value is bad_request, not forbidden).
    let chat = w.id();
    let key = format!("chat_exclude:{chat}");
    let excl = |w: &mut World, value: Value| {
        let id = w.id();
        w.refusal(&a, "pref.set", &scope_a, &id, json!({"device": "", "key": key, "value": value}))
    };
    let (code, why) = excl(&mut w, json!([robin]));
    assert_eq!(code, "forbidden", "foreign chat_exclude member: {why}");
    assert!(why.contains("member belongs to another account"), "{why}");
    let (code, why) = excl(&mut w, json!([robin, 7]));
    assert_eq!(code, "bad_request", "shape precedes ownership: {why}");
    assert!(why.contains("chat_exclude"), "{why}");
    assert!(!why.contains("another account"), "ownership detail leaked before shape: {why}");
    let (code, why) = excl(&mut w, json!("not-a-list"));
    assert_eq!(code, "bad_request", "{why}");
    assert!(why.contains("chat_exclude"), "{why}");
    let id = w.id();
    let (code, why) =
        w.refusal(&a, "pref.set", &scope_a, &id, json!({"device": "", "key": "chat_exclude:", "value": []}));
    assert_eq!(code, "bad_request", "empty channel suffix: {why}");
    // Own members, duplicates, the empty list and the null reset are accepted; unknown ids pass.
    w.pref(&a, &key, json!([kai, kai, unknown]));
    w.pref(&a, &key, json!([]));
    w.pref(&a, &key, json!(null));

    // An attachment another account owns cannot be named by a message here.
    let attachment = w.id();
    w.c.execute(
        "INSERT INTO attachment(id, account_id, blob_hash, created_at) VALUES (?1, ?2, 'hash', 0)",
        rusqlite::params![attachment, b],
    )
    .unwrap();
    let (space, general) = dm(&mut w, &a, &b);
    let id = w.id();
    let why = w.refused(
        &a,
        "message.send",
        &format!("space:{space}"),
        &id,
        json!({"channel_id": general, "authors": [kai], "text": "x", "attachments": [attachment]}),
    );
    assert!(why.contains("attachment"), "{why}");
}
