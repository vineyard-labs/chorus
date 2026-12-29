//! I2a2b step 4 (D-548, IDENTITY §10.1 a51 to a53): what a remap's plan lets anybody outside the
//! account learn, and when. Nothing while the remap is held; once it applies, what the same edits made
//! by hand at that moment would have shown, and never a ping.

use chorus_core::identity::{held as core_held, lineage};
use chorus_core::op::Op;
use chorus_core::perms::{PERMISSIONS, SPACE_ONLY};
use chorus_server::access::{self, rights};
use chorus_server::api_data::Principal;
use chorus_server::{
    activity, exports, feeds, follows, handles, held, identity_release, ingest, messages, notifier, oplog, posts,
    profiles, push, remap, space_fronts, spaces, webhooks,
};
use rusqlite::params;
use serde_json::{Value, json};

use crate::identity_held::{make_account, mk_op, push, switch_op, uid};
use crate::identity_held_effects::{T, World, legacy_switch, reverse};
use crate::remap_unpack::{
    HOUR, add_to, archive, derived, group, header, in_group, made, move_handle, remap_id, resolve, set_handles, whole,
};
use crate::remap_unpack_trash::{rows, shared};

fn dora() -> String {
    uid(320)
}

/// A hash for a member's avatar.
fn avatar(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

fn in_space(mut o: Op, w: &World) -> Op {
    o.scope = format!("space:{}", w.space);
    o
}

/// Every device of every account is registered for push: a ping has somewhere to go.
fn register_pushes(w: &World) {
    use p256::elliptic_curve::sec1::ToSec1Point;
    let key = p256::SecretKey::from_slice(&[5; 32]).unwrap();
    for (n, id) in rows(&w.conn, "SELECT id FROM device ORDER BY id").iter().enumerate() {
        let to = push::Registration {
            endpoint: format!("https://push.example/{n}"),
            p256dh: push::b64url(key.public_key().to_sec1_point(false).as_bytes()),
            auth: push::b64url(&[8; 16]),
        };
        push::register(&w.conn, id, &to).unwrap();
    }
}

/// [`shared`], where Kc is private (nobody outside may learn of them), both Kit and Kc have an
/// avatar and have written a post, and Kit has spoken in the space bob is in. Dora knows nobody. All three accounts have a
/// webhook for everything, and devices that get pushes; Alice asks to hear of her own switches.
fn audience(tag: &str) -> World {
    let w = shared(tag, 0);
    let c = &w.conn;
    make_account(c, &dora(), "dora");
    register_pushes(&w);
    let everything: Vec<String> = webhooks::EVENTS.iter().map(|e| e.to_string()).collect();
    for (who, name) in [(&w.acct, "alice"), (&w.bob, "bob"), (&dora(), "dora")] {
        let url = format!("https://{name}.example/hook");
        webhooks::create(c, &Principal::owner(who), &url, &everything, T).unwrap();
    }
    for who in [&w.acct, &w.bob] {
        access::scope::grant(c, who, &format!("space:{}", w.space)).unwrap();
    }
    let own = json!({"device": "", "key": "notify_chat", "value": {"own_switch": true}});
    push(c, &w.s1, mk_op(&w.s1, 700, "pref.set", 1, None, 0, own), T, false);
    for (n, m, hash) in [(701, &w.kit, avatar(0xaa)), (702, &w.kc, avatar(0xbb))] {
        c.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete) VALUES (?1,16,'image/png',1000,?2,16,1)",
            params![hash, w.acct],
        )
        .unwrap();
        push(c, &w.s1, mk_op(&w.s1, n, "member.set", 1, Some(m), 0, json!({"avatar_blob": hash})), T, false);
    }
    let hidden = json!({"visibility": {"mode": "private"}, "notify_policy": {"announce": "nobody"}});
    push(c, &w.s1, mk_op(&w.s1, 703, "member.set", 1, Some(&w.kc), 0, hidden), T, false);
    let channel = uid(710);
    let made = json!({"space_id": w.space, "kind": "text", "name": "general"});
    push(c, &w.s1, in_space(mk_op(&w.s1, 710, "channel.create", 1, Some(&channel), 0, made), &w), T, false);
    let deny = json!({"target_type": "account", "target_id": w.bob, "allow": [], "deny": ["pin"]});
    push(c, &w.s1, in_space(mk_op(&w.s1, 711, "channel.set_permission", 1, Some(&channel), 0, deny), &w), T, false);
    let said = json!({"channel_id": channel, "authors": [w.kit], "text": "said", "entities": []});
    push(c, &w.s1, in_space(mk_op(&w.s1, 712, "message.send", 1, Some(&uid(712)), 0, said), &w), T, false);
    for (n, m, to) in [(730, &w.kit, "followers"), (731, &w.kc, "private")] {
        let post = json!({"text": format!("wrote {n}"), "authors": [m], "visibility": {"mode": to}});
        push(c, &w.s1, mk_op(&w.s1, n, "post.create", 1, Some(&uid(n)), 0, post), T, false);
    }
    for (n, who) in [(740, w.bob.clone()), (741, dora())] {
        let ast = serde_json::to_string(&chorus_core::feed::parse("fronting:yes").unwrap()).unwrap();
        let feed = "INSERT INTO feed(id,account_id,name,query,query_ast) VALUES (?1,?2,'F','fronting:yes',?3)";
        c.execute(feed, params![uid(n), who, ast]).unwrap();
    }
    w
}

