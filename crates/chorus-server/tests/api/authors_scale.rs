//! D9: the author-card queries must return exactly the rows the pre-rewrite query returned, in its
//! order, for every viewer — and one message's card must cost that message, not the history.
//!
//! `spaces::authors_reference` is the old SQL, untouched; `spaces::authors` (a space) and
//! `spaces::message_author_cards` (one message, what the message card asks) are the rewrites.
//! `access::read::CurrentView::card_reference` is the old card assembly (whole space, then filtered).
//! Every world below goes through the real ingest path.

use crate::common;

use std::time::Instant;

use chorus_server::access::read::CurrentView;
use chorus_server::api_data::Principal;
use chorus_server::spaces;
use common::Rng;
use common::identity::{World, dm};
use serde_json::{Value, json};

const NOW: i64 = 1_790_000_000_000;

/// Accounts `lanterns` (system, members Kai/June/Ash/Seg), `robin` (person, member Rob) and `wren`
/// (person, member Wren), a follower `fenn` and a stranger `sol`, with the tricky ingredients of an
/// author card: two spaces, a guest account, a kept private chat, a deleted and a restored message,
/// a message whose authors come from segments, a private channel and an archived member.
#[allow(dead_code)]
struct Scene {
    w: World,
    a: String,
    b: String,
    z: String,
    fenn: String,
    sol: String,
    kai: String,
    june: String,
    ash: String,
    seg: String,
    rob: String,
    wr: String,
    s1: String,
    s2: String,
    g1: String,
    g2: String,
    pc: String,
    dm: String,
    msgs: Vec<String>,
}

fn scene() -> Scene {
    let mut w = World::new();
    let a = w.account("system", "lanterns");
    let b = w.account("person", "robin");
    let z = w.account("person", "wren");
    let fenn = w.account("person", "fenn");
    let sol = w.account("person", "sol");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let ash = w.member(&a, "Ash");
    let seg = w.member(&a, "Seg");
    let rob = w.member(&b, "Rob");
    let wr = w.member(&z, "Wren");
    w.follow(&fenn, &a);

    let s1 = w.space(&a, "shared", "Garden");
    w.join(&a, &s1, &b);
    w.join(&a, &s1, &z);
    let g1 = w.channel(&a, &s1, "text", "general", json!({}));
    let g2 = w.channel(&a, &s1, "text", "side", json!({}));
    let pc = w.private_channel(&a, &s1, "Kept", &[&june]);
    let mut msgs = Vec::new();
    msgs.push(w.say(&a, &s1, &g1, &[&kai], "hello"));
    let at = w.at();
    msgs.push(w.say_at(
        &a,
        &s1,
        &g1,
        &[&june],
        "seg text",
        at,
        json!({"segments": [{"offset": 0, "length": 3, "authors": [&seg]}]}),
    ));
    // deleted then restored
    let restored = w.say(&a, &s1, &g2, &[&ash], "deleted then restored");
    let scope = format!("space:{s1}");
    w.op(&a, "message.delete", &scope, &restored, json!({"message_id": restored}));
    w.op(&a, "message.restore", &scope, &restored, json!({"message_id": restored}));
    msgs.push(restored);
    // deleted and left deleted
    let gone = w.say(&a, &s1, &g2, &[&june], "gone");
    w.op(&a, "message.delete", &scope, &gone, json!({"message_id": gone}));
    msgs.push(gone);
    msgs.push(w.say(&b, &s1, &g1, &[&rob], "from robin"));
    msgs.push(w.say(&z, &s1, &g1, &[&wr], "from wren"));
    msgs.push(w.say(&a, &s1, &pc, &[&june], "kept"));
    // a second space, owned by robin
    let s2 = w.space(&b, "shared", "Workshop");
    w.join(&b, &s2, &a);
    let g3 = w.channel(&b, &s2, "text", "bench", json!({}));
    msgs.push(w.say(&b, &s2, &g3, &[&rob], "bench"));
    msgs.push(w.say(&a, &s2, &g3, &[&kai], "here too"));
    // an archived member still has rows (and keeps any card it had)
    w.archive(&a, &ash);
    // a member that is deleted outright: its messages stay, its card must not
    let gone = w.member(&a, "Gone");
    msgs.push(w.say(&a, &s1, &g2, &[&gone], "by a member deleted later"));
    w.delete(&a, &gone);
    // a guest: an account in no space, allowed to view one channel of s1
    let guest_channel = w.channel(&a, &s1, "text", "partner", json!({}));
    w.op(
        &a,
        "channel.set_permission",
        &scope,
        &guest_channel,
        json!({"target_type": "account", "target_id": z, "allow": ["view"], "deny": []}),
    );
    msgs.push(w.say(&a, &s1, &guest_channel, &[&kai], "for the guest"));
    // a permission change and a join after the messages exist
    w.op(
        &a,
        "channel.set_permission",
        &scope,
        &guest_channel,
        json!({"target_type": "account", "target_id": z, "allow": [], "deny": ["view"]}),
    );
    w.join(&a, &s1, &fenn);
    msgs.push(w.say(&a, &s1, &g1, &[&june], "after fenn joined"));
    // threads under a public and under a private parent
    let public_parent = msgs[0].clone();
    let private_parent = msgs[6].clone();
    let public_thread = w.channel(&a, &s1, "thread", "public thread", json!({"parent_message_id": public_parent}));
    msgs.push(w.say(&a, &s1, &public_thread, &[&kai], "in the public thread"));
    let private_thread = w.channel(&a, &s1, "thread", "private thread", json!({"parent_message_id": private_parent}));
    msgs.push(w.say(&a, &s1, &private_thread, &[&june], "in the private thread"));
    // a forward, and a DM space with a kept private chat
    let at = w.at();
    let forwarded = w.id();
    w.op(
        &a,
        "message.forward",
        &scope,
        &forwarded,
        json!({
            "channel_id": g1, "authors": [&june], "text": "forwarded",
            "entities": [], "forward_of_id": msgs[0],
            "forward_snapshot": [{"message_id": msgs[0], "authors": [&kai], "text": "hello", "entities": [], "occurred_at": at}]
        }),
    );
    msgs.push(forwarded);
    let (dm_space, dm_channel) = dm(&mut w, &a, &b);
    let dm_kept = w.private_channel(&a, &dm_space, "Kept", &[&rob]);
    msgs.push(w.say(&a, &dm_space, &dm_channel, &[&kai], "dm hello"));
    msgs.push(w.say(&b, &dm_space, &dm_kept, &[&rob], "dm kept"));
    Scene { w, a, b, z, fenn, sol, kai, june, ash, seg, rob, wr, s1, s2, g1, g2, pc, dm: dm_space, msgs }
}

