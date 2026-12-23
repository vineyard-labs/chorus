//! `docs/IDENTITY.md` §2's server rows for `activity.rs`, pinned as they are today.
//!
//! | call site | what it decides today, and from which inputs |
//! | --- | --- |
//! | `Directory::fronting_at` (core `mentions::resolve`, `@front`) | who was fronting **at the message's `occurred_at`**: for a configured account, `fronts::purpose_members` of the channel's selected front for purpose `mentions` (legacy default of that purpose = the `front` and `cocon` layers; an explicit empty selection reaches nobody); otherwise the legacy `front_interval` rows at level `front`/`cocon` live at that time. |
//! | `activity::mentioned` | `@member` = that member's account; `@group` = the group's present members and its subgroup tree (recursively, present only); `@account` = that account with no member; `@front` = `fronting_at`. |
//! | `activity::fronting` | who a `fronting` chat rule counts at `at`: a configured account's `chat_alerts` pool of the channel's selected front; otherwise the legacy `front_interval` members at level `front`/`cocon` with **`end_at IS NULL`**, ignoring `at` entirely (IDENTITY.md §2's compatibility note). |
//! | `activity::member_rule` | `pref notify_member:<id>` → `mentions` (default `always`) and `dms` (default `fronting`); anything else is the default. |
//! | `activity::own_kind` | the internal-space owner's own ping: channel level `none` → nothing; a mention of an own member under that member's `mentions` rule; a `member_dm` under the `dms` rule; level `all` → `message`; then `notify_chat`'s per-kind switch. The message's own authors are never pinged for. |
//! | `activity::on_op`, `queue` | other accounts: only `scope_access` holders sync would send the message to; `reply`/`mention`/`dm`; a private chat (D-098) pings under the kept members' `dms` rule instead; `reply_as` from the `reply_as_mentioned` pref (first mentioned member of theirs, not an author), overridden by the first eligible kept speaker; the first kept member titles it "· for {name}". |
//! | `activity::poll_nudge` | one notification naming the nudged own members whose `mentions` rule rings at `now` and who have not voted. |
//! | `activity::own_switch_text`, `named_front_text`, `legacy_front_text` | the text of an own-switch notification: a configured account's Body presence by layer (`front` first, then other layers in level order, each by its own name); a legacy account's `front` names and a `· co-con …` part, `present` never mentioned. |
//!
//! §2's must-not-change column: "D-098 rule defaults; D-147 only what sync would send; D-085
//! configuration at message time", "mentions rule (R22.3)", "external text uses released cards".

use crate::common;

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::TimeSource;
use common::identity::{World, dm, internal};
use serde_json::{Value, json};

/// A `message.send` op built outside ingest, as a preserved (restore) push arrives: `activity::on_op`
/// is called directly so the notification decision is exercised even though the write check would
/// refuse a new send into a closed chat.
fn message_op(account: &str, space: &str, channel: &str, member: &str, at: i64) -> Op {
    Op {
        id: new_id(at as u64, [0x71; 10]),
        kind: "message.send".into(),
        v: 1,
        scope: format!("space:{space}"),
        entity_id: Some(new_id(at as u64, [0x72; 10])),
        hlc: Hlc::new(at as u64, 0, 7),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"channel_id": channel, "authors": [member], "text": "secret", "entities": []}),
        seq: None,
        account_id: Some(account.into()),
        device_id: Some("phone".into()),
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    }
}

const POLL: &str = r#"{"question": "Dinner?", "options": [{"id": "a", "text": "Soup"}, {"id": "b", "text": "Rice"}]}"#;