/// Everything there is for one other account to read about Alice and her members, by surface.
fn surfaces(w: &World, viewer: &str, at: i64) -> Vec<(String, String)> {
    let c = &w.conn;
    let p = Principal::owner(viewer);
    let mut out: Vec<(String, String)> = Vec::new();
    let mut add = |what: &str, seen: String| out.push((what.to_string(), seen));
    add("members", profiles::members(c, viewer, &w.acct).unwrap().to_string());
    add("targets", profiles::targets(c, viewer).unwrap().to_string());
    let mut book = handles::Book::default();
    for m in [&w.kit, &w.kb, &w.kc, &w.rin] {
        add("profile", format!("{:?}", profiles::profile(c, viewer, &w.acct, m).unwrap()));
        add("name", format!("{:?}", profiles::names_for(c, viewer, m).unwrap()));
        add("card", format!("{:?}", profiles::visible_card(c, viewer, m).unwrap()));
        add("relations", profiles::relationships(c, viewer, &w.acct, m).unwrap().to_string());
        // the handles are asked for a member the viewer may see
        if profiles::visible_card(c, viewer, m).unwrap().is_some() {
            add("handles", book.card_fields(c, viewer, &w.acct, m).unwrap().to_string());
        }
    }
    for h in ["wren", "robin"] {
        add("taken", handles::taken(c, h, viewer, None).unwrap().to_string());
    }
    add("account", format!("{:?}", follows::find_account(c, "alice").is_ok()));
    add("follows", follows::list(c, viewer).unwrap().to_string());
    add("spaces", spaces::list(c, viewer).unwrap().to_string());
    add("space fronts", space_fronts::list(c, viewer, &w.space).map(|v| v.to_string()).unwrap_or_default());
    let page = messages::Page::default();
    add("messages", format!("{:?}", messages::list(c, &p, &uid(710), &page).unwrap()));
    let of_alice = posts::PostQuery { account: Some(w.acct.clone()), ..Default::default() };
    add("posts", posts::list(c, viewer, &of_alice).unwrap().to_string());
    for n in [730, 731] {
        add("post", format!("{:?}", posts::one(c, viewer, &uid(n)).unwrap()));
    }
    add("activity", posts::activity(c, viewer, None, 100).unwrap().to_string());
    let q = posts::PostSearch { q: "wrote".into(), ..Default::default() };
    add("search", posts::search(c, &p, &q).unwrap().to_string());
    for n in [740, 741] {
        let items = feeds::items(c, &p, &uid(n), &feeds::ItemsQuery::default()).unwrap();
        add("feed", format!("{items:?}"));
    }
    for hash in [avatar(0xaa), avatar(0xbb)] {
        add("blob", access::blob::can_read(c, viewer, &hash, &w.acct).unwrap().to_string());
    }
    let mut told = notifier::list(c, viewer, 100).unwrap();
    told["items"].as_array_mut().unwrap().iter_mut().for_each(|i| drop(i.as_object_mut().unwrap().remove("id")));
    add("notifications", told.to_string());
    add("front", format!("{:?}", notifier::follower_view_at(c, viewer, &w.acct, at).unwrap()));
    let revealed: Vec<_> =
        notifier::revealed_fronts(c, viewer, &w.acct).unwrap().into_iter().map(|(_, who)| who).collect();
    add("revealed", format!("{revealed:?}"));
    add("export", String::from_utf8(exports::ops_jsonl(c, viewer).unwrap()).unwrap());
    // what syncs to a device of theirs
    for scope in chorus_server::access::scope::scopes_of(c, viewer).unwrap() {
        add("scope", scope.clone());
        let ops = oplog::scope_after(c, &scope, 0, 10_000).unwrap();
        let reader = access::read::Reader::capable(viewer);
        let seen: Vec<&str> =
            ops.iter().filter(|o| access::read::receives(c, reader, o).unwrap()).map(|o| o.id.as_str()).collect();
        add("sync", seen.join(" "));
        add("digest", format!("{:?}", access::read::visible_digest(c, viewer, &scope).unwrap()));
    }
    out
}

