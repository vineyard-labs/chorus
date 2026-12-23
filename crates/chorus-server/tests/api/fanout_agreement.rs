//! Notification fan-out and sync answer "can this account see this op" the same way (D-443,
//! NOTIFICATIONS §5: a follower must never learn more, or earlier, through notifications than
//! through sync).
//!
//! Over generated worlds — thread chains up to and past the D-442 cap (32 and 33 deep), private
//! asides at random ancestor hops, accounts that join part-way through with `history` denied
//! (D-133), `view` denied on the root, guests (an account outside the space with `view` on the
//! root), and a kept chat (D-098) with a thread under it — every message op's fan-out
//! recipient set (`activity::recipients`) must equal the set of accounts sync would send it to
//! (`chorus_server::access::read::op_visible_to` over the scope's accounts), the notifications queued must stay
//! inside that set, and each account's batched digest (the SQL page path), whole and windowed,
//! must equal the digest of the ops `op_visible_to` lets it receive.

use crate::common;

use std::collections::BTreeSet;

use chorus_core::hlc::Hlc;
use chorus_core::identity::access;
use chorus_core::op::Op;
use chorus_core::sync::Digest;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::{activity, ingest, oplog};
use common::identity::World;
use serde_json::{Value, json};

/// A small deterministic generator (xorshift64*), so every world is reproducible from its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

/// `message.send` through the real ingest path; `None` when the server refuses it.
fn try_say(w: &mut World, who: &str, space: &str, channel: &str, author: &str, extra: Value) -> Option<Op> {
    say(w, who, space, channel, author, extra).map(|(o, _, _)| o)
}

/// [`try_say`], with what its own fan-out (inside `ingest::accept`) paid: cold loads and identity
/// cache hits. The budget path is the ingest call, so this is what a fan-out costs.
fn say(w: &mut World, who: &str, space: &str, channel: &str, author: &str, extra: Value) -> Option<(Op, u64, u64)> {
    let at = w.at();
    let mut payload = extra;
    payload["channel_id"] = json!(channel);
    payload["authors"] = json!([author]);
    payload["text"] = json!("hello");
    payload["entities"] = json!([]);
    let entity = w.id();
    let o = Op {
        id: w.id(),
        kind: "message.send".into(),
        v: 1,
        scope: format!("space:{space}"),
        entity_id: Some(entity),
        hlc: Hlc::new(at as u64, 0, 1),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    };
    let s = ingest::Session {
        caps: Vec::new(),
        account_id: who.into(),
        device_id: "phone".into(),
        sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
    };
    let loads = chorus_server::access::identity::loads_on_this_thread();
    chorus_server::access::identity::reset_cache_stats();
    let (r, new) = ingest::accept(&w.c, &s, o, at, false).unwrap();
    let loads = chorus_server::access::identity::loads_on_this_thread() - loads;
    let stats = chorus_server::access::identity::cache_stats();
    if r.error.is_some() {
        return None;
    }
    new.map(|n| (n.op, loads, stats.hits))
}

fn try_thread(w: &mut World, who: &str, space: &str, parent: &str) -> Option<String> {
    let id = w.id();
    let at = w.at();
    let o = Op {
        id: w.id(),
        kind: "channel.create".into(),
        v: 1,
        scope: format!("space:{space}"),
        entity_id: Some(id.clone()),
        hlc: Hlc::new(at as u64, 0, 1),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"space_id": space, "kind": "thread", "name": "t", "parent_message_id": parent}),
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    };
    let s = ingest::Session {
        caps: Vec::new(),
        account_id: who.into(),
        device_id: "phone".into(),
        sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
    };
    let (r, new) = ingest::accept(&w.c, &s, o, at, false).unwrap();
    (r.error.is_none() && new.is_some()).then_some(id)
}

