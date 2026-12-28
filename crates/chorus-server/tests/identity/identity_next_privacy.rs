//! What the subsystem switches, the fronting layers (S1a) and a maintainer (I3m) tell somebody else: nothing, until
//! one of ours does something. Most of it is asked of two worlds that differ in the setting and in nothing else, op
//! for op, so that every id, time and sequence number is the same: what another account gets from either has to be
//! the same text at every moment, the waiting reveals included.

use crate::common;

use chorus_core::identity;
use chorus_core::identity::access::{Kept, Speakers};
use chorus_core::sync::{CAP_IDENT2, CAP_IDENT3, CAP_IDENT4, CAP_SEAL1};
use chorus_server::access::identity as resolver;
use chorus_server::access::read::CurrentView;
use chorus_server::api_data::Principal;
use chorus_server::search::{self, MessageQuery};
use chorus_server::{
    accounts, activity, app, held, identity_release, messages, notifier, posts, profiles, receipts, space_fronts,
    spaces,
};
use common::identity::{NOW, World, dm, internal};
use serde_json::{Value, json};

/// The entity of the preference writes here: always the same, so that the two worlds keep the same ids.
const PREF: &str = "01a0c450-6c02-7202-8202-0202020202ff";
const PURPOSES: [&str; 5] = ["access", "authorship", "chat_alerts", "mentions", "reading"];

/// `a` is a system: Garden, whose subsystem holds Moss, and Sage beside them. `b` follows it, shares a space with it
/// and has a private chat with Moss and one with Garden.
struct Fix {
    w: World,
    a: String,
    b: String,
    garden: String,
    moss: String,
    sage: String,
    group: String,
    robin: String,
    shared: String,
    general: String,
    dm: String,
    with_moss: String,
    with_garden: String,
}

fn fix() -> Fix {
    let mut w = World::new();
    let (a, b) = (w.account("system", "lanterns"), w.account("person", "robin"));
    let (garden, group) = w.subsystem_named(&a, "Garden");
    let (moss, sage) = (w.member(&a, "Moss"), w.member(&a, "Sage"));
    w.group_member(&a, &group, &moss);
    let robin = w.member(&b, "Robin");
    for m in [&garden, &moss, &sage] {
        w.visible(&a, m, json!({"mode": "server"}), json!({}));
    }
    let scope = format!("account:{a}");
    let follow = w.follow(&b, &a);
    let ceiling = json!({"share_current_front": true, "switch_notifications": true, "levels": ["front", "cocon"],
        "delay": {"min_s": 600, "max_s": 600}, "time": {"mode": "exact"}, "share_history": true, "share_stats": true});
    w.op(&a, "follow.set_ceiling", &scope, &follow, json!({"ceiling": ceiling}));
    let shared = w.space(&a, "shared", "Den");
    w.join(&a, &shared, &b);
    let general = w.channel(&a, &shared, "text", "general", json!({}));
    w.op(&a, "space.set_sharing", &format!("space:{shared}"), &shared, json!({"fronts": true, "fronts_delay_min": 10}));
    w.post_at(&a, &[&moss], "a note by moss", NOW + 5_000);
    let (dm, _) = dm(&mut w, &a, &b);
    let with_moss = w.private_channel(&a, &dm, "Moss", &[&moss]);
    let with_garden = w.private_channel(&a, &dm, "Garden", &[&garden]);
    Fix { w, a, b, garden, moss, sage, group, robin, shared, general, dm, with_moss, with_garden }
}

impl Fix {
    fn scope(&self) -> String {
        format!("account:{}", self.a)
    }

    /// A switch of Garden's subsystem: the three ops the apps write.
    fn turn(&mut self, effects: Value) {
        let (a, scope) = (self.a.clone(), self.scope());
        let (ty, patches) = identity::template_patches(&a, "contains").unwrap();
        for patch in patches {
            self.w.push(&a, "reltype.set", &scope, &ty, patch).expect("the type");
        }
        let mut row = json!({"form": "v2", "type_id": ty, "visibility": {"mode": "private"}, "migration_source": self.pref(),
            "ends": [{"role": "from", "kind": "member", "id": self.garden}, {"role": "to", "kind": "group", "id": self.group}]});
        for key in identity::EFFECT_KEYS {
            row[key] = effects.get(key).cloned().unwrap_or(json!("inherit"));
        }
        let id = identity::legacy_contains_id(&a, &self.garden);
        self.w.push(&a, "relationship.set", &scope, &id, row).expect("the row");
    }