/// Who may do what, for every account: the rows and the answers.
fn permissions(w: &World) -> Vec<String> {
    let c = &w.conn;
    let mut out = Vec::new();
    for table in ["scope_access", "space_member", "space_sharing", "follow", "channel_permission", "space_permission"] {
        out.extend(rows(c, &format!("SELECT '{table}', * FROM {table} ORDER BY 2, 3")));
    }
    for who in [&w.acct, &w.bob, &dora()] {
        for perm in PERMISSIONS {
            let may = if SPACE_ONLY.contains(perm) {
                rights::can_space(c, who, &w.space, perm).unwrap()
            } else {
                rights::can(c, who, &uid(710), perm).unwrap()
            };
            out.push(format!("{who} {perm} {may}"));
        }
        out.push(format!("{who} member {}", rights::is_member(c, who, &w.space).unwrap()));
    }
    out
}

/// Everything the server keeps for others about Alice's front and relations, waiting or shown.
fn kept_for_others(w: &World) -> Vec<String> {
    let mut out = Vec::new();
    for sql in [
        "SELECT * FROM notification ORDER BY id",
        "SELECT * FROM follower_front_view ORDER BY front_id",
        "SELECT * FROM follower_front_log ORDER BY rowid",
        "SELECT * FROM space_front_view ORDER BY space_id, account_id",
        "SELECT * FROM identity_release_viewer ORDER BY audience_id",
    ] {
        out.extend(rows(&w.conn, sql));
    }
    out
}

#[derive(PartialEq)]
struct Outside {
    bob: Vec<(String, String)>,
    dora: Vec<(String, String)>,
    kept: Vec<String>,
    permissions: Vec<String>,
}

fn outside(w: &World, at: i64) -> Outside {
    Outside {
        bob: surfaces(w, &w.bob, at),
        dora: surfaces(w, &dora(), at),
        kept: kept_for_others(w),
        permissions: permissions(w),
    }
}

fn differences(a: &[(String, String)], b: &[(String, String)]) -> Vec<String> {
    assert_eq!(a.iter().map(|x| &x.0).collect::<Vec<_>>(), b.iter().map(|x| &x.0).collect::<Vec<_>>());
    a.iter().zip(b).filter(|(x, y)| x != y).map(|(x, y)| format!("{}: {}\n   now {}", x.0, x.1, y.1)).collect()
}

/// Without the place of an op in the server's log, which counts everybody's ops.
fn without_seq(seen: &[(String, String)]) -> Vec<(String, String)> {
    let bare = |text: &String| {
        let mut parts = text.split("\"seq\":");
        let first = parts.next().unwrap_or_default().to_string();
        parts.fold(first, |out, rest| out + rest.trim_start_matches(|c: char| c.is_ascii_digit()))
    };
    seen.iter().map(|(what, text)| (what.clone(), bare(text))).collect()
}