/// The accounts sync would send `o` to: every account with the scope but its author, for which
/// the sync rule holds.
fn sync_set(w: &World, o: &Op) -> BTreeSet<String> {
    let mut st = w.c.prepare("SELECT account_id FROM scope_access WHERE scope = ?1").unwrap();
    let all: Vec<String> = st.query_map([&o.scope], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    all.into_iter()
        .filter(|a| o.account_id.as_deref() != Some(a.as_str()))
        .filter(|a| chorus_server::access::read::op_visible_to(&w.c, a, o).unwrap())
        .collect()
}

fn queued_for(w: &World, o: &Op) -> BTreeSet<String> {
    let mut st = w.c.prepare("SELECT recipient_account_id FROM notification WHERE source_op_id = ?1").unwrap();
    st.query_map([&o.id], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

/// Every account rings for every message in `channel`, so the queue shows the whole fan-out.
fn ring_all(w: &mut World, accounts: &[String], channel: &str) {
    for a in accounts {
        w.pref(a, &format!("notify_channel:{channel}"), json!("all"));
    }
}

/// Everything one generated world needs to be checked.
struct Built {
    w: World,
    scopes: Vec<String>,
    /// The message ops to compare (accepted ones, plus synthesized ones past the cap).
    ops: Vec<Op>,
    accounts: Vec<String>,
    /// One member of each account, in `accounts`' order.
    members: Vec<String>,
    /// Accounts with `view` on the shared root and no membership.
    guests: Vec<String>,
}

fn build(seed: u64) -> Built {
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let others: Vec<String> = ["bob", "carol", "dave", "erin"].iter().map(|h| w.account("person", h)).collect();
    let mut accounts = vec![alice.clone()];
    accounts.extend(others.iter().cloned());
    let members: Vec<String> = accounts.iter().map(|a| w.member(a, "M")).collect();

    let space = w.space(&alice, "shared", "Shared");
    let scope = format!("space:{space}");
    if rng.chance(50) {
        // D-133: without `history`, a member does not see what arrived before they joined
        w.op(
            &alice,
            "space.set_permission",
            &scope,
            &space,
            json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["history"]}),
        );
    }
    let root = w.channel(&alice, &space, "text", "root", json!({}));
    ring_all(&mut w, &accounts, &root);
    // some accounts join now, the rest part-way down the chain
    let mut joined = vec![alice.clone()];
    let mut late = Vec::new();
    for a in &others {
        if rng.chance(60) {
            w.join(&alice, &space, a);
            joined.push(a.clone());
        } else {
            late.push(a.clone());
        }
    }
    // a guest (D3 r10, r9 Opus 4): never in the space, `view` on the root channel alone; the
    // history rule has its own branch for it (no join time: everything)
    let mut guests = Vec::new();
    if !late.is_empty() && rng.chance(50) {
        let g = late.remove(rng.below(late.len() as u64) as usize);
        w.op(
            &alice,
            "channel.set_permission",
            &scope,
            &root,
            json!({"target_type": "account", "target_id": g, "allow": ["view"], "deny": []}),
        );
        guests.push(g);
    }
    if rng.chance(40) && joined.len() > 1 {
        let who = joined[1 + rng.below(joined.len() as u64 - 1) as usize].clone();
        w.op(
            &alice,
            "channel.set_permission",
            &scope,
            &root,
            json!({"target_type": "account", "target_id": who, "allow": [], "deny": ["view"]}),
        );
    }

    let depth = [0usize, 1, 2, 5, 31, 32, 33][rng.below(7) as usize];
    let mut ops = Vec::new();
    let mut channel = root.clone();
    // who can still see (and so write in) the chain: below someone's aside, only that account
    let mut aside_owner: Option<String> = None;
    for hop in 0..depth.min(32) {
        if !late.is_empty() && rng.chance(15) {
            let a = late.remove(0);
            w.join(&alice, &space, &a);
            joined.push(a);
        }
        // the parent message: an aside now and then, by a random account that may write here
        let aside = rng.chance(12);
        let mut writers: Vec<String> = match &aside_owner {
            Some(owner) => vec![owner.clone()],
            None => {
                let first = rng.below(joined.len() as u64) as usize;
                joined[first..].iter().chain(joined[..first].iter()).cloned().collect()
            }
        };
        let extra = if aside { json!({"visibility": {"mode": "system_only"}}) } else { json!({}) };
        let mut made = None;
        for writer in writers.drain(..) {
            let member = members[accounts.iter().position(|a| *a == writer).unwrap()].clone();
            if let Some(o) = try_say(&mut w, &writer, &space, &channel, &member, extra.clone()) {
                let parent = o.entity_id.clone().unwrap();
                if let Some(t) = try_thread(&mut w, &writer, &space, &parent) {
                    made = Some((o, writer, t));
                    break;
                }
            }
        }
        let (parent_op, owner, thread) = made.unwrap_or_else(|| panic!("seed {seed}: nobody could extend hop {hop}"));
        if aside {
            aside_owner = Some(owner);
        }
        ops.push(parent_op);
        channel = thread;
        ring_all(&mut w, &accounts, &channel);
    }
    for a in std::mem::take(&mut late) {
        if rng.chance(50) {
            w.join(&alice, &space, &a);
        }
    }
    // messages at the leaf by whoever may write there
    for a in accounts.clone() {
        let member = members[accounts.iter().position(|x| *x == a).unwrap()].clone();
        if let Some(o) = try_say(&mut w, &a, &space, &channel, &member, json!({})) {
            ops.push(o);
        }
    }
    if depth == 33 {
        // past the cap: only a pre-D-442 replica could hold this, so plant it in the tables and
        // ask both sides about a message op in it (D-442: it fails closed everywhere)
        let parent = ops.last().and_then(|o| o.entity_id.clone()).unwrap();
        let t33 = w.id();
        let m33 = w.id();
        w.c.execute(
            "INSERT INTO channel(id,space_id,kind,name,parent_message_id,created_at) VALUES (?1,?2,'thread','t33',?3,0)",
            rusqlite::params![t33, space, parent],
        )
        .unwrap();
        w.c.execute(
            "INSERT INTO message(id,channel_id,account_id,occurred_at,received_at,text,entities)
             VALUES (?1,?2,?3,1,1,'deep','[]')",
            rusqlite::params![m33, t33, alice],
        )
        .unwrap();
        let mut o = ops.last().unwrap().clone();
        o.id = w.id();
        o.entity_id = Some(m33);
        o.payload["channel_id"] = json!(t33);
        ops.push(o);
    }

    // a kept chat (D-098) in a DM space, with a thread under it
    let dm = w.space(&alice, "dm", "dm");
    w.join(&alice, &dm, &others[0]);
    let kept = w.private_channel(&alice, &dm, "kept", &[&members[0]]);
    let general = w.channel(&alice, &dm, "text", "dm", json!({}));
    ring_all(&mut w, &accounts, &kept);
    ring_all(&mut w, &accounts, &general);
    let mut in_kept = None;
    for ch in [&kept, &general] {
        for (a, m) in [(&alice, &members[0]), (&others[0], &members[1])] {
            if let Some(o) = try_say(&mut w, a, &dm, ch, m, json!({})) {
                if ch == &kept {
                    in_kept = o.entity_id.clone();
                }
                ops.push(o);
            }
        }
    }
    // the thread hangs under a message IN the kept chat (D3 r10, r9 Opus 4: before, it hung under
    // the DM's ordinary channel)
    let parent = in_kept.expect("a message in the kept chat");
    assert_eq!(
        w.c.query_row("SELECT channel_id FROM message WHERE id = ?1", [&parent], |r| r.get::<_, String>(0)).unwrap(),
        kept
    );
    if let Some(t) = try_thread(&mut w, &alice, &dm, &parent)
        && {
            ring_all(&mut w, &accounts, &t);
            true
        }
        && let Some(o) = try_say(&mut w, &alice, &dm, &t, &members[0], json!({}))
    {
        ops.push(o);
    }

    Built { w, scopes: vec![scope, format!("space:{dm}")], ops, accounts, members, guests }
}

#[test]
fn fanout_recipients_equal_sync_recipients_over_generated_worlds() {
    let mut checked = 0usize;
    let mut nonempty = 0usize;
    let mut hidden = 0usize;
    let mut guest_worlds = 0usize;
    let mut guest_reached = 0usize;
    let mut kept_threads = 0usize;
    for seed in 1..=60u64 {
        let b = build(seed);
        guest_worlds += usize::from(!b.guests.is_empty());
        kept_threads += usize::from(
            b.w.count(
                "SELECT count(*) FROM channel t JOIN message m ON m.id = t.parent_message_id
                 JOIN channel k ON k.id = m.channel_id WHERE t.kind = 'thread' AND k.kind = 'member_dm'",
                &[],
            ) > 0,
        );
        for o in &b.ops {
            let fan: BTreeSet<String> =
                chorus_server::access::notify::recipients(&b.w.c, o).unwrap().into_iter().collect();
            let sync = sync_set(&b.w, o);
            assert_eq!(
                fan, sync,
                "seed {seed}: fan-out and sync disagree on op {} in {}",
                o.id, o.payload["channel_id"]
            );
            let queued = queued_for(&b.w, o);
            assert!(
                queued.is_subset(&sync),
                "seed {seed}: op {} queued a notification for an account sync would not send it to: {:?} ⊄ {:?}",
                o.id,
                queued,
                sync
            );
            checked += 1;
            nonempty += usize::from(!sync.is_empty());
            guest_reached += usize::from(b.guests.iter().any(|g| sync.contains(g)));
            let scope_accounts =
                b.w.count("SELECT count(*) FROM scope_access WHERE scope = ?1", &[&o.scope as &dyn rusqlite::ToSql])
                    as usize;
            hidden += usize::from(sync.len() + 1 < scope_accounts);
        }
        // the SQL page path (digests) agrees with the per-op rule both sides now share, for a whole
        // replica and for one windowed at the middle message of the scope (SYNC §6.5)
        for scope in &b.scopes {
            let all = oplog::scope_after(&b.w.c, scope, 0, 100_000).unwrap();
            let sends: Vec<&Op> = all.iter().filter(|o| o.kind == "message.send").collect();
            let window = sends.get(sends.len() / 2).map(|o| o.received_at.or(o.occurred_at).unwrap_or(o.device_at));
            for a in &b.accounts {
                let mut expected = Digest::default();
                let mut windowed = Digest::default();
                for o in all.iter().filter(|o| chorus_server::access::read::op_visible_to(&b.w.c, a, o).unwrap()) {
                    expected.add(&o.id);
                    if !chorus_core::sync::outside_window(o, window) {
                        windowed.add(&o.id);
                    }
                }
                let has_scope = b.w.count(
                    "SELECT count(*) FROM scope_access WHERE scope = ?1 AND account_id = ?2",
                    &[scope as &dyn rusqlite::ToSql, a as &dyn rusqlite::ToSql],
                ) > 0;
                if has_scope {
                    assert_eq!(
                        chorus_server::access::read::visible_digest(&b.w.c, a, scope).unwrap(),
                        expected,
                        "seed {seed}: digest of {a} in {scope} disagrees with op_visible_to"
                    );
                    assert_eq!(
                        chorus_server::access::read::visible_digest_in(&b.w.c, a, scope, window).unwrap(),
                        windowed,
                        "seed {seed}: digest of {a} in {scope} windowed at {window:?} disagrees with op_visible_to"
                    );
                }
            }
        }
    }
    // the generator must actually exercise both outcomes
    assert!(checked > 300, "only {checked} ops checked");
    assert!(nonempty > 100, "only {nonempty} ops reached anyone");
    assert!(hidden > 50, "only {hidden} ops were hidden from someone");
    assert!(guest_worlds > 10 && guest_reached > 30, "guests: {guest_worlds} worlds, reached by {guest_reached} ops");
    assert_eq!(kept_threads, 60, "every world has a thread under its kept chat");
}

/// How many cold identity resolves (`chorus_server::access::identity::load`) one `activity::on_op` pays, and how
/// many notifications it queued.
fn fanout_cost(w: &World, o: &Op) -> (u64, usize) {
    let queued = |w: &World| w.count("SELECT count(*) FROM notification", &[]) as usize;
    let (before, n) = (chorus_server::access::identity::loads_on_this_thread(), queued(w));
    activity::on_op(&w.c, o, o.time()).unwrap();
    (chorus_server::access::identity::loads_on_this_thread() - before, queued(w) - n)
}

/// D3 r10 (r9 Opus 1): a fan-out pays at most one cold resolve per recipient, and none at all for
/// one in a shared space without a `chat_exclude:` row on the chain (the chain walk and one `pref`
/// read answer it exactly, `chorus_server::access::identity::chat_policy_after`), nor for one it does not notify. Every recipient rings, so the queue runs
/// for each of them: before, `queue` resolved each one a second time.
#[test]
fn on_op_resolves_at_most_once_per_recipient() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let others: Vec<String> = ["bob", "carol", "dave"].iter().map(|h| w.account("person", h)).collect();
    let mut accounts = vec![alice.clone()];
    accounts.extend(others.iter().cloned());
    let members: Vec<String> = accounts.iter().map(|a| w.member(a, "M")).collect();

    // a shared room and a thread under it: nobody has an exclusion, nobody resolves
    let space = w.space(&alice, "shared", "Shared");
    for a in &others {
        w.join(&alice, &space, a);
    }
    let room = w.channel(&alice, &space, "text", "room", json!({}));
    ring_all(&mut w, &accounts, &room);
    let o = try_say(&mut w, &alice, &space, &room, &members[0], json!({})).unwrap();
    assert_eq!(fanout_cost(&w, &o), (0, 3), "shared room, no exclusions: no resolve, three rings");
    let thread = try_thread(&mut w, &alice, &space, o.entity_id.as_deref().unwrap()).unwrap();
    ring_all(&mut w, &accounts, &thread);
    let o = try_say(&mut w, &alice, &space, &thread, &members[0], json!({})).unwrap();
    assert_eq!(fanout_cost(&w, &o), (0, 3), "thread in a shared room: no resolve");

    // an exclusion elsewhere changes nothing here (D3 merge, review finding 4b); one on this chain
    // makes that one recipient resolve once, the others still not at all
    let elsewhere = w.id();
    w.pref(&others[0], &format!("chat_exclude:{elsewhere}"), json!([members[1]]));
    let o = try_say(&mut w, &alice, &space, &room, &members[0], json!({})).unwrap();
    assert_eq!(fanout_cost(&w, &o), (0, 3), "one account with an exclusion elsewhere: no resolve");
    // one account with an exclusion on this chain: that recipient's first judgement pays one
    // resolve, and the same op judged again answers from the identity cache
    w.pref(&others[0], &format!("chat_exclude:{room}"), json!([members[1]]));
    let (o, loads, consulted) = say(&mut w, &alice, &space, &room, &members[0], json!({})).unwrap();
    assert_eq!((loads, consulted), (1, 0), "one account with an exclusion on this chain: one resolve");
    assert_eq!(fanout_cost(&w, &o), (0, 3), "the same op judged again costs no resolve");
    // a recipient that is not notified needs no policy (review finding 4a)
    w.pref(&others[0], &format!("notify_channel:{room}"), json!("mentions"));
    let (o, loads, consulted) = say(&mut w, &alice, &space, &room, &members[0], json!({})).unwrap();
    assert_eq!((loads, consulted), (0, 0), "the excluding account, not notified: no policy");
    assert_eq!(fanout_cost(&w, &o), (0, 2), "and none when judged again");

    // a DM: 4c answers its one recipient outright
    let dm = w.space(&alice, "dm", "dm");
    w.join(&alice, &dm, &others[1]);
    let general = w.channel(&alice, &dm, "text", "dm", json!({}));
    let (o, loads, consulted) = say(&mut w, &alice, &dm, &general, &members[0], json!({})).unwrap();
    assert_eq!((loads, consulted), (0, 0), "a DM with no listed member of ours: 4c, no resolve");
    assert_eq!(fanout_cost(&w, &o), (0, 1), "and it still notifies the one recipient");
    // a kept chat's recipient resolves once, then hits the cache
    let kept = w.private_channel(&others[1], &dm, "kept", &[&members[2]]);
    w.pref(&others[1], &format!("notify_member:{}", members[2]), json!({"dms": "always"}));
    let (o, loads, consulted) = say(&mut w, &alice, &dm, &kept, &members[0], json!({})).unwrap();
    // the recipient's purpose pool then asks the legacy fast path of the same warm identity
    // (R2a2): one cache hit, no second resolve
    assert_eq!((loads, consulted), (1, 1), "a kept chat's recipient resolves once");
    assert_eq!(fanout_cost(&w, &o), (0, 1), "and the cache answers the next judgement");
}