    fn pref(&self) -> String {
        let key = format!("member_subsystem:{}", self.garden);
        self.w.c.query_row("SELECT op_id FROM pref WHERE key = ?1", [key], |r| r.get(0)).unwrap()
    }

    /// As many ops as [`Fix::turn`] writes, about nothing.
    fn idle(&mut self, ops: usize) {
        let (a, scope) = (self.a.clone(), self.scope());
        for _ in 0..ops {
            self.w.push(&a, "pref.set", &scope, PREF, json!({"device": "", "key": "theme", "value": "dark"})).unwrap();
        }
    }

    fn layers(&mut self, value: Value) {
        let (a, scope) = (self.a.clone(), self.scope());
        let p = json!({"device": "", "key": "identity.fronting_layers", "value": value});
        self.w.push(&a, "pref.set", &scope, PREF, p).expect("the layers");
    }

    fn front(&mut self, members: &[&str]) {
        let a = self.a.clone();
        self.w.legacy_switch(&a, members.iter().map(|m| World::entry("front", m)).collect());
    }

    /// `m` ends, and `maintainer` keeps their chats.
    fn end(&mut self, m: &str, maintainer: Option<&str>) -> String {
        let (a, scope, id) = (self.a.clone(), self.scope(), self.w.id());
        let mut p = json!({"effective_at": NOW, "scope": "partial",
            "entries": [{"id": "e", "from": [m], "to": [], "mode": "ended", "past": "keep", "counts": "split", "handles": "keep"}]});
        if let Some(maintainer) = maintainer {
            p["maintainer"] = json!(maintainer);
        }
        self.w.push(&a, "remap.create", &scope, &id, p).expect("the remap");
        id
    }

    /// Everything `b` gets of `a` at `now`, once what is due by then is out.
    fn outside(&self, now: i64) -> Vec<(&'static str, String)> {
        let (c, a, b) = (&self.w.c, self.a.as_str(), self.b.as_str());
        notifier::process_due(c, now).unwrap();
        space_fronts::process_due(c, now).unwrap();
        identity_release::tick(c, now).unwrap();
        activity::process_due(c, now).unwrap();
        let me = Principal::owner(b);
        // (a notification's own id is random)
        let mut inbox = notifier::list(c, b, 200).unwrap();
        for item in inbox["items"].as_array_mut().unwrap() {
            item.as_object_mut().unwrap().remove("id");
        }
        let mut out = vec![
            ("members", profiles::members(c, b, a).unwrap().to_string()),
            ("targets", profiles::targets(c, b).unwrap().to_string()),
            ("posts", posts::list(c, b, &Default::default()).unwrap().to_string()),
            ("spaces", spaces::list(c, b).unwrap().to_string()),
            ("space fronts", space_fronts::list(c, b, &self.shared).unwrap().to_string()),
            ("front", format!("{:?}", notifier::follower_view_at(c, b, a, now).unwrap())),
            ("inbox", inbox.to_string()),
        ];
        for m in [&self.garden, &self.moss, &self.sage] {
            out.push(("profile", format!("{:?}", profiles::profile(c, b, a, m).unwrap())));
            let of = posts::PostQuery { author: Some(m.clone()), ..Default::default() };
            out.push(("posts of one", posts::list(c, b, &of).unwrap().to_string()));
            let shown = identity_release::visible_relations(c, b, a, m).unwrap();
            assert!(shown.is_empty(), "a subsystem's link is nobody else's business");
        }
        for ch in [&self.general, &self.with_moss, &self.with_garden] {
            out.push(("messages", format!("{:?}", messages::list(c, &me, ch, &Default::default()).unwrap())));
            out.push(("reads", format!("{:?}", receipts::reads(c, &me, ch).unwrap())));
        }
        out
    }
}