fn assert_same(before: &Outside, now: &Outside, what: &str) {
    for (who, a, b) in [("bob", &before.bob, &now.bob), ("dora", &before.dora, &now.dora)] {
        assert_eq!(differences(a, b), Vec::<String>::new(), "{what}: {who} sees something else");
    }
    let gone = |a: &[String], b: &[String]| a.iter().filter(|r| !b.contains(r)).cloned().collect::<Vec<_>>().join("\n");
    let (was, is) = (gone(&before.kept, &now.kept), gone(&now.kept, &before.kept));
    assert!(before.kept == now.kept, "{what}: something else is kept for others:\n{was}\nnow\n{is}");
    assert_eq!(before.permissions, now.permissions, "{what}: permissions");
}

/// Every queue that ends in a push, emptied: how many went out, and to whose devices.
fn pushes(w: &World, at: i64) -> Vec<String> {
    let mut out = notifier::process_due(&w.conn, at).unwrap().pushes;
    out.extend(activity::process_due(&w.conn, at).unwrap());
    space_fronts::process_due(&w.conn, at).unwrap();
    identity_release::tick(&w.conn, at).unwrap();
    out.into_iter().map(|o| o.device_id).collect()
}

/// Whose webhooks are called for what one push stored.
fn hooks(w: &World, fresh: &[Op]) -> Vec<String> {
    webhooks::deliveries_for(&w.conn, fresh, T).unwrap().into_iter().map(|d| format!("{} {}", d.url, d.event)).collect()
}

/// Push as `ingest` returns it: the op and what was derived from it.
fn accept(w: &World, s: &ingest::Session, op: Op, now: i64) -> Vec<Op> {
    let (ack, accepted) = ingest::accept(&w.conn, s, op, now, false).unwrap();
    assert!(ack.error.is_none(), "{:?}", ack.error);
    let accepted = accepted.unwrap();
    std::iter::once(accepted.op).chain(accepted.derived).collect()
}

/// The plan of the audit: Kit archived, @wren and a place in the group to Kc, who is private.
fn to_the_private_heir(w: &World) -> Vec<Value> {
    vec![archive(&w.kit), move_handle("wren", &w.kit, &w.kc), add_to(&group(), &w.kc)]
}

/// Rin in front and shown, then Kit, on one device.
fn rin_then_kit(w: &World) -> Op {
    push(&w.conn, &w.s1, switch_op(&w.s1, 40, &w.rin, T), T, false);
    pushes(w, T + HOUR);
    let sw = push(&w.conn, &w.s1, switch_op(&w.s1, 41, &w.kit, T + 2 * HOUR), T + 2 * HOUR, false);
    pushes(w, T + 27 * HOUR);
    // written while bob was shown Kit: his feed of whoever is fronting has it
    let post = json!({"text": "wrote in front", "authors": [w.kit], "visibility": {"mode": "followers"}});
    let mut post = mk_op(&w.s1, 750, "post.create", 1, Some(&uid(750)), 0, post);
    post.device_at = T + 27 * HOUR;
    push(&w.conn, &w.s1, post, T + 27 * HOUR, false);
    pushes(w, T + 28 * HOUR);
    sw
}

const LATER: i64 = T + 29 * HOUR;