/// Deliver everything planned (as the jobs loop would) and read what `account` got of `kind`.
fn delivered(w: &World, account: &str, kind: &str) -> Vec<Value> {
    w.due();
    let mut st =
        w.c.prepare(
            "SELECT payload FROM notification WHERE recipient_account_id = ?1 AND kind = ?2
               AND delivered_at IS NOT NULL ORDER BY delivered_at, id",
        )
        .unwrap();
    let rows: Vec<String> = st.query_map([account, kind], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    rows.iter().map(|p| serde_json::from_str(p).unwrap()).collect()
}

/// A shared space: `a` (a system with Kai and June) and `b` (a person, Robin) both present.
struct Shared {
    w: World,
    a: String,
    b: String,
    space: String,
    general: String,
    kai: String,
    june: String,
    robin: String,
}

fn shared() -> Shared {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let space = w.space(&a, "shared", "Garden");
    w.join(&a, &space, &b);
    let general = w.channel(&a, &space, "text", "general", json!({}));
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let robin = w.member(&b, "Robin");
    Shared { w, a, b, space, general, kai, june, robin }
}

/// A mention in the account's **own** internal space follows that member's `mentions` rule:
/// default `always`, `never` silences it, `fronting` needs them in the front today. (The rule is
/// the own-account path; in a shared space another account's members are pinged by the account's
/// channel level, which `the_internal_channels_level_decides` covers.)
#[test]
fn a_member_mention_follows_that_members_own_rule() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let sol = w.member(&a, "Sol");
    let own = internal(&mut w, &a);
    let general = w.channel(&a, &own, "text", "general", json!({}));
    let send = |w: &mut World, entities: Value| {
        let at = w.at();
        w.say_at(&a, &own, &general, &[&sol], "hello", at, json!({"entities": entities}));
    };

    send(&mut w, json!([World::mention(&kai)]));
    assert_eq!(delivered(&w, &a, "mention").len(), 1, "mentions default to always");

    w.pref(&a, &format!("notify_member:{june}"), json!({"mentions": "never"}));
    send(&mut w, json!([World::mention(&june)]));
    assert_eq!(delivered(&w, &a, "mention").len(), 1, "\"never\" is silent");

    w.pref(&a, &format!("notify_member:{june}"), json!({"mentions": "fronting"}));
    send(&mut w, json!([World::mention(&june)]));
    assert_eq!(delivered(&w, &a, "mention").len(), 1, "June is not fronting");
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": june, "level": "front"}]));
    send(&mut w, json!([World::mention(&june)]));
    assert_eq!(delivered(&w, &a, "mention").len(), 2, "now June may hear it");
    // The message's own author is never pinged for.
    send(&mut w, json!([World::mention(&sol)]));
    assert_eq!(delivered(&w, &a, "mention").len(), 2);
}

/// `@front` is who was fronting when the message was **written**, not when it arrived: a message
/// written before a switch reaches the earlier member, one written after reaches the later one.
#[test]
fn an_at_front_mention_reaches_who_was_fronting_when_it_was_written() {
    let mut s = shared();
    let (a, b) = (s.a.clone(), s.b.clone());
    let (kai, june, robin) = (s.kai.clone(), s.june.clone(), s.robin.clone());
    let early = s.w.at();
    let late = s.w.at() + 60_000;
    // Kai fronted at `early`; June fronted at `late`.
    s.w.legacy_switch_at(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]), early);
    s.w.legacy_switch_at(&a, json!([{"subject_type": "member", "subject_id": june, "level": "front"}]), late);
    // Only "fronting" members ring, so the member reached is visible in the answer.
    s.w.pref(&a, &format!("notify_member:{kai}"), json!({"mentions": "fronting"}));
    s.w.pref(&a, &format!("notify_member:{june}"), json!({"mentions": "fronting"}));

    // Written and synced after the switch, but dated before it: Kai was fronting then.
    let entities = json!([World::mention_front(Some(&a))]);
    let at = late + 10_000;
    s.w.say_at(&b, &s.space, &s.general, &[&robin], "who is here", at, json!({"entities": entities}));
    let got = delivered(&s.w, &a, "mention");
    assert_eq!(got.len(), 1, "Kai's rule rang; June's did not");
    assert_eq!(delivered(&s.w, &a, "mention")[0]["text"], "who is here");

    // Written after the switch: nobody now fronting (the legacy row has no end), so June.
    let at = late + 20_000;
    s.w.say_at(&b, &s.space, &s.general, &[&robin], "and now", at, json!({"entities": entities}));
    assert_eq!(delivered(&s.w, &a, "mention").len(), 2);
}

