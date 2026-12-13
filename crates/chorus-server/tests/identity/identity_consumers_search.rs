//! `docs/IDENTITY.md` §2's server row for `access::read::CurrentView` (and the readers built on
//! it: search, message cards, and `blobs.rs`'s file reads), pinned as it is today.
//!
//! | call site | what it decides today, and from which inputs |
//! | --- | --- |
//! | `CurrentView::new` | the reader's current front is `api_data::current_front`'s front list filtered to `subject_type == "member"` **and** `level` in `front`/`cocon`. For an account with no named fronts that is its live `front_interval` rows at those two levels (a `present` row never counts); for a configured account it is the Body front's effective presence on layers whose **ids** are exactly `front`/`cocon` — a custom layer never acquires one from its name or display level, and `present` is excluded too. |
//! | `CurrentView::channel` | a live, unarchived channel in a live space the account has scope for, which the account may `view` (D-133 rules); a thread also needs its parent message visible. In an `internal` space a `member_dm` or any channel with a non-empty `member_ids` is private, and in a `dm` space a channel with `member_ids` naming any of the account's members is private: the reader must have one of `with_parts(own listed members)` in the current front. A `shared` space's `member_ids` has no such effect. Stored `member_ids` that is not valid JSON is **never** unrestricted: the channel is invisible. |
//! | `CurrentView::message` | message not deleted, the account's own unless the principal is a device session, its channel visible as above, past the chat's `chat_hidden:` cutoff, and its audience: none or `all` = everyone; `system_only` = the author's own account only; `members` = the author's own account and one of the listed ids in the reader's current front (**not** expanded by `with_parts`); anything else, including malformed JSON, reaches nobody. Then the space's history rule (D-133). |
//! | `CurrentView::selection` / `message_sql` | the same channel, front, cutoff and audience rules as SQL, so search filters before its LIMIT and the two paths agree. |
//! | `search::messages` | a hit is a message `CurrentView::message` accepts (channel validation, audiences, cutoffs, history); `from:`/`in:` name ids through `chorus_core::search::names`; `current: false` is accepted and ignored. |
//!
//! The rewiring (§2: stage 4 `ChatAccess.visible`, "using Body's resolved `present[access]`";
//! "never Read as (D-155); malformed membership never unrestricted (UI11b)") must not change any
//! answer below.

use crate::common;

use chorus_server::access::read::{CurrentView, find_message_sql as message_sql};
use chorus_server::api_data::Principal;
use chorus_server::search::{self, MessageQuery};
use chorus_server::{config, messages, purge};
use common::identity::{World, dm};
use rusqlite::params;
use serde_json::{Value, json};

/// Run `f` with one request's view (the view holds a borrow of the principal, so it cannot be
/// returned from a helper).
fn with_view<T>(w: &World, account: &str, f: impl for<'p> FnOnce(&mut CurrentView<'p>) -> T) -> T {
    let p = Principal::owner(account);
    let mut v = CurrentView::new(&w.c, &p).unwrap();
    f(&mut v)
}

/// The reader's current front as `CurrentView::new` holds it, through the same filter.
fn front_of(w: &World, account: &str) -> Vec<String> {
    let v = chorus_server::api_data::current_front(&w.c, &Principal::owner(account)).unwrap();
    let mut ids: Vec<String> = v["front"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["subject_type"] == "member" && matches!(e["level"].as_str(), Some("front" | "cocon")))
        .filter_map(|e| e["subject_id"].as_str().map(str::to_string))
        .collect();
    ids.sort();
    ids
}

fn hits(w: &World, account: &str, q: &str) -> Vec<String> {
    let query = MessageQuery { q: q.into(), limit: Some(100), ..Default::default() };
    let out = search::messages(&w.c, &Principal::owner(account), &query).unwrap();
    let mut ids: Vec<String> =
        out["items"].as_array().into_iter().flatten().map(|i| i["id"].as_str().unwrap().to_string()).collect();
    ids.sort();
    ids
}

fn entry(level: &str, member: &str) -> Value {
    json!({"subject_type": "member", "subject_id": member, "level": level})
}

/// A DM with an ordinary channel and one private chat kept to `kai`, plus a message the peer wrote
/// into that chat.
struct Chat {
    w: World,
    a: String,
    b: String,
    chat: String,
    message: String,
    kai: String,
    june: String,
}