/// Every account's chat policy in every channel through `chorus_server::access::identity::chat_policy` (with its
/// shortcuts and the identity cache) and through the full resolve; they must be equal. Counts which
/// way each answer went: `(answered from the walk without consulting the identity cache, answered
/// by resolving, answered without the cache for an account that has `chat_exclude:` rows none of
/// them on the chain)`, and how many of the shortcut answers were a DM's 4c (`space.kind = 'dm'`).
fn compare_policies(b: &Built, seed: u64, stage: &str, counts: &mut (usize, usize, usize, usize)) {
    let at = common::identity::NOW + 1_000_000_000;
    let mut st = b.w.c.prepare("SELECT id FROM channel ORDER BY id").unwrap();
    let channels: Vec<String> = st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    for a in &b.accounts {
        for ch in &channels {
            chorus_server::access::identity::reset_cache_stats();
            let loads = chorus_server::access::identity::loads_on_this_thread();
            let fast = chorus_server::access::identity::policy(&b.w.c, a, ch, at).unwrap();
            let cold = chorus_server::access::identity::loads_on_this_thread() - loads;
            let s = chorus_server::access::identity::cache_stats();
            let consulted = s.hits + s.misses + s.warm_front_hits + s.bypasses > 0;
            let full = chorus_server::access::identity::resolved(&b.w.c, a, at, ch).unwrap();
            assert_eq!(fast, full, "seed {seed}, {stage}: {a} in {ch} ({cold} loads, {s:?})");
            if !consulted {
                counts.0 += 1;
                counts.2 += usize::from(
                    b.w.count(
                        "SELECT count(*) FROM pref WHERE account_id = ?1 AND key LIKE 'chat_exclude:%'",
                        &[a as &dyn rusqlite::ToSql],
                    ) > 0,
                );
                counts.3 += usize::from(
                    b.w.count(
                        "SELECT count(*) FROM channel c JOIN space s ON s.id = c.space_id
                          WHERE c.id = ?1 AND s.kind = 'dm'",
                        &[ch as &dyn rusqlite::ToSql],
                    ) > 0,
                );
            } else {
                counts.1 += 1;
            }
        }
    }
}