/// The legacy `fronting` fallback (a `fronting` DM rule, D-098) ignores the message's time: it
/// reads the front rows open **now**.
// TODAY, NOT NECESSARILY RIGHT: IDENTITY.md §2, the compatibility note on `activity.rs::fronting`
// ("currently ignores `at` on its unconfigured SQL fallback (`end_at IS NULL`); preserve that
// branch for accounts not on the model. Configured accounts use the message-time pool").
#[test]
fn the_legacy_fronting_fallback_ignores_the_messages_time() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let robin = w.member(&b, "Robin");
    let chat = w.private_channel(&a, &space, "June", &[&june]);
    let written = w.at();
    w.legacy_switch_at(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]), written);
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": june, "level": "front"}]));
    // Kai was fronting when this was written (the later switch has not happened at that time), but
    // it arrives now, when June is: the legacy branch reads the open rows, so it rings.
    w.say_at(&b, &space, &chat, &[&robin], "for June", written + 1, json!({}));
    let got = delivered(&w, &a, "member_dm");
    assert_eq!(got.len(), 1, "the fallback counted the member fronting now, not the one when written");
    assert!(got[0]["title"].as_str().unwrap().ends_with("· for June"), "{}", got[0]["title"]);
}

/// A configured account's chat alerts are the channel's selected front's `chat_alerts` pool at
/// the message's time: the legacy default (Fronting and Co-conscious), an explicit empty pool
/// (nobody), and a custom layer, each as configured (D-085).
#[test]
fn configured_chat_alerts_are_the_selected_fronts_pool() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let robin = w.member(&b, "Robin");
    let chat = w.private_channel(&a, &space, "June", &[&june]);
    w.define(&a, &a, json!({"name": "Body"}));
    w.layer(&a, "quiet", "Quiet", 3);
    // June is fronting and Kai is dormant.
    w.named_switch(&a, &a, json!([{"subject_type": "member", "subject_id": june, "layer_id": "front"}]));
    // The legacy default for `chat_alerts` includes the Fronting layer.
    w.say(&b, &space, &chat, &[&robin], "one");
    assert_eq!(delivered(&w, &a, "member_dm").len(), 1, "the legacy default counts Fronting");

    // An explicit empty selection selects nobody.
    w.define(&a, &a, json!({"purpose_layers": {"chat_alerts": []}}));
    w.say(&b, &space, &chat, &[&robin], "two");
    assert_eq!(delivered(&w, &a, "member_dm").len(), 1);

    // A custom layer named by the selection counts, while the member on Fronting does not.
    w.define(&a, &a, json!({"purpose_layers": {"chat_alerts": ["quiet"]}}));
    w.named_switch(
        &a,
        &a,
        json!([
            {"subject_type": "member", "subject_id": june, "layer_id": "quiet"},
            {"subject_type": "member", "subject_id": kai, "layer_id": "front"},
        ]),
    );
    // The chat is kept to June; June is now on the custom layer, not Fronting.
    w.say(&b, &space, &chat, &[&robin], "three");
    assert_eq!(delivered(&w, &a, "member_dm").len(), 2, "the custom layer is the chat_alerts pool now");
}

/// D-098: a notification from a kept chat is titled for the **first listed** member (through the
/// subsystem expansion, the listed member itself), and Reply speaks as them.
#[test]
fn a_kept_chat_is_titled_for_its_first_listed_member() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let (garden, group) = w.subsystem_named(&a, "Garden");
    let moss = w.member(&a, "Moss");
    w.group_member(&a, &group, &moss);
    let robin = w.member(&b, "Robin");
    let chat = w.private_channel(&a, &space, "Garden", &[&garden]);
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": moss, "level": "front"}]));
    w.say(&b, &space, &chat, &[&robin], "for the garden");
    let got = delivered(&w, &a, "member_dm");
    assert_eq!(got.len(), 1, "a part fronting rings under the DMs rule");
    assert_eq!(got[0]["reply_as"], json!(garden), "reply as the listed member, not the part");
    assert!(got[0]["title"].as_str().unwrap().ends_with("· for Garden"), "{}", got[0]["title"]);
    assert_eq!(got[0]["chat"]["direct"], json!(true), "a private chat's card is direct");
}

