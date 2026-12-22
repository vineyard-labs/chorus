//! `docs/IDENTITY.md` §2's server rows for `profiles.rs` (and its callers `posts.rs` and
//! `spaces.rs`), pinned as they are today. Each function here is what the route calls, so these
//! are the answers `GET /accounts/{id}/members`, `…/members/{member}`, the post views and the
//! shared-chat author cards give.
//!
//! | call site | what it decides today, and from which inputs |
//! | --- | --- |
//! | `profiles::Viewer` | who a profile's audiences include: the account itself always; `server` everyone; `followers` an active follow viewer→owner; `following` owner→viewer; `friends` both; `buckets` an active follow **and** a present assignment in a live bucket of the owner's; `private`/malformed nobody. |
//! | `profiles::members` | the owner's members that are live, unarchived and whose `visibility` allows the viewer, in sort order; each card's `name` is the display name unless the viewer may also see the `name` part, `pronouns` follow their own part, `banner_blob` too, and role pills follow the chosen role field's audience (none with `members.view.pills == "off"`). |
//! | `profiles::profile` | the same for one member, plus `description`/`description_entities`/`birthday`/`banner_blob` under their own parts, custom fields under their own audience or `default_visibility` (empty values dropped), and `relationships`. |
//! | `profiles::relationships` | for another account, only rows last released to it (D-197, R2f2b; a follow with a permitted reveal path is needed) whose own audience still allows the viewer and whose target the viewer may open: an `external` row shows its label, and a member or account row is omitted rather than shown without its card (D-107). The owner sees its own rows live. |
//! | `profiles::names_for`, `pronouns_for`, `reaction_name_for` | a member met outside their profile: `names_for` always answers a name (the complete name only where its part reaches the viewer, else the display name); `pronouns_for` needs the profile open **and** the part; `reaction_name_for` needs the profile open, then gives the display name (else the complete name), otherwise nothing. |
//! | `profiles::visible_card` | a small card for a live, unarchived member whose profile opens for the viewer, with `account_id`; nothing otherwise. |
//! | `profiles::targets` | every account with a live member, each member the viewer may open, as a card with its `account_id`. |
//! | `profiles::blob_visible` | another account's avatar when the profile opens, or their banner when the profile opens **and** the banner part allows the viewer. |
//! | `posts::for_viewer` | a post's author cards: `profile` is whether the author's profile opens, the avatar only then, the complete name only where its own audience allows, and a reaction's member only where that member's profile opens. |
//! | `spaces::authors` | a shared space's author cards: members of other accounts who wrote a message the viewer can see publicly (or whom a DM chat's `member_ids` names while their account is in the space), minus every account that withheld `member_names` there. |

use crate::common;

use chorus_server::{posts, profiles};
use common::identity::{World, dm};
use serde_json::{Value, json};

/// An account `lanterns` with Kai and June, and `robin` as the other account.
struct Pair {
    w: World,
    a: String,
    b: String,
    kai: String,
    june: String,
}

fn pair() -> Pair {
    let mut w = World::new();
    let a = w.account("system", "lanterns");
    let b = w.account("person", "robin");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    Pair { w, a, b, kai, june }
}

fn ids(v: &Value) -> Vec<String> {
    v["items"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(str::to_string)).collect()
}

/// Each audience mode against the follow graph and the buckets (D-101, D-129).
#[test]
fn the_viewer_audiences_are_the_follow_graph_and_the_buckets() {
    let mut p = pair();
    let (a, b) = (p.a.clone(), p.b.clone());
    let aud = |mode: &str| json!({"mode": mode});
    let follower = profiles::Viewer::of(&p.w.c, &b, &a).unwrap();
    assert!(profiles::Viewer::of(&p.w.c, &a, &a).unwrap().allows(&aud("private")), "its own account sees all");
    assert!(follower.allows(&aud("server")));
    assert!(!follower.allows(&aud("followers")), "not following yet");
    assert!(!follower.allows(&aud("following")));
    assert!(!follower.allows(&aud("friends")));
    assert!(!follower.allows(&aud("private")));
    assert!(!follower.allows(&json!({"mode": "nonsense"})));
    assert!(!follower.allows(&Value::Null));

    p.w.follow(&b, &a);
    let follows = profiles::Viewer::of(&p.w.c, &b, &a).unwrap();
    assert!(follows.allows(&aud("followers")));
    assert!(!follows.allows(&aud("following")), "one way is not friends");
    assert!(!follows.allows(&aud("friends")));

    p.w.follow(&a, &b);
    let friends = profiles::Viewer::of(&p.w.c, &b, &a).unwrap();
    assert!(friends.allows(&aud("friends")) && friends.allows(&aud("following")));

    // A bucket only counts for a follower who is present in it.
    let close = p.w.bucket(&a, "close", json!({}));
    p.w.bucket_assign(&a, &close, &b);
    let bucketed = profiles::Viewer::of(&p.w.c, &b, &a).unwrap();
    assert!(bucketed.allows(&json!({"mode": "buckets", "bucket_ids": [close]})));
    assert!(!bucketed.allows(&json!({"mode": "buckets", "bucket_ids": ["another"]})));
    assert!(!bucketed.allows(&json!({"mode": "buckets"})), "no list, no access");
}