type Setting = (&'static str, usize, fn(&mut Fix));

/// Every setting of S1a, turned the way that isn't the default, and how many ops that is.
fn settings() -> Vec<Setting> {
    fn present(f: &mut Fix) {
        let all: serde_json::Map<String, Value> =
            PURPOSES.map(|p| (p.to_string(), json!({"forward": "inherit", "back": true}))).into_iter().collect();
        f.turn(json!({ "present": all }));
    }
    vec![
        ("side off", 3, |f| f.turn(json!({"side": {"forward": "inherit", "back": null}}))),
        ("chat off", 3, |f| {
            f.turn(json!({"see": {"forward": "inherit", "back": null}, "act": {"forward": "inherit", "back": null}}))
        }),
        ("posts off", 3, |f| f.turn(json!({"posts": {"forward": null, "back": "inherit"}}))),
        ("see on", 3, |f| f.turn(json!({"see": {"forward": true, "back": "inherit"}}))),
        ("act on", 3, |f| f.turn(json!({"act": {"forward": true, "back": "inherit"}}))),
        ("shown on", 3, |f| f.turn(json!({"shown": {"forward": "inherit", "back": true}}))),
        ("present on", 3, present),
        ("only the front layer", 1, |f| f.layers(json!(["front"]))),
    ]
}

/// Runs `then` in a world with the setting and in one without, comparing what `b` gets at every minute of most of an hour. Two
/// switches wait for their ten minutes when the setting changes.
fn nothing_shows(what: &str, set: impl Fn(&mut Fix), idle: usize, then: impl Fn(&mut Fix)) {
    let mut worlds = [fix(), fix()];
    for (i, f) in worlds.iter_mut().enumerate() {
        let (sage, moss) = (f.sage.clone(), f.moss.clone());
        f.front(&[&sage]);
        f.front(&[&moss]);
        // (when a space shows it is drawn at random, once: the same for both, and a setting that draws again differs)
        let due = "UPDATE space_front_view SET due_at = ?1 WHERE due_at IS NOT NULL";
        assert_eq!(f.w.c.execute(due, [NOW + 1_000_000]).unwrap(), 1, "{what}: the space's front waits too");
        if i == 0 {
            set(f)
        } else {
            f.idle(idle)
        }
        then(f);
    }
    let [with, without] = &mut worlds;
    let start = with.w.at();
    assert_eq!(start, without.w.at(), "{what}: the same number of ops");
    let told = |all: &[(&str, String)]| all.iter().any(|(_, text)| text.contains("Moss is fronting"));
    let mut came = Vec::new();
    for step in 0..=45 {
        let now = start + step * 60_000;
        let (one, other) = (with.outside(now), without.outside(now));
        for ((surface, a), (_, b)) in one.iter().zip(&other) {
            assert_eq!(a, b, "{what}: {surface}, {step}");
        }
        came.extend(told(&one).then_some(step));
    }
    assert!((10..20).contains(&came[0]), "{what}: the switch comes out after its ten minutes: {came:?}");
}

/// The comparison does see something: a member of ours turned private is one op too, and they do show.
#[test]
#[should_panic(expected = "a member hidden: members")]
fn the_comparison_sees_what_shows() {
    let hide = |f: &mut Fix| {
        let (a, sage) = (f.a.clone(), f.sage.clone());
        f.w.visible(&a, &sage, json!({"mode": "private"}), json!({}));
    };
    nothing_shows("a member hidden", hide, 2, |_| {});
}

/// Flipping any switch, the layers too, shows nowhere, and what waits for its delay goes out no earlier: the plan's
/// rows on switches, "shows as fronting with M", "counts as fronting" and layers.
#[test]
fn no_setting_shows_outside_or_moves_a_reveal() {
    for (what, ops, set) in settings() {
        nothing_shows(what, set, ops, |_| {});
    }
}

/// "Counts as fronting" moves nobody's view of who fronts. Their side asks for `@front` and still sees no more than
/// it wrote: whom of ours that reaches is ours.
#[test]
fn present_moves_no_front_view_or_reveal() {
    let (what, ops, present) = settings().swap_remove(6);
    assert_eq!(what, "present on");
    nothing_shows(what, present, ops, |f| {
        let (b, shared, general, robin, a) =
            (f.b.clone(), f.shared.clone(), f.general.clone(), f.robin.clone(), f.a.clone());
        let at = f.w.at();
        let asks = json!({"entities": [World::mention_front(Some(&a))]});
        f.w.say_at(&b, &shared, &general, &[&robin], "@front hello", at, asks);
    });
    // (ours is told once either way)
    let mut f = fix();
    present(&mut f);
    let moss = f.moss.clone();
    f.front(&[&moss]);
    let (b, shared, general, robin, a) =
        (f.b.clone(), f.shared.clone(), f.general.clone(), f.robin.clone(), f.a.clone());
    let at = f.w.at();
    f.w.say_at(&b, &shared, &general, &[&robin], "@front", at, json!({"entities": [World::mention_front(Some(&a))]}));
    assert_eq!((f.w.queued(&a, "mention").len(), f.w.queued(&b, "mention").len()), (1, 0));
}

/// The row is written with private visibility, and no surface lists it, whichever end is asked and however long
/// after.
#[test]
fn a_subsystem_link_row_is_never_visible_outside() {
    let mut f = fix();
    f.turn(json!({"see": {"forward": true, "back": "inherit"}}));
    let row = identity::legacy_contains_id(&f.a, &f.garden);
    let stored: String =
        f.w.c.query_row("SELECT visibility FROM relationship WHERE id = ?1", [&row], |r| r.get(0)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&stored).unwrap(), json!({"mode": "private"}));
    for now in [NOW, NOW + 3_600_000, i64::MAX / 4] {
        for (surface, text) in f.outside(now) {
            assert!(!text.contains(&row) && !text.contains(&f.group), "{surface}: {text}");
        }
    }
}