/// The `reply_as_mentioned` preference suggests the first mentioned own member who did not write
/// the message; with the pref off there is no suggestion.
#[test]
fn reply_as_mentioned_picks_the_first_mentioned_own_member() {
    let mut s = shared();
    let (a, b) = (s.a.clone(), s.b.clone());
    let (kai, june, robin) = (s.kai.clone(), s.june.clone(), s.robin.clone());
    let entities = json!([World::mention(&kai), World::mention(&june)]);
    s.w.pref(&a, "notify_chat", json!({"reply_as_mentioned": true}));
    let at = s.w.at();
    s.w.say_at(&b, &s.space, &s.general, &[&robin], "hi", at, json!({"entities": entities}));
    let got = delivered(&s.w, &a, "mention");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["reply_as"], json!(kai));

    // A mention of a member who wrote the message is skipped.
    let entities = json!([World::mention(&june)]);
    let at = s.w.at();
    s.w.say_at(&a, &s.space, &s.general, &[&june], "ours", at, json!({"entities": entities}));
    let own: Vec<Value> = delivered(&s.w, &a, "mention");
    assert_eq!(own.len(), 1, "one's own message never pings one's own account");

    // Turning the pref off leaves the notification without a suggestion.
    s.w.pref(&a, "notify_chat", json!({"reply_as_mentioned": false}));
    let at = s.w.at();
    s.w.say_at(&b, &s.space, &s.general, &[&robin], "again", at, json!({"entities": entities}));
    let got = delivered(&s.w, &a, "mention");
    assert_eq!(got.len(), 2);
    assert!(got[1].get("reply_as").is_none(), "{:?}", got[1]["reply_as"]);
}

/// An own switch from another device is described from the front as it is then: a configured
/// account by layer name, a legacy one with `front` and a `· co-con` part and no `present`.
#[test]
fn own_switch_text_names_the_layers_and_never_present() {
    // Legacy account.
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let rin = w.member(&a, "Rin");
    w.pref(&a, "notify_chat", json!({"own_switch": true}));
    w.legacy_switch(
        &a,
        json!([
            {"subject_type": "member", "subject_id": kai, "level": "front"},
            {"subject_type": "member", "subject_id": june, "level": "front"},
            {"subject_type": "member", "subject_id": rin, "level": "cocon"},
        ]),
    );
    let got = delivered(&w, &a, "own_switch");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["text"], "Kai & June · co-con Rin");

    // Present is never named by the legacy text.
    w.pref(&a, "notify_chat", json!({"own_switch": true}));
    w.legacy_switch(
        &a,
        json!([
            {"subject_type": "member", "subject_id": kai, "level": "front"},
            {"subject_type": "member", "subject_id": rin, "level": "present"},
        ]),
    );
    let got = delivered(&w, &a, "own_switch");
    assert_eq!(got.last().unwrap()["text"], "Kai");

    // A configured account: each layer by its own name, in level order; a custom layer is never
    // called fronting or co-conscious.
    let mut w = World::new();
    let b = w.account("system", "b");
    let kai = w.member(&b, "Kai");
    let rin = w.member(&b, "Rin");
    let sol = w.member(&b, "Sol");
    w.pref(&b, "notify_chat", json!({"own_switch": true}));
    w.define(&b, &b, json!({"name": "Body"}));
    w.layer(&b, "quiet", "Quiet", 3);
    w.named_switch(
        &b,
        &b,
        json!([
            {"subject_type": "member", "subject_id": kai, "layer_id": "front"},
            {"subject_type": "member", "subject_id": rin, "layer_id": "cocon"},
            {"subject_type": "member", "subject_id": sol, "layer_id": "quiet"},
        ]),
    );
    let got = delivered(&w, &b, "own_switch");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["text"], "Kai · Co-conscious Rin · Quiet Sol");

    // Nobody fronting says so.
    w.named_switch(&b, &b, json!([]));
    let got = delivered(&w, &b, "own_switch");
    assert_eq!(got.last().unwrap()["text"], "No one fronting");
}

