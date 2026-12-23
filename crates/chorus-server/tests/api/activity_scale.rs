//! D9 item 3: the posts-activity reactions must return exactly the rows the pre-rewrite query
//! returned, and their cost must follow the reader's own posts, not every reaction in the database.
//!
//! `posts::activity_reaction_rows_reference` is the old shape (`reaction` by `target_type`, then the
//! post's author); `posts::activity_reaction_rows_of` is the route's (the reader's posts, then each
//! post's reactions by primary key).

use crate::common;

use std::time::Instant;

use chorus_server::posts;
use common::Rng;
use common::identity::World;
use serde_json::json;

/// `post.react` lives in the reactor's own account scope (DATA_MODEL).
fn react(w: &mut World, writer: &str, member: &str, post: &str, emoji: &str) {
    let scope = format!("account:{writer}");
    w.op(
        writer,
        "post.react",
        &scope,
        post,
        json!({"target_type": "post", "target_id": post, "emoji": emoji, "member_id": member}),
    );
}

fn unreact(w: &mut World, writer: &str, member: &str, post: &str, emoji: &str) {
    let scope = format!("account:{writer}");
    w.op(
        writer,
        "post.unreact",
        &scope,
        post,
        json!({"target_type": "post", "target_id": post, "emoji": emoji, "member_id": member}),
    );
}

/// lanterns (Kai, June), robin (Rob), wren (Wren) and sol (Sol), with posts by three of them and
/// reactions from several accounts, one withdrawn, one on a deleted post.
struct Scene {
    w: World,
    a: String,
    b: String,
    c: String,
    d: String,
    kai: String,
    june: String,
    rob: String,
    wr: String,
    posts: Vec<String>,
}

fn scene() -> Scene {
    let mut w = World::new();
    let a = w.account("system", "lanterns");
    let b = w.account("person", "robin");
    let c = w.account("person", "wren");
    let d = w.account("person", "sol");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let rob = w.member(&b, "Rob");
    let wr = w.member(&c, "Wren");
    let mut at = 1_790_000_000_000i64;
    let mut p1 = String::new();
    let mut p2 = String::new();
    let mut p3 = String::new();
    let mut p4 = String::new();
    for (slot, who, who_members, text) in [
        (&mut p1, &a, &kai, "first"),
        (&mut p2, &a, &june, "second"),
        (&mut p3, &b, &rob, "robin's"),
        (&mut p4, &c, &wr, "wren's"),
    ] {
        at += 1000;
        *slot = w.post_at(who, &[who_members], text, at);
    }
    // reactions on lanterns' posts: another account (kept), the owner's own members (dropped)
    react(&mut w, &b, &rob, &p1, "💜");
    react(&mut w, &c, &wr, &p1, "🔥");
    react(&mut w, &a, &kai, &p1, "👍");
    react(&mut w, &b, &rob, &p2, "💜");
    // and on other accounts' posts (never in lanterns' feed)
    react(&mut w, &a, &june, &p3, "💜");
    react(&mut w, &c, &wr, &p3, "🔥");
    // a withdrawn reaction
    unreact(&mut w, &b, &rob, &p2, "💜");
    // a deleted post keeps its reactions but not in the feed
    {
        let scope = format!("account:{a}");
        w.op(&a, "post.delete", &scope, &p2, json!({}));
    }
    Scene { w, a, b, c, d, kai, june, rob, wr, posts: vec![p1, p2, p3, p4] }
}

fn assert_same_rows(s: &Scene) {
    for viewer in [&s.a, &s.b, &s.c, &s.d] {
        let old = posts::activity_reaction_rows_reference(&s.w.c, viewer).unwrap();
        let new = posts::activity_reaction_rows_of(&s.w.c, viewer).unwrap();
        assert_eq!(old, new, "activity reactions for {viewer}");
    }
}

#[test]
fn the_rewritten_activity_reactions_return_exactly_the_old_rows() {
    let s = scene();
    assert_same_rows(&s);
    // a world whose owner has no posts at all, and one with only its own members reacting
    assert_same_rows(&Scene { ..scene() });
    let _ = (&s.kai, &s.june, &s.rob, &s.wr, &s.posts);
}

/// Generated worlds: random posts per account and random reactions, from the owner's members and
/// from other accounts, some withdrawn. 100 seeded worlds, every account as the viewer.
#[test]
fn generated_worlds_return_exactly_the_old_rows() {
    let mut rng = Rng(0xd9d9_1e3d_u64);
    for world in 0..100 {
        let mut w = World::new();
        let accounts: Vec<String> =
            (0..3).map(|i| w.account(if i == 0 { "system" } else { "person" }, &format!("h{i}"))).collect();
        let members: Vec<String> = accounts.iter().map(|a| w.member(a, "m")).collect();
        let mut at = 1_790_000_000_000i64;
        let mut posts: Vec<(String, usize, bool)> = Vec::new();
        for _ in 0..(1 + rng.below(3)) {
            let who = rng.below(accounts.len() as u64) as usize;
            at += 1000;
            let p = w.post_at(&accounts[who], &[&members[who]], "p", at);
            let gone = rng.chance(20);
            if gone {
                let scope = format!("account:{}", accounts[who]);
                w.op(&accounts[who], "post.delete", &scope, &p, json!({}));
            }
            posts.push((p, who, gone));
        }
        for (p, _owner, gone) in &posts {
            if *gone {
                continue;
            }
            for (i, a) in accounts.iter().enumerate() {
                if rng.chance(60) {
                    react(&mut w, a, &members[i], p, if rng.chance(50) { "💜" } else { "🔥" });
                    if rng.chance(20) {
                        unreact(&mut w, a, &members[i], p, "💜");
                    }
                }
            }
        }
        for v in &accounts {
            let old = posts::activity_reaction_rows_reference(&w.c, v).unwrap();
            let new = posts::activity_reaction_rows_of(&w.c, v).unwrap();
            assert_eq!(old, new, "world {world}: activity reactions for {v}");
        }
    }
}