impl Scene {
    fn viewers(&self) -> Vec<String> {
        vec![self.a.clone(), self.b.clone(), self.z.clone(), self.fenn.clone(), self.sol.clone()]
    }

    fn hide_names(&mut self) {
        let scope = format!("space:{}", self.s1);
        let (s1, a) = (self.s1.clone(), self.a.clone());
        self.w.op(&a, "space.set_sharing", &scope, &s1, json!({"member_names": false}));
    }

    /// Every (viewer, space) and every (viewer, message) must answer as the old code did.
    fn assert_equivalent(&self) {
        for viewer in self.viewers() {
            for space in [&self.s1, &self.s2, &self.dm] {
                let old = chorus_server::access::redact::authors_reference(&self.w.c, &viewer, space);
                let new = chorus_server::access::redact::authors(&self.w.c, &viewer, space);
                match (&old, &new) {
                    (Err(_), Err(_)) => {}
                    (Ok(old), Ok(new)) => assert_eq!(old, new, "authors of {space} for {viewer}"),
                    _ => panic!("one of the two author queries failed and the other did not: {viewer} {space}"),
                }
            }
            for msg in self.msgs.iter().chain(["no-such-message".to_string()].iter()) {
                let p = Principal::owner(&viewer);
                let old = CurrentView::new(&self.w.c, &p).unwrap().card_reference(msg).unwrap();
                let new = CurrentView::new(&self.w.c, &p).unwrap().card(msg).unwrap();
                assert_eq!(old, new, "message card {msg} for {viewer}");
            }
        }
    }
}