fn chat() -> Chat {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let chat = w.private_channel(&a, &space, "Kai", &[&kai]);
    let robin = w.member(&b, "Robin");
    let message = w.say(&b, &space, &chat, &[&robin], "violet for Kai");
    Chat { w, a, b, chat, message, kai, june }
}

/// The legacy (unconfigured) account's current front is Fronting and Co-conscious, never Present.
// TODAY, NOT NECESSARILY RIGHT: IDENTITY.md §0.14 — the private-chat access pool is hard-coded
// to Fronting and Co-conscious of Body; slice I1 turns it into the `access` purpose.
#[test]
fn the_legacy_current_front_is_fronting_and_coconscious() {
    let mut c = chat();
    let (kai, chat, message) = (c.kai.clone(), c.chat.clone(), c.message.clone());

    // Nobody fronting: the kept chat is invisible.
    assert!(front_of(&c.w, &c.a).is_empty());
    assert!(!with_view(&c.w, &c.a, |v| v.channel_visible(&chat)).unwrap());
    assert!(!with_view(&c.w, &c.a, |v| v.message(&message)).unwrap());

    // Fronting reaches it.
    c.w.legacy_switch(&c.a, json!([entry("front", &kai)]));
    assert_eq!(front_of(&c.w, &c.a), vec![kai.clone()]);
    assert!(with_view(&c.w, &c.a, |v| v.channel_visible(&chat)).unwrap());
    assert!(with_view(&c.w, &c.a, |v| v.message(&message)).unwrap());

    // Co-conscious does too.
    c.w.legacy_switch(&c.a, json!([entry("cocon", &kai)]));
    assert_eq!(front_of(&c.w, &c.a), vec![kai.clone()]);
    assert!(with_view(&c.w, &c.a, |v| v.message(&message)).unwrap());

    // Present does not: it is not part of the current front this view is built on.
    c.w.legacy_switch(&c.a, json!([entry("present", &kai)]));
    assert!(front_of(&c.w, &c.a).is_empty());
    assert!(!with_view(&c.w, &c.a, |v| v.message(&message)).unwrap());

    // The peer's account is not limited here (none of its members are listed).
    assert!(with_view(&c.w, &c.b, |v| v.message(&message)).unwrap());
}

/// D-110 inside the view: a chat kept to a subsystem counts when a part of it is fronting,
/// however deep, and a chat kept to a part does not count when only its subsystem is.
#[test]
fn a_kept_subsystem_counts_through_its_parts() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let (garden, garden_group) = w.subsystem_named(&a, "Garden");
    let (moss, moss_group) = w.subsystem_named(&a, "Moss");
    let fern = w.member(&a, "Fern");
    let june = w.member(&a, "June");
    w.group_member(&a, &garden_group, &moss);
    w.group_member(&a, &moss_group, &fern);
    let robin = w.member(&b, "Robin");
    let of_garden = w.private_channel(&a, &space, "Garden", &[&garden]);
    let garden_message = w.say(&b, &space, &of_garden, &[&robin], "for the garden");
    let of_fern = w.private_channel(&a, &space, "Fern", &[&fern]);
    let fern_message = w.say(&b, &space, &of_fern, &[&robin], "for fern");

    let sees = |w: &World| -> (bool, bool) {
        with_view(w, &a, |v| (v.channel_visible(&of_garden).unwrap(), v.channel_visible(&of_fern).unwrap()))
    };
    w.legacy_switch(&a, json!([entry("front", &moss)]));
    assert_eq!(sees(&w), (true, false), "Moss is a part of Garden, not in Fern's chat");
    w.legacy_switch(&a, json!([entry("front", &fern)]));
    assert_eq!(sees(&w), (true, true));
    w.legacy_switch(&a, json!([entry("front", &june)]));
    assert_eq!(sees(&w), (false, false));
    // Never upward: Garden fronting does not open the chat kept to Fern.
    w.legacy_switch(&a, json!([entry("front", &garden)]));
    assert_eq!(sees(&w), (true, false));

    // The messages follow their channels.
    w.legacy_switch(&a, json!([entry("front", &fern)]));
    assert!(with_view(&w, &a, |v| v.message(&garden_message)).unwrap());
    assert!(with_view(&w, &a, |v| v.message(&fern_message)).unwrap());
}