/// D-441, D-452: whose posts a profile lists by its subsystem is said on our own devices only. The server lists each
/// post under its own author, to us and to others, however the switch stands.
#[test]
fn subsystem_posts_one_level_own_device_only() {
    let mut f = fix();
    let listed = |f: &Fix, viewer: &str, m: &str| {
        let q = posts::PostQuery { author: Some(m.to_string()), ..Default::default() };
        posts::list(&f.w.c, viewer, &q).unwrap()["items"].as_array().unwrap().len()
    };
    for on in [None, Some(false), Some(true)] {
        if let Some(on) = on {
            f.turn(json!({"posts": {"forward": on.then_some(true), "back": "inherit"}}));
        }
        for viewer in [&f.a, &f.b] {
            assert_eq!((listed(&f, viewer, &f.moss), listed(&f, viewer, &f.garden)), (1, 0), "{on:?}");
        }
    }
}

/// "M may speak in chats of everyone inside": the other side learns of it when Garden writes there, by the message.
#[test]
fn act_is_seen_outside_only_by_the_message_it_allows() {
    let mut f = fix();
    let (a, b, dm, ch, garden) = (f.a.clone(), f.b.clone(), f.dm.clone(), f.with_moss.clone(), f.garden.clone());
    let says = json!({"channel_id": ch, "authors": [garden], "text": "it's Garden", "entities": []});
    let (scope, id) = (format!("space:{dm}"), f.w.id());
    let no = f.w.refused(&a, "message.send", &scope, &id, says.clone());
    assert_eq!(no, "this private chat is kept to some of your members: only they can speak here");
    let before = f.outside(NOW + 3_600_000);
    f.turn(json!({"act": {"forward": true, "back": "inherit"}}));
    assert_eq!(f.outside(NOW + 3_600_000), before);
    f.w.op(&a, "message.send", &scope, &id, says);
    let seen = messages::list(&f.w.c, &Principal::owner(&b), &ch, &Default::default()).unwrap().unwrap();
    assert_eq!(
        seen["items"][0]["authors"][0]["id"].as_str().or(seen["items"][0]["authors"][0].as_str()),
        Some(&*garden)
    );
}