/// `members` lists only the members whose profile opens for the viewer; a fresh member's profile is
/// private, an archived one is gone, and `pills: "off"` drops roles.
#[test]
fn members_lists_what_the_viewer_may_open() {
    let mut p = pair();
    let (a, b) = (p.a.clone(), p.b.clone());
    let (kai, june) = (p.kai.clone(), p.june.clone());
    assert!(ids(&profiles::members(&p.w.c, &b, &a).unwrap()).is_empty(), "profiles start private");

    p.w.visible(&a, &kai, json!({"mode": "server"}), json!({}));
    p.w.pref(&a, "members.view", json!({"pills": "off"}));
    let list = profiles::members(&p.w.c, &b, &a).unwrap();
    assert_eq!(ids(&list), vec![kai.clone()], "June's profile is private");
    assert_eq!(list["items"][0]["roles"], json!([]), "pills off");
    // The owner sees every member regardless.
    assert_eq!(ids(&profiles::members(&p.w.c, &a, &a).unwrap()).len(), 2);

    p.w.archive(&a, &kai);
    assert!(ids(&profiles::members(&p.w.c, &b, &a).unwrap()).is_empty(), "archived is not listed");
    let _ = june;
}

/// The complete name is a part of its own: a viewer who may open the profile still sees only the
/// display name unless the `name` part reaches them.
#[test]
fn the_complete_name_and_the_display_name_are_different_answers() {
    let mut p = pair();
    let (a, b) = (p.a.clone(), p.b.clone());
    let kai = p.w.member_with(&a, json!({"name": "Kaia", "display_name": "K"}));
    p.w.visible(&a, &kai, json!({"mode": "server"}), json!({}));
    let card = &profiles::members(&p.w.c, &b, &a).unwrap()["items"][0];
    assert_eq!(card["name"], "K", "the display name, not the complete name");
    assert_eq!(card["display_name"], "K");
    p.w.visible(&a, &kai, json!({"mode": "server"}), json!({"name": {"mode": "server"}}));
    let card = &profiles::members(&p.w.c, &b, &a).unwrap()["items"][0];
    assert_eq!(card["name"], "Kaia", "the complete name once its own audience allows it");
    // Without a display name the complete name follows the profile instead.
    let june = p.w.member_with(&a, json!({"name": "June"}));
    p.w.visible(&a, &june, json!({"mode": "server"}), json!({"name": {"mode": "private"}}));
    let card = &profiles::members(&p.w.c, &b, &a).unwrap()["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == json!(june))
        .cloned()
        .unwrap();
    assert_eq!(card["name"], "June");
}

/// A profile's parts are each their own answer.
#[test]
fn a_profile_shows_each_part_under_its_own_audience() {
    let mut p = pair();
    let (a, b) = (p.a.clone(), p.b.clone());
    let kai = p.w.member_with(
        &a,
        json!({"name": "Kai", "pronouns": "they", "description": "a garden",
               "birthday": "1999-01-01", "banner_blob": "banner-hash"}),
    );
    p.w.visible(
        &a,
        &kai,
        json!({"mode": "server"}),
        json!({"pronouns": {"mode": "server"}, "description": {"mode": "private"},
               "birthday": {"mode": "server"}, "banner": {"mode": "private"}}),
    );
    let profile = profiles::profile(&p.w.c, &b, &a, &kai).unwrap().unwrap();
    assert_eq!(profile["pronouns"], "they");
    assert_eq!(profile["description"], Value::Null, "the description part is private");
    assert_eq!(profile["description_entities"], json!([]));
    assert_eq!(profile["birthday"], "1999-01-01");
    assert_eq!(profile["banner_blob"], Value::Null, "the banner part is private");
    // A member the viewer may not open answers exactly like one that is not there.
    assert!(profiles::profile(&p.w.c, &b, &a, &p.june.clone()).unwrap().is_none());
    assert!(profiles::profile(&p.w.c, &b, &a, "no-such-member").unwrap().is_none());
}

/// A relationship shows only with both ends visible: its own audience, and a target whose profile
/// opens for the viewer (D-107).
#[test]
fn a_relationship_needs_both_ends_visible() {
    let mut p = pair();
    let (a, b) = (p.a.clone(), p.b.clone());
    let kai = p.kai.clone();
    let rin = p.june.clone();
    // Another account is shown relations only through a release, which needs a reveal path: a follow.
    p.w.follow(&b, &a);
    p.w.visible(&a, &kai, json!({"mode": "server"}), json!({}));
    let scope = format!("account:{a}");
    let kind = p.w.id();
    p.w.op(&a, "reltype.set", &scope, &kind, json!({"name": "partner"}));
    let rel = p.w.id();
    p.w.op(
        &a,
        "relationship.set",
        &scope,
        &rel,
        json!({"from_member_id": kai, "to_kind": "member", "to_id": rin, "type_id": kind,
               "visibility": {"mode": "server"}}),
    );
    let release = |p: &Pair| chorus_server::identity_release::tick(&p.w.c, i64::MAX / 2).unwrap();
    release(&p);
    assert_eq!(profiles::relationships(&p.w.c, &b, &a, &kai).unwrap(), json!([]), "the target is private");
    p.w.visible(&a, &rin, json!({"mode": "server"}), json!({}));
    assert_eq!(profiles::relationships(&p.w.c, &b, &a, &kai).unwrap(), json!([]), "not released yet");
    release(&p);
    let shown = profiles::relationships(&p.w.c, &b, &a, &kai).unwrap();
    assert_eq!(shown[0]["type"], "partner");
    assert_eq!(shown[0]["target"]["id"], json!(rin));

    // An external one shows only its label.
    let ext = p.w.id();
    p.w.op(
        &a,
        "relationship.set",
        &scope,
        &ext,
        json!({"from_member_id": kai, "to_kind": "external", "to_label": "a friend",
               "type_id": kind, "visibility": {"mode": "server"}}),
    );
    release(&p);
    let shown = profiles::relationships(&p.w.c, &b, &a, &kai).unwrap();
    assert!(shown.as_array().unwrap().iter().any(|r| r["target"] == json!({"name": "a friend"})));
    // The relationship's own audience still applies, at once.
    p.w.op(&a, "relationship.set", &scope, &rel, json!({"visibility": {"mode": "private"}}));
    let shown = profiles::relationships(&p.w.c, &b, &a, &kai).unwrap();
    assert!(!shown.as_array().unwrap().iter().any(|r| r["target"]["id"] == json!(rin)));
}

/// `names_for` answers a name even for a closed profile: the display name when the member has one
/// (never the complete name behind it), and the complete name when they do not. The pronouns of an
/// author card and a reaction's member name do not answer at all then (those go through
/// `spaces::authors` and `posts::for_viewer`, where the routes reach them).
#[test]
fn names_for_answers_a_closed_profile() {
    let mut p = pair();
    let (a, b) = (p.a.clone(), p.b.clone());
    let kai = p.w.member_with(&a, json!({"name": "Kaia", "display_name": "K", "pronouns": "they"}));
    let plain = p.w.member_with(&a, json!({"name": "Plain"}));
    p.w.visible(&a, &kai, json!({"mode": "private"}), json!({"pronouns": {"mode": "server"}}));
    p.w.visible(&a, &plain, json!({"mode": "private"}), json!({}));
    assert_eq!(profiles::names_for(&p.w.c, &b, &kai).unwrap().unwrap().0, "K", "the display name");
    assert_eq!(
        profiles::names_for(&p.w.c, &b, &plain).unwrap().unwrap().0,
        "Plain",
        "a closed profile with no display name still gives the complete name"
    );
    assert!(profiles::visible_card(&p.w.c, &b, &kai).unwrap().is_none());

    p.w.visible(&a, &kai, json!({"mode": "server"}), json!({"pronouns": {"mode": "server"}}));
    assert_eq!(profiles::names_for(&p.w.c, &b, &kai).unwrap().unwrap().0, "K");
    assert_eq!(profiles::visible_card(&p.w.c, &b, &kai).unwrap().unwrap()["account_id"], json!(a));
    // A member the server doesn't have gives nothing at all.
    assert!(profiles::names_for(&p.w.c, &b, "ghost").unwrap().is_none());
    // The owner reads its own private profile.
    p.w.visible(&a, &kai, json!({"mode": "private"}), json!({"name": {"mode": "private"}}));
    assert_eq!(ids(&profiles::members(&p.w.c, &a, &a).unwrap()).len(), 4);
}

/// A blob read through the profile rule: the avatar when the profile opens, the banner only when
/// the banner part does too.
#[test]
fn blob_visible_follows_the_profile_and_the_banner_part() {
    let mut p = pair();
    let (a, b) = (p.a.clone(), p.b.clone());
    let kai = p.w.member_with(&a, json!({"name": "Kai", "avatar_blob": "avatar", "banner_blob": "banner"}));
    p.w.visible(&a, &kai, json!({"mode": "private"}), json!({"banner": {"mode": "server"}}));
    assert!(!profiles::blob_visible(&p.w.c, &b, "avatar").unwrap());
    assert!(!profiles::blob_visible(&p.w.c, &b, "banner").unwrap(), "a private profile hides both");
    p.w.visible(&a, &kai, json!({"mode": "server"}), json!({"banner": {"mode": "private"}}));
    assert!(profiles::blob_visible(&p.w.c, &b, "avatar").unwrap());
    assert!(!profiles::blob_visible(&p.w.c, &b, "banner").unwrap(), "the banner part is private");
    p.w.visible(&a, &kai, json!({"mode": "server"}), json!({"banner": {"mode": "server"}}));
    assert!(profiles::blob_visible(&p.w.c, &b, "banner").unwrap());
    // This rule is for another account's files only: the owner's own reads never come through it.
    assert!(!profiles::blob_visible(&p.w.c, &a, "banner").unwrap());
}

/// A post's author cards carry the profile rule, and a reaction names its member only where that
/// member's profile opens.
#[test]
fn a_posts_author_cards_and_reaction_names_follow_the_profile_rule() {
    let mut w = World::new();
    let a = w.account("system", "lanterns");
    let b = w.account("person", "robin");
    let space = w.space(&a, "shared", "Garden");
    w.join(&a, &space, &b);
    let kai = w.member_with(&a, json!({"name": "Kai", "avatar_blob": "avatar"}));
    let scope = format!("account:{a}");
    w.visible(&a, &kai, json!({"mode": "private"}), json!({}));
    let post = w.id();
    w.op(
        &a,
        "post.create",
        &scope,
        &post,
        json!({"kind": "entry", "text": "violet", "authors": [kai],
               "visibility": {"mode": "server"}}),
    );
    let one = posts::one(&w.c, &b, &post).unwrap().unwrap();
    assert_eq!(one["author_cards"][0]["profile"], json!(false));
    assert_eq!(one["author_cards"][0]["avatar_blob"], Value::Null);
    assert_eq!(one["author_cards"][0]["name"], "Kai", "a name regardless (names_for)");

    w.visible(&a, &kai, json!({"mode": "server"}), json!({}));
    let one = posts::one(&w.c, &b, &post).unwrap().unwrap();
    assert_eq!(one["author_cards"][0]["profile"], json!(true));
    assert_eq!(one["author_cards"][0]["avatar_blob"], "avatar");

    // A reaction by their member on the same post: named only where the profile opens.
    w.visible(&a, &kai, json!({"mode": "private"}), json!({}));
    let scope_space = format!("space:{space}");
    let reaction = w.id();
    w.op(
        &a,
        "reaction.add",
        &scope_space,
        &reaction,
        json!({"target_type": "post", "target_id": post, "emoji": "heart", "member_id": kai}),
    );
    let one = posts::one(&w.c, &b, &post).unwrap().unwrap();
    let r = &one["reactions"][0];
    assert_eq!(r["member_id"], Value::Null, "the reaction counts, without saying whose");
    assert_eq!(r["member_name"], Value::Null);
    w.visible(&a, &kai, json!({"mode": "server"}), json!({}));
    let one = posts::one(&w.c, &b, &post).unwrap().unwrap();
    assert_eq!(one["reactions"][0]["member_name"], "Kai");
}

/// A shared space's author cards: another account's member who wrote a public message (or is
/// named in a DM chat's list), and no cards at all when that account withholds member names.
#[test]
fn shared_space_author_cards_follow_the_messages_and_the_sharing_setting() {
    let mut w = World::new();
    let a = w.account("system", "lanterns");
    let b = w.account("person", "robin");
    let space = w.space(&a, "shared", "Garden");
    w.join(&a, &space, &b);
    let general = w.channel(&a, &space, "text", "general", json!({}));
    let kai = w.member(&a, "Kai");
    assert_eq!(chorus_server::access::redact::authors(&w.c, &b, &space).unwrap()["members"], json!([]), "nothing yet");
    w.say(&a, &space, &general, &[&kai], "hello");
    let cards = chorus_server::access::redact::authors(&w.c, &b, &space).unwrap();
    assert_eq!(cards["members"][0]["id"], json!(kai));
    assert_eq!(cards["members"][0]["name"], json!("Kai"));
    let account_scope = format!("account:{a}");

    // A DM chat listing one of their members gives a card before they write there.
    let (dm_space, _) = dm(&mut w, &a, &b);
    let june = w.member(&a, "June");
    w.private_channel(&a, &dm_space, "June", &[&june]);
    let cards = chorus_server::access::redact::authors(&w.c, &b, &dm_space).unwrap();
    assert_eq!(cards["members"][0]["id"], json!(june));

    // Pronouns on an author card are a profile part with their own audience (D-147): a closed
    // profile hides them, an open one shows only what the part allows.
    w.op(&a, "member.set", &account_scope, &kai, json!({"pronouns": "they"}));
    w.visible(&a, &kai, json!({"mode": "private"}), json!({"pronouns": {"mode": "server"}}));
    w.say(&a, &space, &general, &[&kai], "again");
    let cards = chorus_server::access::redact::authors(&w.c, &b, &space).unwrap();
    assert!(cards["members"][0]["pronouns"].is_null(), "a closed profile hides its parts");
    w.visible(&a, &kai, json!({"mode": "server"}), json!({"pronouns": {"mode": "private"}}));
    let cards = chorus_server::access::redact::authors(&w.c, &b, &space).unwrap();
    assert!(cards["members"][0]["pronouns"].is_null(), "the pronouns part is private");
    w.visible(&a, &kai, json!({"mode": "server"}), json!({"pronouns": {"mode": "server"}}));
    let cards = chorus_server::access::redact::authors(&w.c, &b, &space).unwrap();
    assert_eq!(cards["members"][0]["pronouns"], "they");

    // Withholding member names removes every card of that account in that space.
    let scope = format!("space:{space}");
    let id = w.id();
    w.op(&a, "space.set_sharing", &scope, &space, json!({"member_names": false}));
    let _ = id;
    assert_eq!(chorus_server::access::redact::authors(&w.c, &b, &space).unwrap()["members"], json!([]));
}

/// `targets` lists every account's members the viewer may open, each with its `account_id`.
#[test]
fn targets_lists_only_what_the_viewer_may_open() {
    let mut p = pair();
    let (a, b) = (p.a.clone(), p.b.clone());
    let kai = p.kai.clone();
    p.w.visible(&a, &kai, json!({"mode": "server"}), json!({}));
    let all = profiles::targets(&p.w.c, &b).unwrap();
    let mine: Vec<&Value> = all["items"].as_array().unwrap().iter().filter(|c| c["account_id"] == json!(a)).collect();
    assert_eq!(mine.len(), 1, "only Kai's profile opens");
    assert_eq!(mine[0]["id"], json!(kai));
    // Archived ones disappear from the directory too.
    p.w.archive(&a, &kai);
    let all = profiles::targets(&p.w.c, &b).unwrap();
    assert!(all["items"].as_array().unwrap().iter().all(|c| c["account_id"] != json!(a)));
}