/// D-521 inside the view (`perms::with_parts`, keyed by member): two members whose prefs name one
/// subsystem group each count through its parts; a chat kept to a part counts for neither.
#[test]
fn two_containers_of_one_group_count_through_its_parts_d521() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let (foxglove, group) = w.subsystem_named(&a, "Foxglove");
    let san_tiago = w.member(&a, "San Tiago");
    w.subsystem(&a, &san_tiago, &group);
    let ivy = w.member(&a, "Ivy");
    w.group_member(&a, &group, &ivy);
    let of_foxglove = w.private_channel(&a, &space, "Foxglove", &[&foxglove]);
    let of_san_tiago = w.private_channel(&a, &space, "San Tiago", &[&san_tiago]);
    let of_ivy = w.private_channel(&a, &space, "Ivy", &[&ivy]);

    let sees = |w: &World| -> (bool, bool, bool) {
        with_view(w, &a, |v| {
            (
                v.channel_visible(&of_foxglove).unwrap(),
                v.channel_visible(&of_san_tiago).unwrap(),
                v.channel_visible(&of_ivy).unwrap(),
            )
        })
    };
    w.legacy_switch(&a, json!([entry("front", &ivy)]));
    assert_eq!(sees(&w), (true, true, true), "Ivy is inside both containers' group");
    w.legacy_switch(&a, json!([entry("front", &foxglove)]));
    assert_eq!(sees(&w), (true, false, false), "never sideways to San Tiago, never down to Ivy's chat");
    w.legacy_switch(&a, json!([entry("front", &san_tiago)]));
    assert_eq!(sees(&w), (false, true, false));
}

/// The internal space's `member_dm` (and any channel with a member list) is private to the
/// account's own front; a shared space's member list is not. An internal `member_dm` with no
/// listed member is invisible to search altogether, since the private rule is matched against the
/// listed members only.
#[test]
fn internal_member_dms_are_private_and_shared_member_lists_are_not() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let own = common::identity::internal(&mut w, &a);
    let dm_chat = w.channel(&a, &own, "member_dm", "Kai", json!({"member_ids": [kai]}));
    let note = w.say(&a, &own, &dm_chat, &[&kai], "hi");
    let unlisted = w.channel(&a, &own, "member_dm", "nobody", json!({"member_ids": []}));

    w.legacy_switch(&a, json!([entry("front", &kai)]));
    assert!(with_view(&w, &a, |v| v.channel_visible(&dm_chat)).unwrap());
    assert!(with_view(&w, &a, |v| v.message(&note)).unwrap());
    assert!(
        !with_view(&w, &a, |v| v.channel_visible(&unlisted)).unwrap(),
        "a member_dm with nobody listed reaches nobody, even with everyone fronting"
    );
    w.legacy_switch(&a, json!([entry("front", &june)]));
    assert!(!with_view(&w, &a, |v| v.channel_visible(&dm_chat)).unwrap(), "the listed member is not fronting");
    assert!(!with_view(&w, &a, |v| v.message(&note)).unwrap());

    // …but not for a shared space, where the list has no effect at all (D-155).
    let c = w.account("person", "c");
    let shared = w.space(&a, "shared", "Garden");
    w.join(&a, &shared, &c);
    let listed = w.channel(&a, &shared, "text", "Garden", json!({"member_ids": [kai]}));
    let public = w.say(&a, &shared, &listed, &[&kai], "hello");
    w.legacy_switch(&a, json!([entry("front", &june)]));
    assert!(with_view(&w, &a, |v| v.channel_visible(&listed)).unwrap());
    assert!(with_view(&w, &a, |v| v.message(&public)).unwrap());
}