/// §4.5: that somebody ended and who keeps the chat for them is not said to the other side, by a note or by the chat's
/// member list. What the maintainer then does there is, like in any open chat, each under its own setting.
#[test]
fn a_maintainer_is_invisible_to_the_other_side_until_they_act() {
    // against a chat that closed, and against a chat nobody ended in
    let sage = |f: &mut Fix| {
        let (moss, sage) = (f.moss.clone(), f.sage.clone());
        f.end(&moss, Some(&sage));
    };
    nothing_shows("kept, or open as before", sage, 2, |_| {});
    let mut worlds = [fix(), fix()];
    for (i, f) in worlds.iter_mut().enumerate() {
        let (moss, sage) = (f.moss.clone(), f.sage.clone());
        f.front(&[&sage]);
        f.end(&moss, (i == 0).then_some(&*sage));
    }
    let [kept, closed] = &worlds;
    assert_eq!(kept.outside(NOW + 7_200_000), closed.outside(NOW + 7_200_000));
    let now = NOW + 7_200_000;
    let policy = |f: &Fix| resolver::policy(&f.w.c, &f.a, &f.with_moss, now).unwrap();
    assert_eq!((policy(closed).kept, policy(closed).speakers), (Kept::Closed, Speakers::Closed));
    let Kept::Members(by) = policy(kept).kept else { panic!("kept") };
    assert_eq!(by.as_slice(), std::slice::from_ref(&kept.sage));

    let [mut f, _] = worlds;
    let (a, b, ch, dm, sage, robin) =
        (f.a.clone(), f.b.clone(), f.with_moss.clone(), f.dm.clone(), f.sage.clone(), f.robin.clone());
    let scope = format!("space:{dm}");
    let hers = f.w.say(&b, &dm, &ch, &[&robin], "are you there?");
    let quiet = f.outside(now);
    // typing: only when it is shared
    for (id, account) in [("a1", &a), ("b1", &b)] {
        f.w.c
            .execute(
                "INSERT INTO device (id, account_id, short_id, name, platform, public_key, created_at)
             VALUES (?1, ?2, ?1, 'd', 'web', 'k', 0)",
                [id, account],
            )
            .unwrap();
    }
    let typing = |f: &Fix| {
        let devices = [("a1", &*a), ("b1", &*b)];
        app::typing_relay_frames(&f.w.c, &devices, &scope, "a1", &ch, now)["b1"].len()
    };
    f.w.pref(&a, "share_typing", json!(false));
    assert_eq!(typing(&f), 0);
    f.w.pref(&a, "share_typing", json!(true));
    f.w.pref(&b, "share_typing", json!(true));
    assert_eq!(typing(&f), 1);
    // reading: only when both share it
    let read = |f: &mut Fix| {
        let (at, id) = (f.w.at(), f.w.id());
        let mark = json!({"channel_id": ch, "message_id": hers, "message_at": at, "reader_member_id": ""});
        f.w.op(&a, "read.mark", &scope, &id, mark);
        receipts::reads(&f.w.c, &Principal::owner(&b), &ch).unwrap().unwrap()["reads"].as_array().unwrap().len()
    };
    assert_eq!(read(&mut f), 0);
    assert_eq!(f.outside(now), quiet, "nothing of it is seen while it isn't shared");
    f.w.pref(&a, "share_reads", json!(true));
    f.w.pref(&b, "share_reads", json!(true));
    let hers = f.w.say(&b, &dm, &ch, &[&robin], "hello?");
    let (at, id) = (f.w.at(), f.w.id());
    let mark = json!({"channel_id": ch, "message_id": hers, "message_at": at, "reader_member_id": ""});
    f.w.op(&a, "read.mark", &scope, &id, mark);
    let reads = receipts::reads(&f.w.c, &Principal::owner(&b), &ch).unwrap().unwrap();
    assert_eq!(reads["reads"].as_array().unwrap().len(), 1);
    assert!(!reads.to_string().contains(&*sage), "a receipt is the account's: {reads}");
    // a reaction and a message say who
    let heart = json!({"target_type": "message", "target_id": hers, "emoji": "heart", "member_id": sage});
    f.w.op(&a, "reaction.add", &scope, &hers, heart);
    f.w.say(&a, &dm, &ch, &[&sage], "Sage here");
    let seen = messages::list(&f.w.c, &Principal::owner(&b), &ch, &Default::default()).unwrap().unwrap();
    assert!(seen.to_string().contains("Sage here") && seen.to_string().contains(&*sage), "{seen}");
    // the list the chat was made with is what it was
    let listed: String = f.w.c.query_row("SELECT member_ids FROM channel WHERE id = ?1", [&ch], |r| r.get(0)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&listed).unwrap(), json!([f.moss]));
}