/// The audit rows a51 to a53 (IDENTITY §10.1) for a remap with a plan. While it is held, whatever is
/// decided about it but Apply, nothing about it reaches a profile, a handle, a space, a post, a blob, a
/// notification, a feed, a webhook or a device of another account, nothing is pushed at its real time,
/// and nobody's permissions change. Applied, others see what they would had the person made the same
/// edits by hand at that moment: the private heir stays unknown, and permissions are as they were.
#[test]
fn privacy_audit_a51_a52_a53() {
    let _g = held::enable_ident3_for_test();
    let w = audience("pa-plan");
    let sw = rin_then_kit(&w);
    let at = T + 200 * HOUR;
    let before = outside(&w, at);
    // the audit looks at surfaces that do show what the plan changes
    let bob = |o: &Outside, what: &str| -> String {
        o.bob.iter().filter(|(k, _)| k == what).map(|(_, v)| v.as_str()).collect::<Vec<_>>().join("\n")
    };
    for what in [
        "members",
        "profile",
        "card",
        "handles",
        "messages",
        "posts",
        "post",
        "search",
        "feed",
        "space fronts",
        "front",
    ] {
        assert!(
            bob(&before, what).contains(&w.kit) || bob(&before, what).contains("wren"),
            "{what} shows Kit: {}",
            bob(&before, what)
        );
    }
    assert_eq!(bob(&before, "blob"), "true\nfalse");
    assert!(bob(&before, "relations").contains(&uid(61)), "{}", bob(&before, "relations"));

    // the header arrives from a device that had not seen the switches: held
    let h = header(&w.s2, 50, &w.kit, &[&w.kc], to_the_private_heir(&w), &[&sw.id]);
    let fresh = accept(&w, &w.s2, h, LATER);
    let h = fresh[0].clone();
    assert_eq!((fresh.len(), made(&w.conn)), (1, vec![]), "precondition: held");
    assert_eq!(hooks(&w, &fresh), Vec::<String>::new());
    assert_same(&before, &outside(&w, at), "held");
    let mut w = w;
    for (n, decision) in [(800, "hold"), (801, "discard"), (802, "hold")] {
        resolve(&w, n, &h, decision);
        assert_same(&before, &outside(&w, at), decision);
        for later in [1, 2, 24, 72] {
            assert_eq!(pushes(&w, LATER + later * HOUR), Vec::<String>::new(), "{decision}, {later} h later");
        }
        assert_same(&before, &outside(&w, at), &format!("{decision}, days later"));
        w = w.restarted();
        assert_same(&before, &outside(&w, at), &format!("{decision}, after a restart"));
    }

    // Apply, against the same edits made by hand in a second world
    let applied_at = LATER + 73 * HOUR;
    let decide = crate::identity_held::resolve_op(&w.s1, 803, &whole(&h), "apply");
    let fresh = accept(&w, &w.s1, decide, applied_at);
    assert_eq!(fresh.len(), 1 + 7, "precondition: applied, and unpacked whole");
    assert!(in_group(&w.conn, &w.kc));
    let called = hooks(&w, &fresh);
    assert!(!called.is_empty() && called.iter().all(|c| c.starts_with("https://alice.")), "{called:?}");

    let by_hand = audience("pa-hand");
    let same = rin_then_kit(&by_hand);
    let retract = json!({"action": "retract", "target_op_id": same.id});
    let remap = held_without_a_plan(&by_hand);
    let resolution = crate::identity_held::resolve_op(&by_hand.s1, 803, &whole(&remap), "apply");
    for o in [
        resolution,
        mk_op(&by_hand.s1, 804, "member.archive", 1, Some(&by_hand.kit), 0, json!({})),
        set_handles(&by_hand.s1, 805, &by_hand.kit, &[]),
        set_handles(&by_hand.s1, 806, &by_hand.kc, &["wren"]),
        mk_op(&by_hand.s1, 807, "group.add_member", 1, Some(&group()), 0, json!({"member_id": by_hand.kc})),
        mk_op(&by_hand.s1, 808, "front.change", 1, Some(&by_hand.acct), 0, retract),
    ] {
        push(&by_hand.conn, &by_hand.s1, o, applied_at, false);
    }
    for later in [0, 1, 2, 24, 72] {
        let when = applied_at + later * HOUR;
        assert_eq!(pushes(&w, when), Vec::<String>::new(), "applied, {later} h later");
        pushes(&by_hand, when);
        let (now, hand) = (outside(&w, at), outside(&by_hand, at));
        for (who, a, b) in [("bob", &hand.bob, &now.bob), ("dora", &hand.dora, &now.dora)] {
            assert_eq!(differences(a, b), Vec::<String>::new(), "{who}: by hand, and by the plan, {later} h later");
        }
        assert_eq!(before.permissions, now.permissions, "applied: permissions");
        assert_eq!(differences(&before.dora, &now.dora), Vec::<String>::new(), "a stranger sees no difference");
        let ids = made(&w.conn).into_iter().map(|o| o.id).chain([h.id.clone(), remap_id(), w.kc.clone()]);
        let secrets: Vec<String> = ids.chain(["@wren".into(), "remap".into()]).collect();
        for (what, seen) in now.bob.iter().chain(&now.dora).filter(|(k, _)| k != "messages") {
            let found: Vec<_> = secrets.iter().filter(|s| seen.contains(s.as_str())).collect();
            assert!(found.is_empty(), "{what} names {found:?}: {seen}");
        }
    }
    let now = outside(&w, at);
    assert!(!bob(&now, "members").contains(&w.kit), "bob no longer sees Kit, who is archived");
    assert!(bob(&now, "space fronts").contains(&w.rin), "and Rin is in front again");

    // bob writes to @wren, whom his app still knows as Kit, and to whoever is in front, now the private heir:
    // Alice hears of it, and he learns nothing of who that is
    for (n, target) in [(820, json!(["member", w.kit])), (822, json!(["front", w.acct]))] {
        let when = applied_at + (80 + n as i64) * HOUR;
        for w in [&w, &by_hand] {
            push(&w.conn, &w.s1, switch_op(&w.s1, n, &w.kc, when), when, false);
            pushes(w, when + 30 * HOUR);
            let from_bob = ingest::Session { account_id: w.bob.clone(), device_id: "dev1-bob".into(), ..w.s1.clone() };
            let entity = json!({"type": "mention", "target_type": target[0], "target_id": target[1],
                                "offset": 0, "length": 5});
            let text = json!({"channel_id": uid(710), "authors": [], "text": "@wren hello", "entities": [entity]});
            let mut said = in_space(mk_op(&from_bob, n + 1, "message.send", 1, Some(&uid(n + 1)), 0, text), w);
            said.device_at = when + 30 * HOUR;
            push(&w.conn, &from_bob, said, when + 30 * HOUR, false);
            assert_eq!(pushes(w, when + 31 * HOUR), ["dev1-alice", "dev2-alice"], "{target}: she is told, he is not");
            let kinds = rows(&w.conn, "SELECT kind FROM notification ORDER BY created_at DESC, rowid DESC LIMIT 1");
            assert_eq!(kinds, ["mention"], "{target}");
        }
        let at = when + 40 * HOUR;
        let (now, hand) = (outside(&w, at), outside(&by_hand, at));
        for (who, a, b) in [("bob", &hand.bob, &now.bob), ("dora", &hand.dora, &now.dora)] {
            let (a, b) = (without_seq(a), without_seq(b));
            assert_eq!(differences(&a, &b), Vec::<String>::new(), "{who}: by hand, and by the plan, {target}");
        }
        assert!(bob(&now, "messages").contains("@wren hello"), "precondition: bob reads what he wrote");
        // ("name" asks with the id in hand, which is what may not reach him)
        for (what, seen) in now.bob.iter().chain(&now.dora).filter(|(what, _)| what != "name") {
            assert!(!seen.contains(&w.kc) && !seen.contains("\"Kc\""), "{target}: {what} names the heir: {seen}");
        }
    }
}

