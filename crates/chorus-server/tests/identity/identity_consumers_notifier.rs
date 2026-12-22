//! `docs/IDENTITY.md` §2's server rows for `notifier.rs` and `space_fronts.rs`, pinned as they
//! are today.
//!
//! | call site | what it decides today, and from which inputs |
//! | --- | --- |
//! | `notifier::front_presence` | the presence a follower view starts from: a configured account's `resolved[front].notifications` (its `notification_layers`; unfiltered for Body, explicitly empty for a new front), an unconfigured account's live `front_interval` rows (every level, `present` included), nothing for a deleted or unavailable front, and only subjects the account owns (`fronts::owned_presence`). |
//! | `notifier::policies` | each member's `notify_policy` as stored; a member with none is announced to everyone. |
//! | `notifier::changes_policy` | which ops replan a pending reveal: `bucket.set` only when it carries `ceiling`; every `bucket.delete`/`bucket.assign`/`bucket.unassign`/`follow.set_ceiling`; a `pref.set` of `follow_ceiling` on the account (`device` empty); `member.set` with `notify_policy`; `account.set` with `settings.follow_ceiling`. |
//! | `notifier::queue_front_change` / `process_due` | the revealed view is the front's notification pool filtered by the follower's effective ceiling (`levels` for the original layers, `layers` for custom ones), with `announce` policies: `nobody` drops a member, `buckets` keeps them only for a follower in one, `hidden_subjects: someone` replaces a dropped member with a "Someone" entry. It changes only at `due_at`. |
//! | `space_fronts::view_now` / `on_change` / `process_due` | a shared space's view of a sharing account's **Body** front: the account's default ceiling (no bucket, no per-follow override) with its `fronts` grant list cleared, the same announce policies, no avatars, states or times. Names are snapshotted when a change is queued; the view changes only at `due_at`; switching sharing off or leaving deletes it. |
//! | `space_fronts::list` | `GET /spaces/{id}/fronts`: for a present member of a shared space only (`NotFound` otherwise), each other account that shares, with what was last revealed. |

use crate::common;

use chorus_core::op::Op;
use chorus_server::space_fronts;
use chorus_server::spaces::SpaceError;
use common::identity::{World, dm};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

/// The revealed follower view's entries (`follower_front_view.entries`), parsed.
fn revealed(w: &World, follower: &str, target: &str, front: &str) -> Vec<Value> {
    let raw: Option<String> =
        w.c.query_row(
            "SELECT entries FROM follower_front_view
             WHERE follower_account_id = ?1 AND target_account_id = ?2 AND front_id = ?3",
            params![follower, target, front],
            |r| r.get(0),
        )
        .optional()
        .unwrap();
    raw.and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok()).unwrap_or_default()
}

fn shown(w: &World, follower: &str, target: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = revealed(w, follower, target, "")
        .iter()
        .filter_map(|e| Some((e["subject_id"].as_str()?.to_string(), e["name"].as_str()?.to_string())))
        .collect();
    out.sort();
    out
}

fn policy(w: &mut World, account: &str, member: &str, value: Value) {
    let id = w.id();
    let scope = format!("account:{account}");
    w.op(account, "member.set", &scope, member, json!({"notify_policy": value}));
    let _ = id;
}

fn op(kind: &str, payload: Value) -> Op {
    use chorus_core::hlc::Hlc;
    Op {
        id: "0192f8c2-0000-7000-8000-0000000000ff".into(),
        kind: kind.into(),
        v: 1,
        scope: "account:0192f8c2-0000-7000-8000-0000000000a1".into(),
        entity_id: None,
        hlc: Hlc::new(0, 0, 1),
        device_at: 0,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: chorus_core::time::TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: Some("0192f8c2-0000-7000-8000-0000000000a1".into()),
        device_id: Some("phone".into()),
        occurred_at: Some(0),
        received_at: Some(0),
        unit: Vec::new(),
    }
}