/// §4.4: a message kept to some of us stays with those who were named. The maintainer has the chat, not that.
#[test]
fn a_maintainer_does_not_open_messages_kept_to_the_ended_member() {
    let mut f = fix();
    let (a, dm, ch, moss, sage) = (f.a.clone(), f.dm.clone(), f.with_moss.clone(), f.moss.clone(), f.sage.clone());
    let open = f.w.say(&a, &dm, &ch, &[&moss], "for the chat zqxopen");
    let at = f.w.at();
    let only = json!({"visibility": {"mode": "members", "member_ids": [moss]}});
    let kept = f.w.say_at(&a, &dm, &ch, &[&moss], "for moss alone zqxkept", at, only);
    f.end(&moss, Some(&sage));
    f.front(&[&sage]);
    let (me, now) = (Principal::owner(&a), f.w.at());
    let mut view = CurrentView::new_at(&f.w.c, &me, now).unwrap();
    assert_eq!((view.message(&open).unwrap(), view.message(&kept).unwrap()), (true, false));
    let found = |q: &str| {
        let q = MessageQuery { q: q.into(), ..Default::default() };
        search::messages(&f.w.c, &me, &q).unwrap()["items"].as_array().unwrap().len()
    };
    assert_eq!((found("zqxopen"), found("zqxkept")), (1, 0));
}

/// A members' chat of our own rings for whoever keeps it, under that member's own rule; for nobody when the one who
/// is named is gone, and as before while a listed member is still there.
#[test]
fn a_kept_member_dm_still_notifies() {
    let rings = |f: &mut Fix, ch: &str, home: &str| {
        let (a, garden) = (f.a.clone(), f.garden.clone());
        let before = f.w.queued(&a, "member_dm").len();
        f.w.say(&a, home, ch, &[&garden], "psst");
        f.w.queued(&a, "member_dm").len() - before
    };
    let mut f = fix();
    let (a, moss, sage, garden) = (f.a.clone(), f.moss.clone(), f.sage.clone(), f.garden.clone());
    let home = internal(&mut f.w, &a);
    let ch = f.w.private_channel(&a, &home, "Moss", &[&moss]);
    f.w.pref(&a, &format!("notify_member:{moss}"), json!({"dms": "always"}));
    f.w.pref(&a, &format!("notify_member:{sage}"), json!({"dms": "never"}));
    assert_eq!(rings(&mut f, &ch, &home), 1, "Moss's own rule");
    f.end(&moss, Some(&sage));
    assert_eq!(rings(&mut f, &ch, &home), 0, "Sage wants none, and Moss's rule is not Sage's");
    f.w.pref(&a, &format!("notify_member:{sage}"), json!({"dms": "always"}));
    assert_eq!(rings(&mut f, &ch, &home), 1, "kept by Sage");
    // from the other side too, under the same rule
    let (b, dm, with_moss, robin) = (f.b.clone(), f.dm.clone(), f.with_moss.clone(), f.robin.clone());
    let before = f.w.queued(&a, "member_dm").len();
    f.w.say(&b, &dm, &with_moss, &[&robin], "hello");
    assert_eq!(f.w.queued(&a, "member_dm").len() - before, 1);
    // §4.5: archived is still there, deleted is not
    f.w.archive(&a, &sage);
    assert_eq!(rings(&mut f, &ch, &home), 1);
    f.w.delete(&a, &sage);
    assert_eq!(rings(&mut f, &ch, &home), 0, "nobody is there to keep it");
    let now = f.w.at();
    assert_eq!(resolver::policy(&f.w.c, &a, &ch, now).unwrap().kept, Kept::Closed, "and it is closed alike");
    let _ = garden;
}