/// Stored membership that is not a list of ids is never read as an empty list: it hides the
/// channel and its messages. (`perms::kept_to` reads the same row the opposite way — see the
/// `identity_consumers_perms` test of that name.)
// TODAY, NOT NECESSARILY RIGHT: IDENTITY.md §2, the `CurrentView::channel` row — "malformed
// membership never unrestricted (UI11b)"; slice I1's `ChatAccess.visible` must keep this.
#[test]
fn malformed_stored_membership_hides_the_channel() {
    let mut c = chat();
    c.w.c.execute("UPDATE channel SET member_ids = ?2 WHERE id = ?1", params![c.chat, r#"{"a": 1}"#]).unwrap();
    c.w.legacy_switch(&c.a, json!([entry("front", &c.kai)]));
    let seen = with_view(&c.w, &c.a, |v| (v.channel_visible(&c.chat).unwrap(), v.message(&c.message).unwrap()));
    assert_eq!(seen, (false, false));
}

/// Message audiences: `all`/absent is public, `system_only` is the author's account alone,
/// `members` is the author's account and a listed id in the reader's current front — with no
/// subsystem expansion, unlike channel membership.
// TODAY, NOT NECESSARILY RIGHT: IDENTITY.md §1.4 — message-level `members` audiences are never
// expanded today (§0.13); the resolver keeps them on recorded presence.
#[test]
fn a_members_audience_reads_the_current_front_without_expanding_subsystems() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let (garden, garden_group) = w.subsystem_named(&a, "Garden");
    let fern = w.member(&a, "Fern");
    w.group_member(&a, &garden_group, &fern);

    let public = w.say(&a, &space, &general, &[&kai], "violet everyone");
    let at = w.at();
    let system =
        w.say_at(&a, &space, &general, &[&kai], "violet system", at, json!({"visibility": {"mode": "system_only"}}));
    let at = w.at();
    let to_kai = w.say_at(
        &a,
        &space,
        &general,
        &[&kai],
        "violet kai",
        at,
        json!({"visibility": {"mode": "members", "member_ids": [kai]}}),
    );
    let at = w.at();
    let to_garden = w.say_at(
        &a,
        &space,
        &general,
        &[&kai],
        "violet garden",
        at,
        json!({"visibility": {"mode": "members", "member_ids": [garden]}}),
    );
    let at = w.at();
    let broken = w.say_at(&a, &space, &general, &[&kai], "violet broken", at, json!({"visibility": 7}));

    w.legacy_switch(&a, json!([entry("front", &fern)]));
    let own = with_view(&w, &a, |v| [&public, &system, &to_kai, &to_garden, &broken].map(|m| v.message(m).unwrap()));
    assert_eq!(own, [true, true, false, false, false], "own account, Fern fronting");
    let peer = with_view(&w, &b, |v| [&public, &system, &to_kai].map(|m| v.message(m).unwrap()));
    assert_eq!(peer, [true, false, false], "another account");

    // The listed member fronting reaches it; a part fronting does not (no expansion).
    w.legacy_switch(&a, json!([entry("front", &kai)]));
    assert!(with_view(&w, &a, |v| v.message(&to_kai)).unwrap());
    assert!(!with_view(&w, &a, |v| v.message(&to_garden)).unwrap());
}

/// A configured account's current front is its Body presence on layers whose ids are exactly the
/// original `front`/`cocon`, whatever a custom layer is called or how it displays.
// TODAY, NOT NECESSARILY RIGHT: IDENTITY.md §0.14 and §2's `CurrentView::channel` row — a custom
// layer never acquires the access role from its name or level; slice I1 replaces the hard-coded
// pool with the `access` purpose.
#[test]
fn a_named_account_counts_only_the_original_layer_ids() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let chat = w.private_channel(&a, &space, "Kai", &[&kai]);
    w.define(&a, &a, json!({"name": "Body"}));
    w.layer(&a, "quiet", "Fronting", 0);

    w.named_switch(&a, &a, json!([{"subject_type": "member", "subject_id": kai, "layer_id": "quiet"}]));
    assert!(front_of(&w, &a).is_empty(), "a custom layer is not the access pool");
    assert!(!with_view(&w, &a, |v| v.channel_visible(&chat)).unwrap());

    w.named_switch(&a, &a, json!([{"subject_type": "member", "subject_id": kai, "layer_id": "front"}]));
    assert_eq!(front_of(&w, &a), vec![kai.clone()]);
    assert!(with_view(&w, &a, |v| v.channel_visible(&chat)).unwrap());

    w.named_switch(&a, &a, json!([{"subject_type": "member", "subject_id": kai, "layer_id": "cocon"}]));
    assert!(with_view(&w, &a, |v| v.channel_visible(&chat)).unwrap());

    w.named_switch(&a, &a, json!([{"subject_type": "member", "subject_id": kai, "layer_id": "present"}]));
    assert!(front_of(&w, &a).is_empty());
    assert!(!with_view(&w, &a, |v| v.channel_visible(&chat)).unwrap());
}