/// The remap of the audit without its plan, held as well.
fn held_without_a_plan(w: &World) -> Op {
    let mut o = header(&w.s2, 50, &w.kit, &[&w.kc], vec![], &[]);
    o.v = 1;
    o.payload.as_object_mut().unwrap().remove("plan");
    let h = push(&w.conn, &w.s2, o, LATER, false);
    let ledger = held::load_ledger(&w.conn, &w.acct).unwrap().unwrap();
    assert_eq!(ledger.outcomes.get(&h.id), Some(&core_held::Outcome::Waiting), "precondition: held");
    h
}

/// a52 alone: a remap by itself, applied, changes nothing for anybody else, then or later. (It has been seen
/// to fail when the Apply makes a follower's row anew, and when a remap archives whom it replaces.)
#[test]
fn a_remap_without_a_plan_changes_nothing_for_others() {
    let _g = held::enable_ident3_for_test();
    let w = audience("pa-bare");
    rin_then_kit(&w);
    let at = T + 200 * HOUR;
    let before = outside(&w, at);
    let h = held_without_a_plan(&w);
    let decide = crate::identity_held::resolve_op(&w.s1, 803, &whole(&h), "apply");
    let fresh = accept(&w, &w.s1, decide, LATER + HOUR);
    assert_eq!(hooks(&w, &fresh), ["https://alice.example/hook front.switch"], "her own; nobody else's");
    for later in [0, 1, 24, 72] {
        assert_eq!(pushes(&w, LATER + (1 + later) * HOUR), Vec::<String>::new());
        assert_same(&before, &outside(&w, at), &format!("applied, {later} h later"));
    }
}