/// §4.4, §4.5: activity and access never disagree about whose chat it is, whatever became of the maintainer.
#[test]
fn activity_and_access_name_the_same_stand_ins() {
    type Then = fn(&mut Fix);
    let cases: [(&str, Then); 6] = [
        ("there", |_| {}),
        ("archived", |f| {
            let (a, m) = (f.a.clone(), f.sage.clone());
            f.w.archive(&a, &m);
        }),
        ("deleted", |f| {
            let (a, m) = (f.a.clone(), f.sage.clone());
            f.w.delete(&a, &m);
        }),
        ("ended, with a maintainer of their own", |f| {
            let (m, next) = (f.sage.clone(), f.garden.clone());
            f.end(&m, Some(&next));
        }),
        ("deleted and ended, with one of their own", |f| {
            let (a, m, next) = (f.a.clone(), f.sage.clone(), f.garden.clone());
            f.end(&m, Some(&next));
            f.w.delete(&a, &m);
        }),
        ("ended with nobody", |f| {
            let m = f.sage.clone();
            f.end(&m, None);
        }),
    ];
    for (what, then) in cases {
        let mut f = fix();
        // (so that stage 4 answers the listed member alone, not who is inside them)
        f.turn(json!({"see": {"forward": "inherit", "back": null}, "act": {"forward": "inherit", "back": null}}));
        let (a, moss, sage) = (f.a.clone(), f.moss.clone(), f.sage.clone());
        f.end(&moss, Some(&sage));
        then(&mut f);
        let now = f.w.at();
        let kept = match resolver::policy(&f.w.c, &a, &f.with_moss, now).unwrap().kept {
            Kept::Members(m) => m.as_slice().to_vec(),
            Kept::Closed => Vec::new(),
            Kept::Open => panic!("{what}: open"),
        };
        assert_eq!(resolver::chat_heirs(&f.w.c, &a, std::slice::from_ref(&moss), now).unwrap(), kept, "{what}");
        let gone = ["deleted", "ended with nobody"].contains(&what);
        assert_eq!(kept.is_empty(), gone, "{what}");
    }
}

/// Turning the two capabilities on changes no answer and no need of an account that used neither: subsystems by their
/// pref, a remap with nobody named, held review's defaults.
#[test]
fn activation_changes_no_answer_for_untouched_accounts() {
    let mut f = fix();
    let (sage, a) = (f.sage.clone(), f.a.clone());
    f.end(&sage, None);
    let now = f.w.at() + 1_000;
    let answers = |f: &Fix| {
        let mut out: Vec<String> = f.outside(now).into_iter().map(|(_, text)| text).collect();
        let me = Principal::owner(&a);
        let mut view = CurrentView::new_at(&f.w.c, &me, now).unwrap();
        for ch in [&f.general, &f.with_moss, &f.with_garden] {
            out.push(format!("{:?}", view.channel_visible(ch).unwrap()));
            let p = resolver::policy(&f.w.c, &a, ch, now).unwrap();
            out.push(format!("{:?} {:?}", p.kept, p.speakers));
        }
        for account in [&a, &f.b] {
            out.push(accounts::needs(&f.w.c, account).unwrap().join(" "));
        }
        out
    };
    let release_before = held::release_caps_for_test(&[CAP_SEAL1, CAP_IDENT2, CAP_IDENT3, CAP_IDENT4]);
    assert!(accounts::ensure_release_needs(&f.w.c).unwrap());
    let before = answers(&f);
    assert!(before.contains(&"ident2".to_string()), "{before:?}");
    drop(release_before);
    assert!(accounts::ensure_release_needs(&f.w.c).unwrap(), "it is another release");
    assert_eq!(answers(&f), before);
    assert!(!accounts::ensure_release_needs(&f.w.c).unwrap());
}