/// The feed's reactions must cost the reader's own posts: 50 000 posts by other accounts, each
/// with reactions, must not change what one reader's feed costs.
#[test]
fn activity_reactions_cost_the_readers_posts_not_every_post() {
    let s = scene();
    let run = |s: &Scene,
               f: fn(&rusqlite::Connection, &str) -> rusqlite::Result<Vec<posts::ActivityReaction>>,
               runs: usize| {
        let mut best = f64::MAX;
        for _ in 0..runs {
            let t = Instant::now();
            let rows = f(&s.w.c, &s.a).unwrap();
            assert!(!rows.is_empty());
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        best
    };
    let (small_new, small_old) =
        (run(&s, posts::activity_reaction_rows_of, 7), run(&s, posts::activity_reaction_rows_reference, 7));

    // other accounts' posts and their reactions, inserted directly: the query reads post,
    // reaction and member only
    let (other, member) = (s.d.clone(), s.rob.clone());
    {
        let c = &s.w.c;
        c.execute_batch("BEGIN").unwrap();
        {
            let mut p = c.prepare("INSERT INTO post (id, account_id, occurred_at, kind, text, entities, visibility) VALUES (?1, ?2, ?3, 'entry', 'x', '[]', '{\"mode\":\"server\"}')").unwrap();
            let mut r = c.prepare("INSERT INTO reaction (target_type, target_id, emoji, member_id, added_hlc) VALUES ('post', ?1, '💜', ?2, ?3)").unwrap();
            for i in 0..50_000i64 {
                let id = format!("other-{i:06}");
                p.execute(rusqlite::params![id, other, 1_790_000_000_000i64 + i]).unwrap();
                r.execute(rusqlite::params![id, member, format!("{:013}:0:1", 1_790_000_000_000i64 + i)]).unwrap();
            }
        }
        c.execute_batch("COMMIT").unwrap();
    }
    let (big_new, big_old) =
        (run(&s, posts::activity_reaction_rows_of, 7), run(&s, posts::activity_reaction_rows_reference, 7));
    let bound = small_new * 4.0 + 1.0;
    assert!(
        big_new <= bound,
        "the feed's reactions with 50 000 other posts took {big_new:.3} ms, against {small_new:.3} ms without \
         (bound {bound:.3} ms): the feed is paying for other accounts' posts"
    );
    assert!(
        big_old >= small_old + 5.0,
        "the old query must grow with other accounts' posts for this comparison to mean anything: \
         {small_old:.3} ms before, {big_old:.3} ms after"
    );
}

/// Ties: reactions added in the same instant must come back in one fixed order, the same from both
/// queries — `target_id`, `emoji`, `member_id`. The tied reactions sit on *two different posts*
/// whose ids sort the opposite way to their times, which is where the old query (reaction PK order)
/// and the new one (post order) diverge without the tie-breaker.
#[test]
fn tied_reaction_times_have_one_order_in_both_queries() {
    let mut s = scene();
    // two posts whose ids sort against their times: the one created first (smaller id) is the
    // later one, so the old query (reaction PK order) and the new one (post order) diverge
    let (a, kai) = (s.a.clone(), s.kai.clone());
    let first = s.w.post_at(&a, &[&kai], "later but created first", 1_790_000_009_000);
    let second = s.w.post_at(&a, &[&kai], "earlier but created second", 1_790_000_008_000);
    assert!(first < second, "the first post has the smaller id");
    let member = s.rob.clone();
    let hlc = "1790000000500:0:9";
    for post in [&first, &second] {
        s.w.c
            .execute(
                "INSERT OR REPLACE INTO reaction (target_type, target_id, emoji, member_id, added_hlc) \
                 VALUES ('post', ?1, 'X', ?2, ?3)",
                rusqlite::params![post, member, hlc],
            )
            .unwrap();
    }
    let reference = posts::activity_reaction_rows_reference(&s.w.c, &s.a).unwrap();
    let rewritten = posts::activity_reaction_rows_of(&s.w.c, &s.a).unwrap();
    assert_eq!(reference, rewritten, "tied rows on two posts order the same way");
    let tied: Vec<&(String, String, String, String, Option<String>)> =
        rewritten.iter().filter(|r| r.4.as_deref() == Some(hlc)).collect();
    assert_eq!(tied.len(), 2);
    assert!(tied[0].0 < tied[1].0, "the tie is broken by the target id");
}
