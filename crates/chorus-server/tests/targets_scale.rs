//! D9 item 3: the target directory must return exactly what the per-account version returned, for
//! every viewer — the rewrite batches the relationships, settings and member rows that the old one
//! read once per account.

mod common;

use chorus_server::profiles;
use common::Rng;
use common::identity::World;
use serde_json::json;

/// Four accounts: lanterns (Kai visible to the server, June private, Sky archived), robin (Rob to
/// followers), wren (Wren to friends) and sol (Sol to the server).
fn scene() -> (World, Vec<String>) {
    let mut w = World::new();
    let a = w.account("system", "lanterns");
    let b = w.account("person", "robin");
    let c = w.account("person", "wren");
    let d = w.account("person", "sol");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let sky = w.member(&a, "Sky");
    let rob = w.member(&b, "Rob");
    let wr = w.member(&c, "Wren");
    let sol = w.member(&d, "Sol");
    w.visible(&a, &kai, json!({"mode": "server"}), json!({"banner": {"mode": "server"}}));
    let _ = june;
    w.visible(&a, &sky, json!({"mode": "server"}), json!({}));
    w.visible(&b, &rob, json!({"mode": "followers"}), json!({}));
    w.visible(&c, &wr, json!({"mode": "friends"}), json!({}));
    w.visible(&d, &sol, json!({"mode": "server"}), json!({}));
    w.archive(&a, &sky);
    w.follow(&a, &b);
    w.follow(&b, &a);
    w.follow(&c, &a);
    w.follow(&a, &c);
    let close = w.bucket(&a, "close", json!({}));
    w.bucket_assign(&a, &close, &c);
    // a role field on lanterns with a value for Kai (the ops are not what this test is about)
    w.c.execute(
        "INSERT INTO field_def (id, account_id, name, type, default_visibility, sort_key, clocks) \
         VALUES ('role1', ?1, 'Role', 'multi_select', '{\"mode\":\"server\"}', '', '{}')",
        [&a],
    )
    .unwrap();
    w.c.execute(
        "INSERT INTO field_value (member_id, field_id, value, hlc) VALUES (?1, 'role1', '[\"Admin\",\"Host\"]', '1:0:1')",
        [&kai],
    )
    .unwrap();
    w.pref(&a, "members.view", json!({"pills": "first", "role_field": "role1"}));
    (w, vec![a, b, c, d])
}

fn assert_same(w: &World, viewers: &[String], label: &str) {
    for v in viewers {
        let old = profiles::targets_reference(&w.c, v).unwrap();
        let new = profiles::targets(&w.c, v).unwrap();
        assert_eq!(old, new, "{label}: targets for {v}");
    }
}

#[test]
fn the_batched_target_directory_returns_exactly_the_old_one() {
    let (w, accounts) = scene();
    assert_same(&w, &accounts, "scene");
}

/// Generated worlds: random member audiences (private, server, followers, friends, following),
/// random follows both ways, buckets and archived members; every account is the viewer.
#[test]
fn generated_worlds_return_exactly_the_old_directory() {
    let mut rng = Rng(0xd9d9_7a26_u64);
    for world in 0..100 {
        let mut w = World::new();
        let accounts: Vec<String> =
            (0..3).map(|i| w.account(if i == 0 { "system" } else { "person" }, &format!("t{i}"))).collect();
        for (i, a) in accounts.iter().enumerate() {
            let n = 1 + rng.below(3) as usize;
            let list: Vec<String> = (0..n).map(|m| w.member(a, &format!("m{i}{m}"))).collect();
            for m in list.iter() {
                let mode = match rng.below(5) {
                    0 => "private",
                    1 => "server",
                    2 => "followers",
                    3 => "friends",
                    _ => "following",
                };
                w.visible(a, m, json!({"mode": mode}), json!({}));
                if i == 0 && n > 1 && rng.chance(15) {
                    w.archive(a, m);
                }
            }
        }
        for i in 0..accounts.len() {
            for j in 0..accounts.len() {
                if i != j && rng.chance(45) {
                    w.follow(&accounts[i], &accounts[j]);
                }
            }
        }
        if rng.chance(60) {
            let b = w.bucket(&accounts[0], "close", json!({}));
            let who = &accounts[1 + rng.below(accounts.len() as u64 - 1) as usize];
            w.bucket_assign(&accounts[0], &b, who);
        }
        if rng.chance(50) {
            w.pref(&accounts[0], "members.view", json!({"pills": if rng.chance(50) { "first" } else { "all" }}));
        }
        assert_same(&w, &accounts, &format!("world {world}"));
    }
}