#[test]
fn the_rewritten_author_queries_answer_exactly_as_the_old_one() {
    let mut s = scene();
    s.assert_equivalent();
    // and with the account's member names withheld in the first space (D-133)
    s.hide_names();
    s.assert_equivalent();
    // with one account's member archived and a message from it still readable
}

/// The same comparison over generated worlds: random shapes of the ingredients above. Seeded, so a
/// failure is reproducible; 100 worlds, each compared for every viewer, space and message.
#[test]
fn generated_worlds_answer_exactly_as_the_old_queries() {
    let workers = std::thread::available_parallelism().map(usize::from).unwrap_or(4).clamp(1, 6);
    let next_world = std::sync::atomic::AtomicU64::new(0);
    let seen = std::sync::Mutex::new([false; 6]);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                let mut local = [false; 6];
                loop {
                    let world = next_world.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if world >= 100 {
                        break;
                    }
                    let one = check_generated_world(world);
                    for (dst, src) in local.iter_mut().zip(one) {
                        *dst |= src;
                    }
                }
                let mut guard = seen.lock().unwrap_or_else(|e| e.into_inner());
                for (dst, src) in guard.iter_mut().zip(local) {
                    *dst |= src;
                }
            });
        }
    });
    let seen = seen.into_inner().unwrap_or_else(|e| e.into_inner());
    assert_eq!(seen, [true; 6], "every generated shape must occur: {seen:?}");
}