/// D3 r10 (r9 Opus 1): `chorus_server::access::identity::chat_policy`'s shortcut (a shared space, an account
/// without a `chat_exclude:` row on the chain: no load, no resolve) gives exactly the full stage 4 answer, for
/// every account and channel of the generated worlds (shared chains up to and past the cap, asides,
/// late joiners, a DM with a kept chat and a thread), then again with fronting members,
/// subsystems and exclusions (set and cleared), with exclusions on a thread chain against ones off
/// it (the D3 merge: only exclusions on the chain turn the shortcut off, review finding 4b), and
/// again as the chains break: an archived or deleted channel, an erased parent message, a
/// malformed list, a lost scope, a deleted space.
#[test]
fn the_chat_policy_shortcut_equals_the_full_resolve() {
    let mut counts = (0usize, 0usize, 0usize, 0usize);
    for seed in 1..=24u64 {
        let mut b = build(seed);
        let mut rng = Rng(seed.wrapping_mul(0x2545_f491_4f6c_dd1d) | 1);
        compare_policies(&b, seed, "as built", &mut counts);

        let channels = |w: &World| -> Vec<String> {
            let mut st = w.c.prepare("SELECT id FROM channel ORDER BY id").unwrap();
            st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
        };
        let all = channels(&b.w);
        // fronting members, subsystems and exclusions (a member who fronts is "here", so an
        // exclusion naming them hides the chat; one who doesn't only narrows its speakers)
        for i in 0..b.accounts.len() {
            let (a, m) = (b.accounts[i].clone(), b.members[i].clone());
            if rng.chance(60) {
                b.w.legacy_switch(&a, json!([World::entry("front", &m)]));
            }
            if rng.chance(40) {
                let (sub, group) = b.w.subsystem_named(&a, "Sub");
                b.w.group_member(&a, &group, &m);
                if rng.chance(50) {
                    b.w.legacy_switch(&a, json!([World::entry("front", &sub)]));
                }
            }
            if rng.chance(50) {
                let ch = all[rng.below(all.len() as u64) as usize].clone();
                b.w.pref(&a, &format!("chat_exclude:{ch}"), json!([m]));
            }
        }
        compare_policies(&b, seed, "with exclusions", &mut counts);
        // a cleared exclusion is still a row (the shortcut stays off for that account)
        if let Some(i) = (0..b.accounts.len()).find(|_| rng.chance(50)) {
            let a = b.accounts[i].clone();
            let ch = all[rng.below(all.len() as u64) as usize].clone();
            b.w.pref(&a, &format!("chat_exclude:{ch}"), json!(null));
        }
        compare_policies(&b, seed, "an exclusion cleared", &mut counts);
        // exclusions on a thread chain (the thread itself, or the channel its parent message is in)
        // against ones off it: each is on the chain for that thread and its descendants and off
        // it for every other channel
        let mut st =
            b.w.c
                .prepare(
                    "SELECT t.id, m.channel_id FROM channel t JOIN message m ON m.id = t.parent_message_id
                 WHERE t.kind = 'thread' ORDER BY t.id",
                )
                .unwrap();
        let threads: Vec<(String, String)> =
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap();
        drop(st);
        if !threads.is_empty() {
            for i in 0..b.accounts.len() {
                if rng.chance(60) {
                    let (thread, parent_channel) = threads[rng.below(threads.len() as u64) as usize].clone();
                    let on = if rng.chance(50) { thread } else { parent_channel };
                    b.w.pref(&b.accounts[i].clone(), &format!("chat_exclude:{on}"), json!([b.members[i].clone()]));
                }
            }
            compare_policies(&b, seed, "exclusions on a thread chain", &mut counts);
        }

        // break the chains, one way at a time (straight in the tables: a projection may hold
        // states the ops of today would refuse; each edit stands in for an op, so the space's
        // chats revision is bumped as the projector would have)
        let pick = |rng: &mut Rng| all[rng.below(all.len() as u64) as usize].clone();
        let ch = pick(&mut rng);
        b.w.c.execute("UPDATE channel SET archived_at = 1 WHERE id = ?1", [&ch]).unwrap();
        plant(&b.w);
        compare_policies(&b, seed, "a channel archived", &mut counts);
        let ch = pick(&mut rng);
        b.w.c.execute("UPDATE channel SET member_ids = '5' WHERE id = ?1", [&ch]).unwrap();
        plant(&b.w);
        compare_policies(&b, seed, "a malformed list", &mut counts);
        let parent: Option<String> =
            b.w.c
                .query_row(
                    "SELECT parent_message_id FROM channel WHERE kind = 'thread' ORDER BY id LIMIT 1 OFFSET ?1",
                    [rng.below(3) as i64],
                    |r| r.get(0),
                )
                .ok()
                .flatten();
        if let Some(parent) = parent {
            b.w.c.execute("DELETE FROM message WHERE id = ?1", [&parent]).unwrap();
            plant(&b.w);
            compare_policies(&b, seed, "a parent message erased", &mut counts);
        }
        let ch = pick(&mut rng);
        b.w.c.execute("UPDATE channel SET deleted_at = 1 WHERE id = ?1", [&ch]).unwrap();
        plant(&b.w);
        compare_policies(&b, seed, "a channel deleted", &mut counts);
        let a = b.accounts[1 + rng.below(b.accounts.len() as u64 - 1) as usize].clone();
        b.w.c.execute("DELETE FROM scope_access WHERE account_id = ?1 AND scope = ?2", [&a, &b.scopes[0]]).unwrap();
        compare_policies(&b, seed, "a scope lost", &mut counts);
        let scope = b.scopes[(seed % 2) as usize].clone();
        b.w.c.execute("UPDATE space SET deleted_at = 1 WHERE 'space:' || id = ?1", [&scope]).unwrap();
        compare_policies(&b, seed, "a space deleted", &mut counts);
    }
    // both ways must actually be taken, many times
    assert!(counts.0 > 2_000, "only {} answers took the shortcut", counts.0);
    assert!(counts.1 > 1_000, "only {} answers resolved", counts.1);
    // the D3 merge's narrowing (only exclusions on the chain count) is taken, many times
    assert!(counts.2 > 500, "only {} shortcut answers for accounts with exclusions elsewhere", counts.2);
    // and 4c answers a DM without one of our members listed on its chain
    assert!(counts.3 > 100, "only {} shortcut answers for a DM (4c)", counts.3);
}