/// A poll nudge names the nudged own members whose `mentions` rule rings now and who have not
/// voted; a member who has voted is not named, and one whose rule is `never` is not either.
#[test]
fn a_poll_nudge_names_the_members_it_reaches() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let sol = w.member(&a, "Sol");
    let own = internal(&mut w, &a);
    let general = w.channel(&a, &own, "text", "general", json!({}));
    let at = w.at();
    let poll = w.say_at(
        &a,
        &own,
        &general,
        &[&kai],
        "Dinner?",
        at,
        json!({"poll": serde_json::from_str::<Value>(POLL).unwrap()}),
    );
    // June votes, Sol's rule is "never".
    w.op(&a, "poll.vote", &format!("account:{a}"), &poll, json!({"member_id": june, "choices": ["a"]}));
    w.pref(&a, &format!("notify_member:{sol}"), json!({"mentions": "never"}));
    w.op(
        &a,
        "poll.nudge",
        &format!("account:{a}"),
        &poll,
        json!({"member_ids": [kai, june, sol], "by_member_id": kai}),
    );
    let got = delivered(&w, &a, "poll_nudge");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["title"], "Kai nudged Kai", "only the member who has not voted and may hear it");
    assert_eq!(got[0]["text"], "Dinner?");
}

/// An internal channel set to `all` pings the account's other devices with a plain `message`, with
/// no mention needed; a `none` channel pings nothing at all.
#[test]
fn the_internal_channels_level_decides() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let own = internal(&mut w, &a);
    let loud = w.channel(&a, &own, "text", "loud", json!({}));
    let quiet = w.channel(&a, &own, "text", "quiet", json!({}));
    w.pref(&a, &format!("notify_channel:{loud}"), json!("all"));
    w.pref(&a, &format!("notify_channel:{quiet}"), json!("none"));
    w.say(&a, &own, &loud, &[&kai], "hello");
    assert_eq!(delivered(&w, &a, "message").len(), 1);
    w.say(&a, &own, &quiet, &[&kai], "psst");
    assert_eq!(delivered(&w, &a, "message").len(), 1, "a muted channel is silent");
    // The default for an internal space's ordinary channel is `mentions`: no ping on its own.
    let default = w.channel(&a, &own, "text", "plain", json!({}));
    w.say(&a, &own, &default, &[&kai], "nothing to see");
    assert_eq!(delivered(&w, &a, "message").len(), 1);
}