/// A follower sees the front through their ceiling: the original `levels` only, and a member whose
/// `announce` policy says nobody is dropped (or replaced by "Someone" when the ceiling asks for
/// that).
#[test]
fn the_revealed_view_is_filtered_by_the_ceiling_and_the_members_policies() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let rin = w.member(&a, "Rin");
    w.follow(&b, &a);
    w.legacy_switch(
        &a,
        json!([
            {"subject_type": "member", "subject_id": kai, "level": "front"},
            {"subject_type": "member", "subject_id": june, "level": "cocon"},
            {"subject_type": "member", "subject_id": rin, "level": "present"},
        ]),
    );
    // Nothing is revealed before its due time.
    assert!(revealed(&w, &b, &a, "").is_empty());
    w.due();
    let entries = revealed(&w, &b, &a, "");
    let mut ids: Vec<&str> = entries.iter().filter_map(|e| e["subject_id"].as_str()).collect();
    ids.sort();
    assert_eq!(ids, vec![kai.as_str(), june.as_str()], "the default ceiling is Fronting and Co-conscious");
    assert_eq!(shown(&w, &b, &a), vec![(kai.clone(), "Kai".into()), (june.clone(), "June".into())]);

    // A ceiling that includes Present reveals it too.
    w.ceiling(&a, json!({"levels": ["front", "cocon", "present"]}));
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": rin, "level": "present"}]));
    w.due();
    assert!(shown(&w, &b, &a).iter().any(|(id, _)| id == &rin));

    // A member announced to nobody is left out; the ceiling may say "someone" instead.
    policy(&mut w, &a, &kai, json!({"announce": "nobody"}));
    w.legacy_switch(
        &a,
        json!([
            {"subject_type": "member", "subject_id": kai, "level": "front"},
            {"subject_type": "member", "subject_id": june, "level": "cocon"},
        ]),
    );
    w.due();
    assert!(!shown(&w, &b, &a).iter().any(|(id, _)| id == &kai), "announced to nobody");
    assert!(shown(&w, &b, &a).iter().any(|(id, _)| id == &june));
    w.ceiling(&a, json!({"levels": ["front", "cocon"], "hidden_subjects": "someone"}));
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]));
    w.due();
    let someone = revealed(&w, &b, &a, "").iter().any(|e| e.get("subject_id").is_none() && e["level"] == "front");
    assert!(someone, "hidden_subjects: someone stands in for the member");
}

/// A configured account reveals each of a front's notification layers: Body unfiltered by default,
/// a front's own selection when `front.define` sets one, and an explicit empty selection nothing.
#[test]
fn a_configured_account_reveals_its_notification_layers() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    w.follow(&b, &a);
    w.define(&a, &a, json!({"name": "Body"}));
    w.layer(&a, "quiet", "Quiet", 2);
    w.ceiling(&a, json!({"levels": ["front", "cocon", "present"], "layers": ["quiet"]}));
    w.named_switch(
        &a,
        &a,
        json!([
            {"subject_type": "member", "subject_id": kai, "layer_id": "front"},
            {"subject_type": "member", "subject_id": june, "layer_id": "quiet"},
        ]),
    );
    w.due();
    let ids: Vec<String> = shown(&w, &b, &a).into_iter().map(|(id, _)| id).collect();
    assert!(ids.contains(&kai) && ids.contains(&june), "Body's default notification layers are unfiltered");

    // Body restricted to Fronting: the custom layer no longer reaches the follower.
    w.define(&a, &a, json!({"notification_layers": ["front"]}));
    w.named_switch(
        &a,
        &a,
        json!([
            {"subject_type": "member", "subject_id": kai, "layer_id": "front"},
            {"subject_type": "member", "subject_id": june, "layer_id": "quiet"},
        ]),
    );
    w.due();
    let ids: Vec<String> = shown(&w, &b, &a).into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, vec![kai.clone()]);

    // An explicit empty selection reaches nobody.
    w.define(&a, &a, json!({"notification_layers": []}));
    w.named_switch(&a, &a, json!([{"subject_type": "member", "subject_id": kai, "layer_id": "front"}]));
    w.due();
    assert!(shown(&w, &b, &a).is_empty());
}

/// A granted additional front is revealed per front and withdrawn when the grant goes; a front the
/// ceiling does not name is never revealed.
#[test]
fn a_granted_front_is_revealed_and_a_revoked_one_withdrawn() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let side = w.id();
    w.follow(&b, &a);
    w.define(&a, &side, json!({"name": "Side"}));
    w.define(&a, &side, json!({"notification_layers": ["front"]}));
    w.named_switch(&a, &side, json!([{"subject_type": "member", "subject_id": june, "layer_id": "front"}]));
    w.due();
    assert!(revealed(&w, &b, &a, &side).is_empty(), "not granted yet");

    w.ceiling(&a, json!({"fronts": [side]}));
    w.named_switch(&a, &side, json!([{"subject_type": "member", "subject_id": june, "layer_id": "front"}]));
    w.due();
    let ids: Vec<String> =
        revealed(&w, &b, &a, &side).iter().filter_map(|e| e["subject_id"].as_str().map(str::to_string)).collect();
    assert_eq!(ids, vec![june.clone()]);

    // Revoking the grant deletes the revealed row and any pending reveal.
    w.ceiling(&a, json!({"fronts": []}));
    w.named_switch(&a, &side, json!([{"subject_type": "member", "subject_id": kai, "layer_id": "front"}]));
    w.due();
    assert!(revealed(&w, &b, &a, &side).is_empty(), "a revoked grant reveals nothing more");
}