/// How the answer is expected to be produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Taken {
    /// 4b/4c: answered from the walk, without consulting the identity cache at all. `loads` is the
    /// number of cold loads that answer is allowed to have paid (0 for a shortcut).
    Shortcut(u64),
    /// The cache path: exactly one consultation of the identity cache (a hit, a warm front
    /// re-resolve, a miss or a bypass).
    Cached,
}

/// One `chat_policy` answer beside the full resolve's, and what producing it cost. The identity
/// cache makes `loads` alone a poor witness (a hit loads nothing), so the cache's own counters say
/// which path answered.
fn policy_beside_resolve(w: &mut World, who: &str, channel: &str, want: Taken, why: &str) -> access::ChatPolicy {
    let at = w.at();
    let loads = chorus_server::access::identity::loads_on_this_thread();
    chorus_server::access::identity::reset_cache_stats();
    let fast = chorus_server::access::identity::policy(&w.c, who, channel, at).unwrap();
    let paid = chorus_server::access::identity::loads_on_this_thread() - loads;
    let stats = chorus_server::access::identity::cache_stats();
    let cache = stats.hits + stats.misses + stats.warm_front_hits + stats.bypasses;
    let full = chorus_server::access::identity::resolved(&w.c, who, at, channel).unwrap();
    assert_eq!(fast, full, "{why}: the shortcut changed the answer");
    match want {
        Taken::Shortcut(expected_loads) => {
            assert_eq!(cache, 0, "{why}: 4b/4c must not consult the identity cache (stats {stats:?})");
            assert_eq!(paid, expected_loads, "{why}: 4b/4c must not load");
        }
        Taken::Cached => assert_eq!(cache, 1, "{why}: the cache path must answer exactly once (stats {stats:?})"),
    }
    fast
}