/// `message_sql` (what search filters with, before its LIMIT) and `CurrentView::message` (what a
/// card or a blob read uses) agree on the same rows, including malformed audiences, and both say
/// the same thing for either account.
#[test]
fn the_sql_guard_and_the_view_agree() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let robin = w.member(&b, "Robin");
    let chat = w.private_channel(&a, &space, "Kai", &[&kai]);
    let mut all = vec![w.say(&a, &space, &general, &[&kai], "violet public")];
    let at = w.at();
    all.push(w.say_at(
        &a,
        &space,
        &general,
        &[&kai],
        "violet chosen",
        at,
        json!({"visibility": {"mode": "members", "member_ids": [kai]}}),
    ));
    let at = w.at();
    all.push(w.say_at(
        &a,
        &space,
        &general,
        &[&kai],
        "violet aside",
        at,
        json!({"visibility": {"mode": "system_only"}}),
    ));
    let at = w.at();
    all.push(w.say_at(&a, &space, &general, &[&kai], "violet broken", at, json!({"visibility": "no"})));
    all.push(w.say(&b, &space, &chat, &[&robin], "violet kept"));

    w.legacy_switch(&a, json!([entry("front", &kai)]));
    for (account, aside_readable) in [(&a, true), (&b, false)] {
        let sql = format!(
            "SELECT m.id, CASE WHEN {} THEN 1 ELSE 0 END FROM message m ORDER BY m.id",
            message_sql("?1", "?2", "?3", "?4", "?5")
        );
        let rows = with_view(&w, account, |v| {
            let (channels, front, cutoffs) = v.selection().unwrap();
            let mut st = w.c.prepare(&sql).unwrap();
            let rows: Vec<(String, bool)> = st
                .query_map(params![account, channels, front, cutoffs, 0i64], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            rows.into_iter().map(|(id, sql_ok)| (id.clone(), sql_ok, v.message(&id).unwrap())).collect::<Vec<_>>()
        });
        assert_eq!(rows.len(), all.len());
        for (id, sql_ok, view_ok) in rows {
            assert_eq!(sql_ok, view_ok, "{id} for {account}");
        }
        assert_eq!(with_view(&w, account, |v| v.message(&all[2])).unwrap(), aside_readable);
    }
}

/// Search itself: the kept chat's messages are only hits for a reader whose front reaches it, and
/// `from:` frames authors by the same rule as the cards.
#[test]
fn search_finds_what_the_view_admits() {
    let mut c = chat();
    let (kai, chat, june, message) = (c.kai.clone(), c.chat.clone(), c.june.clone(), c.message.clone());
    c.w.legacy_switch(&c.a, json!([entry("front", &june)]));
    assert!(hits(&c.w, &c.a, "violet").is_empty(), "the kept chat is invisible");
    c.w.legacy_switch(&c.a, json!([entry("front", &kai)]));
    assert_eq!(hits(&c.w, &c.a, "violet"), vec![message.clone()]);
    // `from:` names a member of the writing account, which this reader may see here.
    assert_eq!(hits(&c.w, &c.a, "from:Robin violet"), vec![message.clone()]);
    assert_eq!(hits(&c.w, &c.a, &format!("in:{chat} violet")), vec![message.clone()]);
    // The peer reads it without any front of its own.
    assert_eq!(hits(&c.w, &c.b, "violet"), vec![message.clone()]);
    // A stranger to the space sees nothing.
    let stranger = c.w.account("person", "c");
    assert!(hits(&c.w, &stranger, "violet").is_empty());
}