/// What the server makes from a plan pings nobody, at once or later: not the account's own devices,
/// not a follower, not a space; whatever the plan does, and whether the switch it takes back was shown,
/// had someone before it, or still waited to be shown. Only a reveal that such a switch had replaced
/// comes back as it was (NOTIFICATIONS §3): it is the older switch's ping, at the time that one had.
#[test]
fn unpacked_ops_ping_nobody() {
    let _g = held::enable_ident3_for_test();
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Trash {
        No,
        Shown,
        ShownAfterRin,
        Pending,
        PendingAfterRin,
        PendingAfterPendingRin,
    }
    use Trash::*;
    for legacy in [false, true] {
        for trash in [No, Shown, ShownAfterRin, Pending, PendingAfterRin, PendingAfterPendingRin] {
            for edits in ["none", "archive", "handle", "group", "all"] {
                let at = format!("legacy={legacy} {trash:?} {edits}");
                let w = shared(&format!("pn-{legacy}-{trash:?}-{edits}"), 7200);
                register_pushes(&w);
                let own = json!({"device": "", "key": "notify_chat", "value": {"own_switch": true}});
                push(&w.conn, &w.s1, mk_op(&w.s1, 700, "pref.set", 1, None, 0, own), T, false);
                let switch = |n: u64, m: &str, at: i64| {
                    let o = if legacy { legacy_switch(&w.s1, n, m, at) } else { switch_op(&w.s1, n, m, at) };
                    push(&w.conn, &w.s1, o, at, false)
                };
                let mut now = T;
                if matches!(trash, ShownAfterRin | PendingAfterRin | PendingAfterPendingRin) {
                    switch(40, &w.rin, now);
                    now += if trash == PendingAfterPendingRin { HOUR / 2 } else { 4 * HOUR };
                    pushes(&w, now);
                }
                let sw = switch(41, &w.kit, now);
                now += if matches!(trash, No | Shown | ShownAfterRin) { 4 * HOUR } else { HOUR / 2 };
                pushes(&w, now);
                let shown = w.shown("").contains(&w.kit);
                assert_eq!(shown, matches!(trash, No | Shown | ShownAfterRin), "{at}: precondition");

                let all = [archive(&w.kit), move_handle("wren", &w.kit, &w.kb), add_to(&group(), &w.kb)];
                let plan = match edits {
                    "none" => vec![],
                    "archive" => vec![all[0].clone()],
                    "handle" => vec![all[1].clone()],
                    "group" => vec![all[2].clone()],
                    _ => all.to_vec(),
                };
                let targets: &[&str] = if trash == No { &[] } else { &[&sw.id] };
                let h = push(&w.conn, &w.s2, header(&w.s2, 50, &w.kit, &[&w.kb], plan, targets), now, false);
                assert_eq!(made(&w.conn), vec![], "{at}: precondition: held");
                let delivered =
                    || rows(&w.conn, "SELECT id FROM notification WHERE delivered_at IS NOT NULL ORDER BY id");
                let told = delivered();
                let apply = crate::identity_held::resolve_op(&w.s1, 60, &whole(&h), "apply");
                push(&w.conn, &w.s1, apply, now, false);
                assert!(oplog::by_id(&w.conn, &derived(&h, "trash:marker")).unwrap().is_some(), "{at}: unpacked");
                let mut sent = Vec::new();
                for step in 0..60 {
                    sent.extend(pushes(&w, now + step * HOUR / 2));
                }
                if trash == PendingAfterPendingRin {
                    assert_eq!(sent, ["dev1-bob", "dev2-bob"], "{at}: Rin's switch, told once");
                    let texts = notifier::list(&w.conn, &w.bob, 100).unwrap();
                    assert_eq!(texts["items"].as_array().unwrap().len(), 1, "{at}: {texts}");
                    assert_eq!(texts["items"][0]["text"], "Rin is fronting", "{at}");
                    // two hours and the settle after the switch, not after the Apply
                    let due = rows(
                        &w.conn,
                        "SELECT due_at FROM notification WHERE kind = 'switch' AND delivered_at IS NOT NULL",
                    );
                    assert_eq!(due, [(T + 2 * HOUR + chorus_core::notify::DEFAULT_SETTLE_MS).to_string()], "{at}");
                } else {
                    assert_eq!((sent, delivered()), (vec![], told), "{at}");
                }
                // the queues do ping, for a switch the person makes
                let later = now + 40 * HOUR;
                switch(90, &w.kc, later);
                let own = pushes(&w, later + HOUR / 2);
                assert_eq!(own, ["dev2-alice"], "{at}: her other device hears of it");
                assert_eq!(pushes(&w, later + 4 * HOUR), ["dev1-bob", "dev2-bob"], "{at}: and bob, after the delay");
            }
        }
    }
}