/// A hand-written table edit stands in for an op the projector would have bumped a revision for
/// (ACCESS-0). Without it a `Chats` cache entry would answer from before the edit: only ops bump.
fn plant(w: &World) {
    w.c.execute("UPDATE space SET chats_seq = chats_seq + 1, chats_op_id = chats_op_id || 'x'", []).unwrap();
}

/// ACCESS.md §4.3 4c (slice 0), part of `the_chat_policy_shortcut_equals_the_full_resolve`'s
/// contract: a DM whose every hop is well formed and lists none of the account's members is the
/// same open/closed line the shared shortcut draws; every way of breaking that must fall back to
/// the resolve and still agree with it.
#[test]
fn the_dm_shortcut_is_exact() {
    use chorus_core::identity::access::Kept;
    use serde_json::json;
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let am = w.member(&alice, "A");
    let bm = w.member(&bob, "B");
    let gone = w.member(&alice, "Away");
    w.delete(&alice, &gone);
    let (dm, general) = common::identity::dm(&mut w, &alice, &bob);
    let kept = w.private_channel(&alice, &dm, "kept", &[am.as_str()]);
    let kept_gone = w.private_channel(&alice, &dm, "kept-gone", &[gone.as_str()]);

    // an ordinary DM: open, and answered without a load or a cache, for both sides
    for who in [&alice, &bob] {
        let answer = policy_beside_resolve(&mut w, who, &general, Taken::Shortcut(0), "an open DM");
        assert_eq!(answer.kept, Kept::Open, "an open DM keeps everyone");
    }
    // a D-098 list naming one of ours keeps the speaker limit: bob cannot shortcut either, because
    // the list names *alice's* member, not his
    let mine = policy_beside_resolve(&mut w, &alice, &kept, Taken::Cached, "a list naming our member");
    assert!(matches!(mine.kept, Kept::Members(_)), "the D-098 limit applies: {:?}", mine.kept);
    policy_beside_resolve(&mut w, &bob, &kept, Taken::Shortcut(0), "a list naming another account's member");
    // a deleted (and an archived) member of ours counts exactly like a live one
    policy_beside_resolve(&mut w, &alice, &kept_gone, Taken::Cached, "a list naming our deleted member");
    w.archive(&alice, &am);
    policy_beside_resolve(&mut w, &alice, &kept, Taken::Cached, "a list naming our archived member");
    w.op(&alice, "member.unarchive", &format!("account:{alice}"), &am, json!({}));
    w.op(&alice, "member.restore", &format!("account:{alice}"), &gone, json!({}));

    // a malformed list never shortcuts (UI11b: it is never an unrestricted list)
    for (raw, why) in [("null", "JSON null"), (r#""x""#, "a string"), (r#"["a", 5]"#, "a non-string item")] {
        w.c.execute("UPDATE channel SET member_ids = ?1 WHERE id = ?2", rusqlite::params![raw, general]).unwrap();
        plant(&w);
        policy_beside_resolve(&mut w, &bob, &general, Taken::Cached, why);
        w.c.execute("UPDATE channel SET member_ids = NULL WHERE id = ?1", [&general]).unwrap();
        plant(&w);
    }

    // an exclusion off the chain does not turn 4c off (the D3 merge's narrowing); one on the chain
    // does (D-264 hard DM exclusions)
    w.pref(&bob, &format!("chat_exclude:{general}"), json!([bm]));
    policy_beside_resolve(&mut w, &bob, &kept, Taken::Shortcut(0), "a chat_exclude off the chain");
    w.pref(&bob, &format!("chat_exclude:{kept}"), json!([bm]));
    policy_beside_resolve(&mut w, &bob, &kept, Taken::Cached, "a chat_exclude on the chain");

    // an internal space never shortcuts, and `space.kind = NULL` is internal, never a DM
    let home = common::identity::internal(&mut w, &alice);
    let own = w.private_channel(&alice, &home, "own", &[am.as_str()]);
    let plain = w.channel(&alice, &home, "text", "notes", json!({}));
    for ch in [&own, &plain] {
        policy_beside_resolve(&mut w, &alice, ch, Taken::Cached, "an internal space");
    }
    w.c.execute("UPDATE space SET kind = NULL WHERE id = ?1", [&home]).unwrap();
    plant(&w);
    for ch in [&own, &plain] {
        policy_beside_resolve(&mut w, &alice, ch, Taken::Cached, "a NULL space kind (internal)");
    }
}

/// ACCESS.md §6.6 R3-11, named: an exclusion on a DM's own chain keeps it away from 4c, and the
/// resolve it falls back to is the same answer the shortcut-eligible side gets everywhere else.
#[test]
fn reg_r3_4c_dm_with_exclusion_not_shortcut() {
    use chorus_core::identity::access::Kept;
    use serde_json::json;
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let bm = w.member(&bob, "B");
    let (_dm, general) = common::identity::dm(&mut w, &alice, &bob);
    // no member of bob's is listed, so the only thing that can keep 4c off is the exclusion
    let answer = policy_beside_resolve(&mut w, &bob, &general, Taken::Shortcut(0), "a DM with no exclusion");
    assert_eq!(answer.kept, Kept::Open, "no exclusion, no limit");
    w.pref(&bob, &format!("chat_exclude:{general}"), json!([bm]));
    let answer = policy_beside_resolve(&mut w, &bob, &general, Taken::Cached, "a DM with an exclusion on its chain");
    assert_eq!(answer.kept, Kept::Open, "the exclusion narrows speakers, not the kept set");
    assert!(
        matches!(answer.speakers, chorus_core::identity::access::Speakers::Except(_)),
        "the excluded member is the whole speaker rule: {:?}",
        answer.speakers
    );
    assert!(!answer.speakers.allows(Some(&bm)), "the excluded member cannot speak");
    assert!(answer.speakers.allows(Some(&alice)), "and everyone else can");
}

/// `activity::judge_every_recipient_on_this_thread` is a thread-local test switch with no production
/// caller. Held as a value, so a panic inside the judged `on_op` cannot leave every recipient being
/// judged for the rest of the run (a custom harness may reuse the thread).
struct JudgeEveryRecipient;

impl JudgeEveryRecipient {
    fn new(every: bool) -> Self {
        activity::judge_every_recipient_on_this_thread(every);
        Self
    }
}

impl Drop for JudgeEveryRecipient {
    fn drop(&mut self) {
        activity::judge_every_recipient_on_this_thread(false);
    }
}

/// D3 merge (review finding 4a): outside a DM, `activity::on_op` works out the chat policy only
/// for the accounts it would notify, because there the policy can only take an account out
/// (`Kept::Members` needs a DM space). Over the generated worlds, with about half the accounts
/// quiet (no ring preference, so only a mention reaches them) and most accounts excluding one of
/// their members on the shared space's root channels (so on its ops' chains, where an exclusion
/// costs a policy), every op queues exactly what it queued when every recipient was judged, and
/// skipping saves the work. The work is counted by the identity cache's consultations, not by cold
/// loads: since ACCESS-0 a repeated judgement is a cache hit, which costs no load either.
#[test]
fn judging_only_notified_recipients_queues_the_same() {
    let consultations = || {
        let s = chorus_server::access::identity::cache_stats();
        s.hits + s.misses + s.warm_front_hits + s.bypasses
    };
    let rows = |w: &World, o: &Op| -> BTreeSet<(String, String, String)> {
        let mut st =
            w.c.prepare("SELECT recipient_account_id, kind, payload FROM notification WHERE source_op_id = ?1")
                .unwrap();
        st.query_map([&o.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().collect::<Result<_, _>>().unwrap()
    };
    let (mut compared, mut queued, mut saved) = (0usize, 0usize, 0u64);
    for seed in 1..=24u64 {
        let mut b = build(seed);
        let mut rng = Rng(seed.wrapping_mul(0x5851_f42d_4c95_7f2d) | 1);
        let roots: Vec<String> = {
            let mut st =
                b.w.c
                    .prepare("SELECT id FROM channel WHERE kind <> 'thread' AND 'space:' || space_id = ?1 ORDER BY id")
                    .unwrap();
            st.query_map([&b.scopes[0]], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
        };
        for i in 0..b.accounts.len() {
            let a = b.accounts[i].clone();
            if rng.chance(50) {
                b.w.c.execute("DELETE FROM pref WHERE account_id = ?1 AND key LIKE 'notify_channel:%'", [&a]).unwrap();
            }
            if rng.chance(60) {
                for ch in &roots {
                    b.w.pref(&a, &format!("chat_exclude:{ch}"), json!([b.members[i].clone()]));
                }
            }
        }
        for o in &b.ops {
            let run = |every: bool| {
                b.w.c.execute("DELETE FROM notification WHERE source_op_id = ?1", [&o.id]).unwrap();
                let _judge = JudgeEveryRecipient::new(every);
                chorus_server::access::identity::reset_cache_stats();
                activity::on_op(&b.w.c, o, o.time()).unwrap();
                (rows(&b.w, o), consultations())
            };
            let (every, every_work) = run(true);
            let (notified, notified_work) = run(false);
            assert_eq!(
                notified, every,
                "seed {seed}: op {} queued differently when quiet recipients were skipped",
                o.id
            );
            assert!(notified_work <= every_work, "seed {seed}: op {} did more work", o.id);
            compared += 1;
            queued += notified.len();
            saved += every_work - notified_work;
        }
    }
    assert!(compared > 300, "only {compared} ops compared");
    assert!(queued > 300, "only {queued} notifications queued");
    assert!(saved > 100, "skipping quiet recipients saved only {saved} policies");
}