/// The REST message read answers the D-098 question differently from the search view:
/// `messages::list` gives a kept chat's messages to any account in the DM whichever of its members
/// is fronting, while the search view (and a blob read built on it) hides the chat unless a listed
/// member is in the current front.
// SUSPECTED BUG: two routes answer "may I read this kept chat now" differently today. Reproduce:
// a DM with a kept chat between two accounts, nobody (or only an unlisted member) fronting —
// `GET /channels/{id}/messages` lists the message; `GET /search/messages?q=…` does not.
// IDENTITY.md §2's `CurrentView::channel` row is the only place this is decided today; the
// resolver's `ChatAccess.visible` has to give both callers one answer.
#[test]
fn a_kept_chat_is_readable_through_neither_rest_nor_the_current_view() {
    let mut c = chat();
    let chat = c.chat.clone();
    let message = c.message.clone();
    let page = chorus_server::messages::Page::default();
    // The reader fronts June, not Kai: the view hides the chat kept to Kai, and every REST read of
    // it must hide it too (D-098).
    c.w.legacy_switch(&c.a, json!([entry("front", &c.june)]));
    assert!(!with_view(&c.w, &c.a, |v| v.channel_visible(&chat)).unwrap());
    let p = Principal::owner(&c.a);
    assert!(chorus_server::messages::list(&c.w.c, &p, &chat, &page).unwrap().is_none(), "the list hides it");
    assert!(chorus_server::messages::one(&c.w.c, &p, &message).unwrap().is_none(), "the message read hides it");
    assert!(chorus_server::messages::thread(&c.w.c, &p, &message, &page).unwrap().is_none(), "the thread hides it");
    assert!(chorus_server::messages::revisions(&c.w.c, &p, &message).unwrap().is_none(), "the revisions hide it");
    assert!(with_view(&c.w, &c.a, |v| v.card(&message)).unwrap().is_none(), "the card hides it");
    let space: String = c.w.c.query_row("SELECT space_id FROM channel WHERE id = ?1", [&chat], |r| r.get(0)).unwrap();
    // A thread under a message of the kept chat is hidden with it, even asked for directly.
    let thread = c.w.channel(&c.a, &space, "thread", "thread", json!({"parent_message_id": message}));
    let thread_page = chorus_server::messages::list(&c.w.c, &p, &thread, &page).unwrap();
    assert!(thread_page.is_none(), "a thread under a kept chat is hidden with it");
    // The space's channel list does not name it either.
    let listed_channels = |p: &Principal| -> Vec<String> {
        chorus_server::messages::channels(&c.w.c, p, &space).unwrap().unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["id"].as_str().map(str::to_string))
            .collect()
    };
    assert!(!listed_channels(&p).contains(&chat), "the channel list names a hidden kept chat");
    // The peer in the DM reads it too, with no front of its own (the channel is the DM's).
    let peer = Principal::owner(&c.b);
    let theirs = chorus_server::messages::list(&c.w.c, &peer, &chat, &page).unwrap().unwrap();
    assert_eq!(theirs["items"].as_array().unwrap().len(), 1, "the peer reads its own DM");
    assert!(chorus_server::messages::one(&c.w.c, &peer, &message).unwrap().is_some());
    // And once the reader fronts Kai, the same reads answer again.
    c.w.legacy_switch(&c.a, json!([entry("front", &c.kai)]));
    let p = Principal::owner(&c.a);
    let listed = chorus_server::messages::list(&c.w.c, &p, &chat, &page).unwrap().unwrap();
    assert_eq!(listed["items"].as_array().unwrap().len(), 1, "fronting Kai reads the chat");
    assert!(chorus_server::messages::one(&c.w.c, &p, &message).unwrap().is_some());
    let channels_again: Vec<String> = chorus_server::messages::channels(&c.w.c, &p, &space).unwrap().unwrap()["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["id"].as_str().map(str::to_string))
        .collect();
    assert!(channels_again.contains(&chat), "fronting Kai lists the chat again");
}