/// The ops that replan pending reveals, and those that leave them alone.
#[test]
fn changes_policy_names_the_replanning_ops() {
    use chorus_server::notifier::changes_policy;
    let yes = [
        op("bucket.set", json!({"ceiling": {}})),
        op("bucket.delete", json!({})),
        op("bucket.assign", json!({"follower_account_id": "x"})),
        op("bucket.unassign", json!({"follower_account_id": "x"})),
        op("follow.set_ceiling", json!({"ceiling": {}})),
        op("pref.set", json!({"device": "", "key": "follow_ceiling", "value": {}})),
        op("member.set", json!({"notify_policy": {"announce": "nobody"}})),
        op("account.set", json!({"settings": {"follow_ceiling": {}}})),
    ];
    for o in yes {
        assert!(changes_policy(&o), "{}", o.kind);
    }
    let no = [
        op("bucket.set", json!({"name": "close"})),
        op("bucket.set", json!({"icon": "x"})),
        op("pref.set", json!({"device": "phone", "key": "follow_ceiling", "value": {}})),
        op("pref.set", json!({"device": "", "key": "notify_chat", "value": {}})),
        op("member.set", json!({"display_name": "Kai"})),
        op("account.set", json!({"display_name": "Lanterns"})),
        op("message.send", json!({})),
    ];
    for o in no {
        assert!(!changes_policy(&o), "{:?}", o);
    }
}

/// A shared space sees a sharing account's Body front only after the delay, only as a present
/// member, and with the names as they were when the change was queued.
#[test]
fn a_shared_space_sees_a_delayed_snapshot_of_the_body_front() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let stranger = w.account("person", "c");
    let space = w.space(&a, "shared", "Garden");
    w.join(&a, &space, &b);
    let kai = w.member(&a, "Kai");
    let scope = format!("space:{space}");
    let id = w.id();
    w.op(&a, "space.set_sharing", &scope, &space, json!({"fronts": true}));
    let _ = id;
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]));
    // Before the delay the space sees nothing.
    let before = space_fronts::list(&w.c, &b, &space).unwrap();
    assert_eq!(before["items"], json!([]));
    w.due();
    let after = space_fronts::list(&w.c, &b, &space).unwrap();
    assert_eq!(after["items"][0]["account_id"], json!(a));
    assert_eq!(after["items"][0]["entries"][0]["subject_id"], json!(kai));
    assert_eq!(after["items"][0]["entries"][0]["name"], json!("Kai"));
    // The sharer does not see itself; a stranger gets NotFound.
    assert_eq!(space_fronts::list(&w.c, &a, &space).unwrap()["items"], json!([]));
    assert!(matches!(space_fronts::list(&w.c, &stranger, &space), Err(SpaceError::NotFound)));

    // Names are snapshotted when the change is queued: a rename before the reveal keeps the old one.
    let scope_a = format!("account:{a}");
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "cocon"}]));
    w.op(&a, "member.set", &scope_a, &kai, json!({"display_name": "Kai's other name"}));
    w.due();
    let after = space_fronts::list(&w.c, &b, &space).unwrap();
    assert_eq!(after["items"][0]["entries"][0]["name"], json!("Kai"), "the name as it was when queued");

    // A member announced to nobody never appears there either (the account still appears, with an
    // empty list: the row exists once its reveal happened).
    policy(&mut w, &a, &kai, json!({"announce": "nobody"}));
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]));
    w.due();
    assert_eq!(space_fronts::list(&w.c, &b, &space).unwrap()["items"][0]["entries"], json!([]));

    // Switching sharing off withdraws the view at once.
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]));
    w.due();
    assert_ne!(space_fronts::list(&w.c, &b, &space).unwrap()["items"], json!([]));
    let id = w.id();
    w.op(&a, "space.set_sharing", &scope, &space, json!({"fronts": false}));
    let _ = id;
    assert_eq!(space_fronts::list(&w.c, &b, &space).unwrap()["items"], json!([]));
}

/// A DM (and an internal space) has no shared front view at all: `space.set_sharing` is refused
/// there, and `GET /spaces/{id}/fronts` is not found.
#[test]
fn only_shared_spaces_have_a_shared_front_view() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let scope = format!("space:{space}");
    let id = w.id();
    let why = w.refused(&a, "space.set_sharing", &scope, &space, json!({"fronts": true}));
    assert!(why.contains("shared spaces"), "{why}");
    let _ = id;
    let kai = w.member(&a, "Kai");
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]));
    w.due();
    assert!(matches!(space_fronts::list(&w.c, &b, &space), Err(SpaceError::NotFound)));
}