fn check_generated_world(world: u64) -> [bool; 6] {
    let mut rng = Rng(0xd9d9_d9d9_u64 ^ (world + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let mut seen = [false; 6];
    let mut w = World::new();
    let owners: Vec<String> =
        (0..3).map(|i| w.account(if i == 0 { "system" } else { "person" }, &format!("h{i}"))).collect();
    let viewers: Vec<String> = (0..2).map(|i| w.account("person", &format!("v{i}"))).collect::<Vec<_>>();
    let mut members: Vec<Vec<String>> = Vec::new();
    for (i, o) in owners.iter().enumerate() {
        let n = 1 + rng.below(3) as usize;
        members.push(
            (0..n)
                .map(|m| w.member_with(o, json!({"name": format!("m{i}{m}"), "avatar_blob": format!("a{i}-{m}")})))
                .collect(),
        );
    }
    // two spaces; each owned by one account, joined by a random subset of the others and viewers
    let mut spaces = Vec::new();
    let mut msgs = Vec::new();
    for sp in 0..2 {
        let owner_i = rng.below(3) as usize;
        let owner = owners[owner_i].clone();
        let space = w.space(&owner, "shared", &format!("S{sp}"));
        // Messages of this space that are not currently deleted: a forward source must be
        // Fetchable (D-149, `visibility::referenced_message_accessible`), a soft-deleted one
        // is not.
        let mut live: Vec<String> = Vec::new();
        let mut in_space = vec![owner_i];
        for (i, o) in owners.iter().enumerate() {
            if i != owner_i && rng.chance(70) {
                w.join(&owner, &space, o);
                in_space.push(i);
            }
        }
        for v in viewers.iter() {
            if rng.chance(60) {
                w.join(&owner, &space, v);
            }
        }
        let public = w.channel(&owner, &space, "text", "general", json!({}));
        let private = w.private_channel(&owner, &space, "kept", &[&members[owner_i][0]]);
        for _ in 0..(2 + rng.below(4)) {
            let kept = rng.chance(25);
            let who_i = if kept { owner_i } else { in_space[rng.below(in_space.len() as u64) as usize] };
            let author_i = rng.below(members[who_i].len() as u64) as usize;
            let channel = if kept { &private } else { &public };
            let text = format!("m{}", rng.next() % 1000);
            let m = if rng.chance(30) {
                // the segment names another of the authoring account's members: a segment-only
                // author the message's `authors` does not list
                let only_i = (author_i + 1) % members[who_i].len();
                seen[4] |= only_i != author_i;
                let at = w.at();
                w.say_at(
                    &owners[who_i],
                    &space,
                    channel,
                    &[&members[who_i][author_i]],
                    &text,
                    at,
                    json!({"segments": [{"offset": 0, "length": 1, "authors": [&members[who_i][only_i]]}]}),
                )
            } else {
                w.say(&owners[who_i], &space, channel, &[&members[who_i][author_i]], &text)
            };
            msgs.push(m.clone());
            live.push(m.clone());
            let scope = format!("space:{space}");
            if rng.chance(20) {
                w.op(&owners[who_i], "message.delete", &scope, &m, json!({"message_id": m}));
                live.retain(|id| id != &m);
                if rng.chance(50) {
                    w.op(&owners[who_i], "message.restore", &scope, &m, json!({"message_id": m}));
                    live.push(m.clone());
                }
            }
        }
        // a thread under a message of this space, a forward, a guest channel, a permission
        // change and a late join: all after messages exist
        let scope = format!("space:{space}");
        if let Some(parent) = live.last() {
            seen[0] = true;
            let thread = w.channel(&owner, &space, "thread", "thread", json!({"parent_message_id": parent}));
            let who_i = in_space[rng.below(in_space.len() as u64) as usize];
            msgs.push(w.say(&owners[who_i], &space, &thread, &[&members[who_i][0]], "in a thread"));
        }
        if rng.chance(25) && !live.is_empty() {
            seen[1] = true;
            let src = live[rng.below(live.len() as u64) as usize].clone();
            let fwd = w.id();
            let at = w.at();
            w.op(
                &owner,
                "message.forward",
                &scope,
                &fwd,
                json!({"channel_id": public, "authors": [&members[owner_i][0]], "text": "fw", "entities": [],
                       "forward_of_id": src,
                       "forward_snapshot": [{"message_id": src, "authors": [&members[owner_i][0]], "text": "fw",
                                             "entities": [], "occurred_at": at}]}),
            );
            msgs.push(fwd);
        }
        if rng.chance(30) {
            seen[2] = true;
            // a guest: an account that is in no space, allowed to view one channel here
            let guest = if rng.chance(50) { &viewers[0] } else { &viewers[1] };
            let partner = w.channel(&owner, &space, "text", "partner", json!({}));
            w.op(
                &owner,
                "channel.set_permission",
                &scope,
                &partner,
                json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
            );
            msgs.push(w.say(&owner, &space, &partner, &[&members[owner_i][0]], "for the guest"));
            if rng.chance(40) {
                w.op(
                    &owner,
                    "channel.set_permission",
                    &scope,
                    &partner,
                    json!({"target_type": "account", "target_id": guest, "allow": [], "deny": ["view"]}),
                );
            }
        }
        if rng.chance(30) {
            seen[3] = true;
            let late = &viewers[rng.below(viewers.len() as u64) as usize];
            w.join(&owner, &space, late);
        }
        if rng.chance(30) {
            w.op(&owner, "space.set_sharing", &scope, &space, json!({"member_names": false}));
        }
        spaces.push(space);
    }
    // a DM space between two owners, with a kept chat and a message from each side
    if rng.chance(40) {
        seen[5] = true;
        let (dm_space, dm_channel) = dm(&mut w, &owners[0], &owners[1]);
        let kept = w.private_channel(&owners[0], &dm_space, "kept", &[&members[1][0]]);
        msgs.push(w.say(&owners[0], &dm_space, &dm_channel, &[&members[0][0]], "dm hello"));
        msgs.push(w.say(&owners[1], &dm_space, &kept, &[&members[1][0]], "dm kept"));
        spaces.push(dm_space);
    }
    // only the system account may archive one of several members (a person's self stays active)
    if members[0].len() > 1 && rng.chance(40) {
        let (o, m) = (owners[0].clone(), members[0][0].clone());
        w.archive(&o, &m);
    }
    let hashes: Vec<String> =
        w.c.prepare("SELECT DISTINCT avatar_blob FROM member WHERE avatar_blob IS NOT NULL ORDER BY avatar_blob")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
    let all_viewers: Vec<String> = viewers.iter().cloned().chain(owners.iter().cloned()).collect();
    for v in &all_viewers {
        for space in &spaces {
            match (
                chorus_server::access::redact::authors_reference(&w.c, v, space),
                chorus_server::access::redact::authors(&w.c, v, space),
            ) {
                (Err(_), Err(_)) => {}
                (Ok(o), Ok(n)) => assert_eq!(o, n, "world {world}: authors of {space} for {v}"),
                _ => panic!("world {world}: one author query failed, the other did not"),
            }
        }
        for m in &msgs {
            let p = Principal::owner(v);
            let old = CurrentView::new(&w.c, &p).unwrap().card_reference(m).unwrap();
            let new = CurrentView::new(&w.c, &p).unwrap().card(m).unwrap();
            assert_eq!(old, new, "world {world}: card {m} for {v}");
        }
        for hash in hashes.iter().chain(["no-such-avatar".to_string()].iter()) {
            assert_eq!(
                chorus_server::access::redact::author_avatar_visible_reference(&w.c, v, hash).unwrap(),
                chorus_server::access::redact::author_avatar_visible(&w.c, v, hash).unwrap(),
                "world {world}: avatar {hash} for {v}"
            );
        }
    }
    seen
}

/// One message card must cost this message, not the history behind it: the same card at no history
/// and with 200 000 generated messages (and their author rows) in the same space must cost the same.
#[test]
fn one_message_card_costs_the_message_not_the_history() {
    let base = scene();
    let card = |s: &Scene, runs: usize| -> (f64, Value) {
        let p = Principal::owner(&s.b);
        let mut best = f64::MAX;
        let mut last = Value::Null;
        for _ in 0..runs {
            let t = Instant::now();
            last = CurrentView::new(&s.w.c, &p).unwrap().card(&s.msgs[0]).unwrap().unwrap();
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        (best, last)
    };
    let (small_ms, small_card) = card(&base, 7);

    // history: 200 000 more messages in the same space, each by an author of it
    let big = scene();
    let before: i64 = big.w.c.query_row("SELECT count(*) FROM message_author", [], |r| r.get(0)).unwrap();
    let (chan, member, account) = (big.g1.clone(), big.kai.clone(), big.a.clone());
    {
        let c = &big.w.c;
        c.execute_batch("BEGIN").unwrap();
        let mut m = c.prepare("INSERT INTO message (id, channel_id, account_id, occurred_at, received_at) VALUES (?1, ?2, ?3, ?4, ?4)").unwrap();
        let mut a =
            c.prepare("INSERT INTO message_author (message_id, member_id, position) VALUES (?1, ?2, 0)").unwrap();
        for i in 0..200_000i64 {
            let id = format!("history-{i:07}");
            m.execute(rusqlite::params![id, chan, account, NOW + i]).unwrap();
            a.execute(rusqlite::params![id, member]).unwrap();
        }
        c.execute_batch("COMMIT").unwrap();
    }
    let (big_ms, big_card) = card(&big, 7);
    assert_eq!(small_card, big_card, "the card itself is the same");
    // the old whole-space query, on the same history: what a card used to pay for
    let scan_ms = {
        let mut best = f64::MAX;
        for _ in 0..3 {
            let t = Instant::now();
            let all = chorus_server::access::redact::authors_reference(&big.w.c, &big.b, &big.s1).unwrap();
            assert!(!all["members"].as_array().unwrap().is_empty());
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        let n: i64 = big.w.c.query_row("SELECT count(*) FROM message_author", [], |r| r.get(0)).unwrap();
        assert!(n > before, "the history is there");
        best
    };
    let bound = small_ms * 8.0 + 2.0;
    assert!(
        big_ms <= bound,
        "one message card with 200 000 messages of history took {big_ms:.3} ms, against {small_ms:.3} ms without \
         (bound {bound:.3} ms): the card is paying for the history"
    );
    assert!(
        big_ms * 8.0 <= scan_ms + 8.0,
        "one card took {big_ms:.3} ms while the old whole-space query takes {scan_ms:.3} ms"
    );
}

/// N5-1 (Sol's review): the one state in which the old whole-space source and the per-message path
/// could disagree is `space.set_sharing {member_names:false}` in a **DM** space — the old DM branch
/// lists a present participant through `channel.member_ids` without that condition, while the
/// per-message path has only the message branch. Ingest refuses the setting: `space.set_sharing` is
/// allowed only in shared spaces (`access::rights::can`, and `space_sharing` has no other writer). This test
/// is that proof, and it compares the DM world itself for every viewer and its messages.
#[test]
fn a_dm_space_cannot_withhold_its_member_names() {
    let mut w = World::new();
    let a = w.account("system", "lanterns");
    let b = w.account("person", "robin");
    let z = w.account("person", "wren");
    let kai = w.member(&a, "Kai");
    let rob = w.member(&b, "Rob");
    let (dm_space, general) = dm(&mut w, &a, &b);
    let kept = w.private_channel(&a, &dm_space, "Kept", &[&rob]);
    let scope = format!("space:{dm_space}");
    let m1 = w.say(&a, &dm_space, &general, &[&kai], "hello");
    let m2 = w.say(&b, &dm_space, &kept, &[&rob], "kept");
    for viewer in [&a, &b, &z] {
        match (
            chorus_server::access::redact::authors_reference(&w.c, viewer, &dm_space),
            chorus_server::access::redact::authors(&w.c, viewer, &dm_space),
        ) {
            (Err(_), Err(_)) => {}
            (Ok(old), Ok(new)) => assert_eq!(old, new, "DM authors for {viewer}"),
            _ => panic!("one DM author query failed and the other did not"),
        }
        let p = Principal::owner(viewer);
        for m in [&m1, &m2] {
            let old = CurrentView::new(&w.c, &p).unwrap().card_reference(m).unwrap();
            let new = CurrentView::new(&w.c, &p).unwrap().card(m).unwrap();
            assert_eq!(old, new, "DM card {m} for {viewer}");
        }
    }
    // neither the space's owner nor the other participant can write the setting there
    for who in [&a, &b] {
        let why = w.refused(who, "space.set_sharing", &scope, &dm_space, json!({"member_names": false}));
        assert!(why.contains("only shared spaces"), "a DM space took a sharing setting: {why}");
    }
    assert_eq!(w.count("SELECT count(*) FROM space_sharing WHERE space_id = ?1", &[&dm_space]), 0);
}

/// D3 merge regression (Neon r10 finding 1, privacy leak, D-443): the DM `member_ids` branch of the
/// author cards and of the avatar gate lists a chat's kept members without reading that chat's
/// ancestry. A thread hanging under a private aside is exactly such a chat: `access::rights::can_sql` asks
/// only the *root* channel for `view`, and in a DM both participants view it, so the aside's thread
/// leaked its member card and avatar to the other side. Both production queries must route through
/// `chorus_server::access::read::visible_channel_sql`, as `public_author_source` (the reference) always did.
#[test]
fn dm_thread_under_aside_hides_member_card_and_avatar() {
    let mut w = World::new();
    let a = w.account("system", "lanterns");
    let b = w.account("person", "robin");
    let kai = w.member(&a, "Kai");
    let secret = w.member_with(&a, json!({"name": "Secret", "avatar_blob": "secret-av"}));
    let (dm_space, general) = dm(&mut w, &a, &b);
    let at = w.at();
    let aside = w.say_at(
        &a,
        &dm_space,
        &general,
        &[&kai],
        "a private aside",
        at,
        json!({"visibility": {"mode": "system_only"}}),
    );
    // a thread under the aside, kept to a member of alice's who never wrote anything public
    w.channel(&a, &dm_space, "thread", "t_aside", json!({"parent_message_id": aside, "member_ids": [&secret]}));

    let listed = |v: &Value| -> Vec<String> {
        v["members"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect()
    };
    // the reference already walks the ancestry: nothing under the aside is reachable for robin
    let reference = chorus_server::access::redact::authors_reference(&w.c, &b, &dm_space).unwrap();
    assert!(!listed(&reference).contains(&secret), "the reference must hide the aside's member");
    assert!(!chorus_server::access::redact::author_avatar_visible_reference(&w.c, &b, "secret-av").unwrap());
    // ... and the production queries must answer exactly the same
    let prod = chorus_server::access::redact::authors(&w.c, &b, &dm_space).unwrap();
    assert!(!listed(&prod).contains(&secret), "a DM thread under a private aside leaked its member card");
    assert!(!listed(&prod).contains(&kai), "a DM thread under a private aside leaked its author's card");
    assert_eq!(prod, reference, "the production author cards must equal the reference");
    assert!(
        !chorus_server::access::redact::author_avatar_visible(&w.c, &b, "secret-av").unwrap(),
        "the avatar gate served the blob of a member only a hidden-aside chat names"
    );
    assert_eq!(
        chorus_server::access::redact::author_avatar_visible(&w.c, &b, "secret-av").unwrap(),
        chorus_server::access::redact::author_avatar_visible_reference(&w.c, &b, "secret-av").unwrap(),
        "the avatar gate must equal the reference"
    );
}

/// The avatar gate (D9 item 3): `spaces::author_avatar_visible` answers exactly what the old
/// whole-history source answered, for every member with an avatar and every viewer.
#[test]
fn the_avatar_gate_answers_exactly_as_the_old_source() {
    let mut s = scene();
    let owners: Vec<(String, Vec<String>)> = vec![
        (s.a.clone(), vec![s.kai.clone(), s.june.clone(), s.ash.clone(), s.seg.clone()]),
        (s.b.clone(), vec![s.rob.clone()]),
        (s.z.clone(), vec![s.wr.clone()]),
    ];
    for (account, members) in &owners {
        let scope = format!("account:{account}");
        for m in members {
            s.w.op(account, "member.set", &scope, m, json!({"avatar_blob": format!("avatar-{m}")}));
        }
    }
    let hashes: Vec<String> =
        s.w.c
            .prepare("SELECT DISTINCT avatar_blob FROM member WHERE avatar_blob IS NOT NULL ORDER BY avatar_blob")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
    assert!(hashes.len() >= 5, "the scene must have several avatars");
    for viewer in s.viewers().iter().chain([&s.z, &s.sol]) {
        for hash in hashes.iter().chain(["no-such-avatar".to_string()].iter()) {
            assert_eq!(
                chorus_server::access::redact::author_avatar_visible_reference(&s.w.c, viewer, hash).unwrap(),
                chorus_server::access::redact::author_avatar_visible(&s.w.c, viewer, hash).unwrap(),
                "avatar {hash} for {viewer}"
            );
        }
    }
}

/// Two members sharing one avatar blob, only one of them visible to the reader: the gate answers
/// only when the *visible* one carries the blob, and the withheld one's alone must not open it.
#[test]
fn a_shared_avatar_is_visible_only_through_a_card_the_reader_can_see() {
    let mut w = World::new();
    let a = w.account("system", "lanterns");
    let b = w.account("person", "robin");
    let kai = w.member_with(&a, json!({"name": "Kai", "avatar_blob": "shared-avatar"}));
    let hidden = w.member_with(&a, json!({"name": "Hidden", "avatar_blob": "shared-avatar"}));
    // Kai writes in a channel robin can read; Hidden writes only in kept chats robin cannot open.
    // A shared space's `member_ids` does not restrict reading (D-155), so the chats are closed by a
    // channel deny for robin: without it the "hidden" cards were readable and the gate never closed.
    let space = w.space(&a, "shared", "Garden");
    w.join(&a, &space, &b);
    let scope = format!("space:{space}");
    let deny_view = |w: &mut World, channel: &str| {
        w.op(
            &a,
            "channel.set_permission",
            &scope,
            channel,
            json!({"target_type": "account", "target_id": b, "allow": [], "deny": ["view"]}),
        );
    };
    let general = w.channel(&a, &space, "text", "general", json!({}));
    w.say(&a, &space, &general, &[&kai], "hello from Kai");
    let kept = w.private_channel(&a, &space, "Kept", &[&kai]);
    w.say(&a, &space, &kept, &[&hidden], "from the hidden member");
    deny_view(&mut w, &kept);
    // Kai's card is readable, so the shared blob opens
    assert!(chorus_server::access::redact::author_avatar_visible_reference(&w.c, &b, "shared-avatar").unwrap());
    assert!(chorus_server::access::redact::author_avatar_visible(&w.c, &b, "shared-avatar").unwrap());
    // now only the withheld member carries its own blob: the gate must close
    let other = w.member_with(&a, json!({"name": "Other", "avatar_blob": "only-hidden"}));
    let kept2 = w.private_channel(&a, &space, "Kept2", &[&kai]);
    w.say(&a, &space, &kept2, &[&other], "only in a kept chat");
    deny_view(&mut w, &kept2);
    assert!(
        !chorus_server::access::redact::author_avatar_visible_reference(&w.c, &b, "only-hidden").unwrap(),
        "the reference must not open a blob only a card robin cannot see carries"
    );
    assert!(
        !chorus_server::access::redact::author_avatar_visible(&w.c, &b, "only-hidden").unwrap(),
        "the gate must close for a blob only a card robin cannot see carries"
    );
    // and the owner sees its own members (the avatar rule excludes only *other* accounts)
    assert!(!chorus_server::access::redact::author_avatar_visible(&w.c, &a, "shared-avatar").unwrap());
}

/// The gate costs the member carrying the avatar, not the history behind them.
#[test]
fn the_avatar_gate_costs_the_member_not_the_history() {
    let mut s = scene();
    let kai = s.kai.clone();
    let a = s.a.clone();
    let scope = format!("account:{a}");
    s.w.op(&a, "member.set", &scope, &kai, json!({"avatar_blob": "probe-avatar"}));
    let run = |s: &Scene, runs: usize| -> f64 {
        let mut best = f64::MAX;
        for _ in 0..runs {
            let t = Instant::now();
            assert!(chorus_server::access::redact::author_avatar_visible(&s.w.c, &s.b, "probe-avatar").unwrap());
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        best
    };
    let small = run(&s, 7);
    // 200 000 more messages by the same member, and by others
    {
        let c = &s.w.c;
        let general = s.g1.clone();
        c.execute_batch("BEGIN").unwrap();
        {
            let mut m = c
                .prepare("INSERT INTO message (id, channel_id, account_id, occurred_at, received_at) VALUES (?1, ?2, ?3, ?4, ?4)")
                .unwrap();
            let mut au =
                c.prepare("INSERT INTO message_author (message_id, member_id, position) VALUES (?1, ?2, 0)").unwrap();
            for i in 0..200_000i64 {
                let id = format!("history-{i:07}");
                m.execute(rusqlite::params![id, general, a, 1_790_000_000_000i64 + i]).unwrap();
                au.execute(rusqlite::params![id, kai]).unwrap();
            }
        }
        c.execute_batch("COMMIT").unwrap();
    }
    let big = run(&s, 7);
    assert!(big <= small * 8.0 + 2.0, "the gate grew with history: {small:.3} -> {big:.3} ms");
}

#[test]
fn guest_cannot_see_space_member_list_via_accounts_in() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let guest = w.account("person", "guest");
    let kai = w.member(&alice, "Kai");
    let rob = w.member(&bob, "Rob");

    let space = w.space(&alice, "shared", "Garden");
    let scope = format!("space:{space}");
    w.join(&alice, &space, &bob);
    let open = w.channel(&alice, &space, "text", "open", json!({}));
    let secret = w.channel(&alice, &space, "text", "secret", json!({}));
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &open,
        json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
    );
    w.say(&bob, &space, &secret, &[&rob], "bob only in secret");
    let _ = kai;

    let listed = spaces::list(&w.c, &guest).unwrap();
    let guest_space =
        listed["items"].as_array().unwrap().iter().find(|s| s["id"] == space).expect("guest sees space entry");
    assert_eq!(guest_space["guest"], true);
    assert_eq!(guest_space["accounts"], json!([]), "guest must not learn full space member roster via spaces::list");
    let auth_prod = chorus_server::access::redact::authors(&w.c, &guest, &space).unwrap();
    assert_eq!(auth_prod["accounts"], json!([]), "guest must not learn space member roster via spaces::authors");
    let auth_ref = chorus_server::access::redact::authors_reference(&w.c, &guest, &space).unwrap();
    assert_eq!(auth_ref["accounts"], json!([]), "authors_reference must match authors");

    // Control: full space member `bob` still sees present member accounts in the space.
    let bob_listed = spaces::list(&w.c, &bob).unwrap();
    let bob_space = bob_listed["items"].as_array().unwrap().iter().find(|s| s["id"] == space).unwrap();
    assert_eq!(bob_space["accounts"].as_array().unwrap().len(), 2);
}