/// Astra 2: a closed or indeterminate private chat must queue no notification at all. Before the
/// fix the ordinary DM reason survived the (then empty) kept list and the queue copied the message
/// text into it; the write check closing new sends is not enough, because a preserved push reaches
/// `activity::on_op` without it.
#[test]
fn a_closed_private_chat_queues_no_notification() {
    for malformed in [false, true] {
        let mut w = World::new();
        let a = w.account("system", "a");
        let b = w.account("person", "b");
        let (space, _general) = dm(&mut w, &a, &b);
        let kai = w.member(&a, "Kai");
        let chat = w.private_channel(&a, &space, "Kai", &[kai.as_str()]);
        if malformed {
            w.c.execute("UPDATE channel SET member_ids = ?2 WHERE id = ?1", rusqlite::params![chat, r#"{"a": 1}"#])
                .unwrap();
        } else {
            w.op(&a, "channel.archive", &format!("space:{space}"), &chat, json!({}));
        }
        let at = w.at();
        let op = message_op(&a, &space, &chat, &kai, at);
        chorus_server::activity::on_op(&w.c, &op, at).unwrap();
        for kind in ["dm", "member_dm", "message", "mention"] {
            assert!(
                delivered(&w, &b, kind).is_empty(),
                "malformed={malformed}: a closed private chat queued a {kind} notification"
            );
        }
    }
}

/// D3 r3 finding 3: D-264's notification half. §5.7: a chat with an excluded member here "sends our
/// account no notification for that chat while an excluded member is here" and "sends no
/// `member_dm` ping while one is here". The write half already refused the excluded author; the
/// notification path still queued the message text — under `Open` (a shared room, a DM kept to
/// nobody) and under `Members` (the kept members' DM rule). Each case has a control with the
/// excluded member away, which must still ring.
#[test]
fn a_chat_hidden_by_an_exclusion_queues_no_notification() {
    const KINDS: [&str; 4] = ["dm", "member_dm", "message", "mention"];
    let count = |w: &World, account: &str| KINDS.iter().map(|k| delivered(w, account, k).len()).sum::<usize>();
    let front = |w: &mut World, account: &str, member: &str| {
        w.legacy_switch(account, json!([{"subject_type": "member", "subject_id": member, "level": "front"}]));
    };

    // `Open` in a shared space: the room is not a private chat at all
    let mut s = shared();
    let (a, b, kai, june, robin) = (s.a.clone(), s.b.clone(), s.kai.clone(), s.june.clone(), s.robin.clone());
    let room = s.general.clone();
    s.w.pref(&a, &format!("notify_channel:{room}"), json!("all"));
    s.w.pref(&a, &format!("chat_exclude:{room}"), json!([kai]));
    front(&mut s.w, &a, &june);
    let at = s.w.at();
    s.w.say_at(&b, &s.space, &room, &[&robin], "hi", at, json!({"entities": [World::mention(&june)]}));
    assert_eq!(count(&s.w, &a), 1, "control: Kai away, the room rings");
    front(&mut s.w, &a, &kai);
    let at = s.w.at();
    s.w.say_at(&b, &s.space, &room, &[&robin], "secret", at, json!({"entities": [World::mention(&june)]}));
    assert_eq!(count(&s.w, &a), 1, "Kai here: the room is hidden, so nothing is queued");

    // `Open` in a DM kept to nobody, and `Members` in a DM's private chat
    for private in [false, true] {
        let mut w = World::new();
        let a = w.account("system", "a");
        let b = w.account("person", "b");
        let (space, general) = dm(&mut w, &a, &b);
        let kai = w.member(&a, "Kai");
        let june = w.member(&a, "June");
        let robin = w.member(&b, "Robin");
        let chat =
            if private { w.private_channel(&a, &space, "Kept", &[kai.as_str(), june.as_str()]) } else { general };
        w.pref(&a, &format!("notify_member:{june}"), json!({"dms": "always"}));
        w.pref(&a, &format!("chat_exclude:{chat}"), json!([kai]));
        front(&mut w, &a, &june);
        w.say(&b, &space, &chat, &[&robin], "hi");
        assert_eq!(count(&w, &a), 1, "private={private}: control: Kai away, the chat rings");
        front(&mut w, &a, &kai);
        w.say(&b, &space, &chat, &[&robin], "secret");
        assert_eq!(count(&w, &a), 1, "private={private}: Kai here: nothing is queued");
    }
}

/// D3 r3 finding 4: a shared room's `member_ids` has no effect (D-155), so an unreadable one must not
/// close the room's notifications. `kept_answer` checked the list before the space kind and
/// answered `Closed`, which dropped every notification for the room (and for a thread in it whose
/// own list is unreadable). In a DM the same list still closes the chat
/// (`a_closed_private_chat_queues_no_notification`).
#[test]
fn a_malformed_list_in_a_shared_space_does_not_close_it() {
    let mut s = shared();
    let (a, b, june, robin) = (s.a.clone(), s.b.clone(), s.june.clone(), s.robin.clone());
    let room = s.general.clone();
    let first = s.w.say(&a, &s.space, &room, &[june.as_str()], "start");
    let thread = s.w.channel(&a, &s.space, "thread", "t", json!({"parent_message_id": first}));
    for channel in [&room, &thread] {
        s.w.c
            .execute("UPDATE channel SET member_ids = ?2 WHERE id = ?1", rusqlite::params![channel, r#"{"a": 1}"#])
            .unwrap();
    }
    for (n, channel) in [&room, &thread].into_iter().enumerate() {
        let at = s.w.at();
        s.w.say_at(&b, &s.space, channel, &[&robin], "hi", at, json!({"entities": [World::mention(&june)]}));
        assert_eq!(delivered(&s.w, &a, "mention").len(), n + 1, "D-155: the mention still rings in {channel}");
    }
}

#[test]
fn a_closed_nested_dm_thread_queues_no_notification() {
    for damage in ["archived", "deleted", "malformed", "cycle"] {
        let mut w = World::new();
        let a = w.account("system", "a");
        let b = w.account("person", "b");
        let (space, _) = dm(&mut w, &a, &b);
        let kai = w.member(&a, "Kai");
        let robin = w.member(&b, "Robin");
        let chat = w.private_channel(&a, &space, "Kai", &[&kai]);
        let first = w.say(&a, &space, &chat, &[&kai], "start");
        let thread = w.channel(&a, &space, "thread", "first", json!({"parent_message_id": first}));
        let second = w.say(&a, &space, &thread, &[&kai], "continue");
        let nested = w.channel(&a, &space, "thread", "second", json!({"parent_message_id": second}));
        match damage {
            "archived" | "deleted" => {
                let kind = if damage == "archived" { "channel.archive" } else { "channel.delete" };
                w.op(&a, kind, &format!("space:{space}"), &chat, json!({}));
            }
            "malformed" => {
                w.c.execute("UPDATE channel SET member_ids = '{}' WHERE id = ?1", [&chat]).unwrap();
            }
            "cycle" => {
                w.c.execute("UPDATE channel SET parent_message_id = ?2 WHERE id = ?1", [&thread, &second]).unwrap();
            }
            _ => unreachable!(),
        }
        let at = w.at();
        chorus_server::activity::on_op(&w.c, &message_op(&b, &space, &nested, &robin, at), at).unwrap();
        for kind in ["dm", "member_dm", "message", "mention"] {
            assert!(delivered(&w, &a, kind).is_empty(), "{damage}: closed nested thread queued {kind}");
        }
    }
}

#[test]
fn a_closed_internal_chat_queues_no_notification_for_the_author() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let space = internal(&mut w, &a);
    let chat = w.channel(&a, &space, "text", "loud", json!({}));
    w.pref(&a, &format!("notify_channel:{chat}"), json!("all"));

    w.say(&a, &space, &chat, &[&kai], "control");
    assert_eq!(delivered(&w, &a, "message").len(), 1);
    w.op(&a, "channel.archive", &format!("space:{space}"), &chat, json!({}));
    let at = w.at();
    chorus_server::activity::on_op(&w.c, &message_op(&a, &space, &chat, &kai, at), at).unwrap();
    assert_eq!(delivered(&w, &a, "message").len(), 1, "the queue must skip a closed chat for its author too");
}

#[test]
fn a_notification_suggests_only_an_allowed_reply_speaker() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let robin = w.member(&b, "Robin");
    let chat = w.private_channel(&a, &space, "Kept", &[&kai, &june]);
    w.pref(&a, &format!("notify_member:{june}"), json!({"dms": "always"}));
    w.pref(&a, "notify_chat", json!({"reply_as_mentioned": true}));
    w.pref(&a, &format!("chat_exclude:{chat}"), json!([kai]));

    let at = w.at();
    w.say_at(&b, &space, &chat, &[&robin], "hi", at, json!({"entities": [World::mention(&kai)]}));
    let got = delivered(&w, &a, "member_dm");
    assert_eq!(got.len(), 1, "Kai is away, so the chat can ring");
    assert_eq!(got[0]["reply_as"], json!(june), "the excluded first kept member cannot speak");
}

/// D3 r5 Astra 4: a poll nudge copies the poll's question into a notification, so a message-backed
/// nudge follows the chat's notification policy like any message: a room an exclusion hides while
/// the excluded member is here rings nothing. Before, the nudge never asked, and the question of a
/// poll in Kai's hidden room rang on the account's devices while Kai was fronting.
#[test]
fn a_poll_nudge_in_a_hidden_chat_rings_nothing() {
    let mut s = shared();
    let (a, kai, june) = (s.a.clone(), s.kai.clone(), s.june.clone());
    let room = s.general.clone();
    let at = s.w.at();
    let poll = s.w.say_at(
        &a,
        &s.space,
        &room,
        &[&june],
        "Dinner?",
        at,
        json!({"poll": serde_json::from_str::<Value>(POLL).unwrap()}),
    );
    s.w.pref(&a, &format!("chat_exclude:{room}"), json!([kai]));
    let front = |w: &mut World, member: &str| {
        w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": member, "level": "front"}]));
    };
    let nudge = |w: &mut World| {
        w.c.execute("UPDATE poll_nudge SET nudged_at = 0", []).unwrap();
        w.op(&a, "poll.nudge", &format!("account:{a}"), &poll, json!({"member_ids": [june], "by_member_id": june}));
    };
    front(&mut s.w, &kai);
    nudge(&mut s.w);
    assert!(delivered(&s.w, &a, "poll_nudge").is_empty(), "Kai here: the hidden room's poll rings nothing");
    front(&mut s.w, &june);
    nudge(&mut s.w);
    let got = delivered(&s.w, &a, "poll_nudge");
    assert_eq!(got.len(), 1, "control: Kai away, the nudge rings");
    assert_eq!(got[0]["text"], "Dinner?");

    // a DM chat kept to Kai names only Kai: June is not one of the members it is kept to
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let chat = w.private_channel(&a, &space, "Kept", &[kai.as_str()]);
    let at = w.at();
    let poll = w.say_at(
        &a,
        &space,
        &chat,
        &[&kai],
        "Dinner?",
        at,
        json!({"poll": serde_json::from_str::<Value>(POLL).unwrap()}),
    );
    let scope = format!("account:{a}");
    w.op(&a, "poll.nudge", &scope, &poll, json!({"member_ids": [june], "by_member_id": kai}));
    assert!(delivered(&w, &a, "poll_nudge").is_empty(), "June is not in Kai's chat");
    w.op(&a, "poll.nudge", &scope, &poll, json!({"member_ids": [kai], "by_member_id": kai}));
    let got = delivered(&w, &a, "poll_nudge");
    assert_eq!(got.len(), 1, "control: Kai is");
    assert_eq!(got[0]["title"], "Kai nudged Kai");
}

/// D3 r5 Astra 5: a chat notification is queued with the message's words in it, and the worker
/// delivers it later. If the chat closes in between (here: the member an exclusion hides it from
/// starts fronting), delivering would show the words anyway, so the worker asks the chat's policy
/// again and cancels the row: no push leaves, and the row is never delivered.
#[test]
fn a_queued_chat_notification_is_cancelled_when_the_chat_closes() {
    use chorus_server::push;
    use p256::elliptic_curve::sec1::ToSec1Point;
    let mut s = shared();
    let (a, b, kai, june, robin) = (s.a.clone(), s.b.clone(), s.kai.clone(), s.june.clone(), s.robin.clone());
    let room = s.general.clone();
    // a's phone has a push endpoint, so a delivered row would leave as a push
    s.w.c
        .execute(
            "INSERT INTO device (id, account_id, short_id, name, platform, public_key, created_at)
             VALUES ('a-phone', ?1, 'aabbccdd', 'Phone', 'android', 'k', 0)",
            [&a],
        )
        .unwrap();
    let ua = p256::SecretKey::from_slice(&[5; 32]).unwrap();
    let reg = push::Registration {
        endpoint: "https://ntfy.example/upA?up=1".into(),
        p256dh: push::b64url(ua.public_key().to_sec1_point(false).as_bytes()),
        auth: push::b64url(&[8; 16]),
    };
    push::register(&s.w.c, "a-phone", &reg).unwrap();
    s.w.pref(&a, &format!("notify_channel:{room}"), json!("all"));
    s.w.pref(&a, &format!("chat_exclude:{room}"), json!([kai]));
    let front = |w: &mut World, member: &str| {
        w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": member, "level": "front"}]));
    };
    let pending = |w: &World| {
        w.count(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND delivered_at IS NULL
               AND cancelled_at IS NULL",
            &[&a],
        )
    };
    let delivered_rows = |w: &World| {
        w.count("SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND delivered_at IS NOT NULL", &[&a])
    };

    // control: Kai stays away, the queued row is delivered as one push
    front(&mut s.w, &june);
    s.w.say(&b, &s.space, &room, &[&robin], "hi");
    assert_eq!(pending(&s.w), 1);
    assert_eq!(s.w.due().pushes.len(), 1, "control: delivered while the room is open");
    assert_eq!(delivered_rows(&s.w), 1);

    // Kai arrives between the queue and the worker
    s.w.say(&b, &s.space, &room, &[&robin], "secret");
    assert_eq!(pending(&s.w), 1, "queued while Kai was away");
    front(&mut s.w, &kai);
    assert!(s.w.due().pushes.is_empty(), "no push leaves for a chat that closed");
    assert_eq!(delivered_rows(&s.w), 1, "the row queued before Kai arrived is never delivered");
    assert_eq!(pending(&s.w), 0, "it is cancelled, not left to deliver later");
}