/// D9 r2 (finding 2): the kept-chat check answers only the kept-chat question. An archived channel
/// stays in the space's channel list (with `archived: true`) and stays readable over REST — the
/// channel list returned that flag before the kept-chat rule existed — and a thread under a deleted
/// parent does not 404 for the parent's deletion when the caller's own rules allow it.
#[test]
fn archived_channels_stay_listed_and_readable_over_rest() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let space = w.space(&a, "shared", "Garden");
    w.join(&a, &space, &b);
    let kai = w.member(&a, "Kai");
    let general = w.channel(&a, &space, "text", "general", json!({}));
    let scope = format!("space:{space}");
    let m1 = w.say(&a, &space, &general, &[&kai], "hello");
    let thread = w.channel(&a, &space, "thread", "thread", json!({"parent_message_id": m1}));
    w.say(&a, &space, &thread, &[&kai], "in the thread");
    w.op(&a, "channel.archive", &scope, &general, json!({}));
    let p = Principal::owner(&b);
    let channels = chorus_server::messages::channels(&w.c, &p, &space).unwrap().unwrap();
    let row = channels["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == json!(general))
        .expect("an archived channel is still listed");
    assert_eq!(row["archived"], json!(true));
    assert_eq!(
        chorus_server::messages::list(&w.c, &p, &general, &chorus_server::messages::Page::default()).unwrap().unwrap()
            ["items"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "an archived channel is still readable"
    );
    // the parent is deleted: the reader's own message, so the channel rule still allows the thread
    w.op(&a, "message.delete", &scope, &m1, json!({"message_id": m1}));
    let owner = Principal::owner(&a);
    assert!(
        chorus_server::messages::list(&w.c, &owner, &thread, &chorus_server::messages::Page::default())
            .unwrap()
            .is_some(),
        "a thread under a deleted parent does not 404 for that reason"
    );
}

/// D9 r2 (item 3): D-149's "not listed while so" applies to the kept-chat rule too. A delivered
/// `member_dm` notification names the hidden chat, its message id and the message's text, so
/// `GET /notifications` must drop it while no kept member fronts, and list it again when one does
/// (D-098: "its messages stay out of that account's lists, previews, pickers and search meanwhile").
#[test]
fn kept_dm_notifications_hide_while_no_kept_member_fronts() {
    let mut c = chat();
    let (chat, kai, june) = (c.chat.clone(), c.kai.clone(), c.june.clone());
    let robin: String =
        c.w.c.query_row("SELECT id FROM member WHERE account_id=?1 AND name='Robin'", [&c.b], |r| r.get(0)).unwrap();
    let space: String = c.w.c.query_row("SELECT space_id FROM channel WHERE id=?1", [&chat], |r| r.get(0)).unwrap();
    // Kai fronts while the peer writes, so the default "fronting" rule delivers the chat ping.
    c.w.legacy_switch(&c.a, json!([entry("front", &kai)]));
    let message = c.w.say(&c.b, &space, &chat, &[&robin], "meet Kai at 5");
    c.w.due();
    let listed = |w: &Chat, account: &str| -> Vec<String> {
        chorus_server::notifier::list(&w.w.c, account, 50).unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["message_id"].as_str().map(str::to_string))
            .collect()
    };
    assert!(listed(&c, &c.a).contains(&message), "Kai fronts, so the ping is listed");
    // June fronts: the chat kept to Kai is hidden, and D-149 stops listing its ping (D-098).
    c.w.legacy_switch(&c.a, json!([entry("front", &june)]));
    assert!(!listed(&c, &c.a).contains(&message), "the notification names a chat the reader cannot read");
    // Kai again: the item comes back (D-149 takes the source's availability, not a stored copy).
    c.w.legacy_switch(&c.a, json!([entry("front", &kai)]));
    assert!(listed(&c, &c.a).contains(&message), "fronting Kai lists it again");
}

/// D9 r2 (item 4): a reply elsewhere names its original only for a reader who can read it. A reply
/// in an ordinary DM channel pointing at a message in a chat kept to Kai is a plain message once
/// June fronts: `reply_to` is null and no `reply_to_channel_id` is set, exactly as
/// `CurrentView::card` already answers for search cards.
#[test]
fn a_kept_chat_reply_link_is_stripped_over_rest_when_no_kept_member_fronts() {
    let mut c = chat();
    let page = chorus_server::messages::Page::default();
    let space: String = c.w.c.query_row("SELECT space_id FROM channel WHERE id=?1", [&c.chat], |r| r.get(0)).unwrap();
    let open = c.w.channel(&c.a, &space, "text", "open", json!({}));
    // Kai fronts while the reply is written, so a reader who can read both sees the link
    c.w.legacy_switch(&c.a, json!([entry("front", &c.kai)]));
    let at = c.w.at();
    let reply =
        c.w.say_at(&c.a, &space, &open, &[&c.kai], "answering the kept chat", at, json!({"reply_to": c.message}));
    let p = Principal::owner(&c.a);
    let linked = chorus_server::messages::list(&c.w.c, &p, &open, &page).unwrap().unwrap();
    let item = &linked["items"].as_array().unwrap()[0];
    assert_eq!(item["reply_to"], json!(c.message), "a visible original is named");
    assert_eq!(item["reply_to_channel_id"], json!(c.chat), "and its channel");
    // June fronts: the kept chat is hidden, so the reply carries no trace of it
    c.w.legacy_switch(&c.a, json!([entry("front", &c.june)]));
    let plain = chorus_server::messages::list(&c.w.c, &p, &open, &page).unwrap().unwrap();
    let item = &plain["items"].as_array().unwrap()[0];
    assert!(item["reply_to"].is_null(), "the hidden original is not named");
    assert!(item.get("reply_to_channel_id").is_none(), "nor its channel");
    let one = chorus_server::messages::one(&c.w.c, &p, &reply).unwrap().unwrap();
    assert!(one["reply_to"].is_null(), "the one-message read strips it too");
    assert!(one.get("reply_to_channel_id").is_none());
}