/// D-551 (d): undone before its first sync, a remap is not sent, only its reversal; an earlier connection may have
/// carried the remap all the same, and then the server takes it after the reversal, held or not. It never applies:
/// no edits, no move to Trash, nobody is shown or told anything, and nothing is held for it, then or later, also
/// with a restart between any two of these.
#[test]
fn a_remap_after_its_own_reversal_changes_nothing() {
    let _g = held::enable_ident3_for_test();
    for (is_held, restarts) in [(false, false), (false, true), (true, false), (true, true)] {
        let what = format!("held={is_held} restarts={restarts}");
        let mut w = audience(&format!("pa-reversal-first-{is_held}-{restarts}"));
        let again = |w: World| if restarts { w.restarted() } else { w };
        let sw = rin_then_kit(&w);
        let at = T + 200 * HOUR;
        let before = outside(&w, at);
        let own = |w: &World| {
            let mine = "SELECT id, archived_at, handles FROM member UNION ALL SELECT group_id, member_id, '' FROM
                         group_membership UNION ALL SELECT id, start_switch_id, subject_id FROM front_interval ORDER BY 1, 2";
            (rows(&w.conn, mine), crate::identity_held::own_body_ids(&w.conn, &w.acct))
        };
        let had = own(&w);
        let check = |w: &World, step: &str| {
            assert_eq!(made(&w.conn), vec![], "{what}: {step}");
            assert_same(&before, &outside(w, at), &format!("{what}: {step}"));
            assert_eq!(own(w), had, "{what}: {step}");
            let load = remap::load(&w.conn, &w.acct).unwrap();
            let kit = lineage::resolve_current(&load, std::slice::from_ref(&w.kit), at);
            assert_eq!(kit, std::slice::from_ref(&w.kit), "{what}: {step}");
        };

        let back = accept(&w, &w.s1, reverse(&w.s1, 52, &remap_id(), true), LATER);
        assert_eq!((back.len(), hooks(&w, &back)), (1, vec![]), "{what}");
        check(&w, "the reversal alone");
        w = again(w);
        check(&w, "the reversal alone, later");

        let s = if is_held { &w.s2 } else { &w.s1 };
        let h = accept(&w, s, header(s, 50, &w.kit, &[&w.kc], to_the_private_heir(&w), &[&sw.id]), LATER);
        assert_eq!((h.len(), hooks(&w, &h)), (1, vec![]), "{what}: only the header itself is stored");
        let ledger = held::load_ledger(&w.conn, &w.acct).unwrap().unwrap();
        let waits = ledger.outcomes.get(&h[0].id) == Some(&core_held::Outcome::Waiting);
        assert_eq!(waits, is_held, "{what}: precondition");
        check(&w, "the remap");
        w = again(w);
        check(&w, "the remap, later");
        if is_held {
            resolve(&w, 760, &h[0], "apply");
            check(&w, "the person says apply");
        }
        for later in [1, 24, 72] {
            assert_eq!(pushes(&w, LATER + later * HOUR), Vec::<String>::new(), "{what}");
        }
        // Kit goes on as before: a later switch to them is an ordinary one
        push(&w.conn, &w.s2, switch_op(&w.s2, 761, &w.kit, LATER + 73 * HOUR), LATER + 73 * HOUR, false);
        let ledger = held::load_ledger(&w.conn, &w.acct).unwrap().unwrap();
        assert!(ledger.outcomes.get(&uid(761)).is_none_or(|o| *o == core_held::Outcome::Applied), "{what}");
        assert_eq!(made(&w.conn), vec![], "{what}");
        crate::remap_unpack::devices_agree(&w);
    }
}