/// D9 r2 (item 5): a write into a hidden kept chat is a 404 like every other read of it. It was a
/// 400 ("this private chat is kept to some of your members") that named the chat and its owners,
/// and a send-as a listed member wrote into it with a 201 and `message: null`.
#[test]
fn messages_send_returns_none_for_a_hidden_kept_chat() {
    let c = chat();
    let p = Principal::owner(&c.a);
    let count = |c: &Chat| -> i64 {
        c.w.c.query_row("SELECT count(*) FROM message WHERE channel_id=?1", [&c.chat], |r| r.get(0)).unwrap()
    };
    let before = count(&c);
    let input = chorus_server::messages::MessageIn { text: "probe".into(), ..Default::default() };
    let sent = chorus_server::messages::send(&c.w.c, &p, &c.chat, &input, 1_790_000_100_000);
    assert!(sent.unwrap().is_none(), "a hidden kept chat answers 404");
    assert_eq!(count(&c), before, "nothing is written into a chat the reader cannot see");
    // the listed member's own send-as is hidden by the same rule (no front names them)
    let as_kai = chorus_server::messages::MessageIn {
        text: "probe".into(),
        authors: Some(vec![c.kai.clone()]),
        ..Default::default()
    };
    let sent = chorus_server::messages::send(&c.w.c, &p, &c.chat, &as_kai, 1_790_000_100_001);
    assert!(sent.unwrap().is_none(), "send-as a listed member is hidden too");
    assert_eq!(count(&c), before, "still nothing written");
}

/// D9 r2 (item 6): `GET /channels/{id}/reads` answers nothing for a hidden kept chat, like every
/// other read of it. A 200 there (with the peer's account, the caller's message ids and times) is
/// an existence oracle for a chat the channel list and the message reads already 404.
#[test]
fn reads_of_a_hidden_kept_chat_answer_nothing() {
    let mut c = chat();
    let p = Principal::owner(&c.a);
    assert!(
        chorus_server::receipts::reads(&c.w.c, &p, &c.chat).unwrap().is_none(),
        "no reads for a chat the front cannot see"
    );
    c.w.legacy_switch(&c.a, json!([entry("front", &c.kai)]));
    assert!(chorus_server::receipts::reads(&c.w.c, &p, &c.chat).unwrap().is_some(), "fronting Kai answers again");
}

/// Finding 2 (round 4, D-098/D-443): a thread keeps its root chat's kept-to rule after the parent
/// message is purged. The parent's tombstone carries `channel_id`, so the walk still reaches
/// `#kept`; a front that names none of the kept members must not see the thread or its replies in
/// REST, the channel list or search.
#[test]
fn a_thread_in_a_kept_dm_chat_stays_hidden_from_non_listed_fronters_after_its_parent_is_purged() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let kai2 = w.member(&a, "Kai2");
    let kept = w.private_channel(&a, &space, "Kept", &[&kai]);
    let parent = w.say(&a, &space, &kept, &[&kai], "violet parent");
    let thread = w.channel(&a, &space, "thread", "t", json!({"parent_message_id": parent}));
    let reply = w.say(&a, &space, &thread, &[&kai], "violet reply");

    let dir = std::env::temp_dir().join(format!("chorus-kept-purge-{}", w.id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut cfg = config::Config::default();
    cfg.server.data_dir = dir.clone();

    let hidden = |w: &World| {
        let p = Principal::owner(&a);
        assert!(messages::one(&w.c, &p, &reply).unwrap().is_none(), "REST served the reply");
        let listed = messages::channels(&w.c, &p, &space).unwrap().unwrap();
        assert!(
            !listed["items"].as_array().unwrap().iter().any(|c| c["id"] == json!(thread)),
            "the channel list named the thread: {listed}"
        );
        assert!(!with_view(w, &a, |v| v.channel_visible(&thread)).unwrap(), "search saw the thread");
        assert!(!with_view(w, &a, |v| v.message(&reply)).unwrap(), "search saw the reply");
    };

    w.legacy_switch(&a, json!([entry("front", &kai2)]));
    hidden(&w);
    purge::run(&cfg, &mut w.c, &purge::Target::Message(parent.clone()), "test").unwrap();
    hidden(&w);

    // the listed member fronting still reaches the thread and its reply
    w.legacy_switch(&a, json!([entry("front", &kai)]));
    assert!(messages::one(&w.c, &Principal::owner(&a), &reply).unwrap().is_some(), "Kai lost the thread");
    assert!(with_view(&w, &a, |v| v.message(&reply)).unwrap(), "search hid it from Kai");
    let _ = std::fs::remove_dir_all(&dir);
}
