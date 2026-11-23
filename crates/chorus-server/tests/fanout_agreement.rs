//! Notification fan-out and sync answer "can this account see this op" the same way (D-443,
//! NOTIFICATIONS §5: a follower must never learn more, or earlier, through notifications than
//! through sync).
//!
//! Over generated worlds — thread chains up to and past the D-442 cap (32 and 33 deep), private
//! asides at random ancestor hops, accounts that join part-way through with `history` denied
//! (D-133), `view` denied on the root, and kept chats (D-098) — every message op's fan-out
//! recipient set (`activity::recipients`) must equal the set of accounts sync would send it to
//! (`visibility::op_visible_to` over the scope's accounts), the notifications queued must stay
//! inside that set, and each account's batched digest (the SQL page path) must equal the digest
//! of the ops `op_visible_to` lets it receive.

mod common;

use std::collections::BTreeSet;

use chorus_core::hlc::Hlc;
use chorus_core::op::Op;
use chorus_core::sync::Digest;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::{activity, ingest, oplog, visibility};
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
    };
    let s = ingest::Session {
        account_id: who.into(),
        device_id: "phone".into(),
        sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
    };
    let (r, new) = ingest::accept(&w.c, &s, o, at, false).unwrap();
    if r.error.is_some() {
        return None;
    }
    new.map(|n| n.op)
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
    };
    let s = ingest::Session {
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
        .filter(|a| visibility::op_visible_to(&w.c, a, o).unwrap())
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
    for ch in [&kept, &general] {
        for (a, m) in [(&alice, &members[0]), (&others[0], &members[1])] {
            if let Some(o) = try_say(&mut w, a, &dm, ch, m, json!({})) {
                ops.push(o);
            }
        }
    }
    if let Some(parent) = ops.last().and_then(|o| o.entity_id.clone())
        && let Some(t) = try_thread(&mut w, &alice, &dm, &parent)
        && {
            ring_all(&mut w, &accounts, &t);
            true
        }
        && let Some(o) = try_say(&mut w, &alice, &dm, &t, &members[0], json!({}))
    {
        ops.push(o);
    }

    Built { w, scopes: vec![scope, format!("space:{dm}")], ops, accounts }
}

#[test]
fn fanout_recipients_equal_sync_recipients_over_generated_worlds() {
    let mut checked = 0usize;
    let mut nonempty = 0usize;
    let mut hidden = 0usize;
    for seed in 1..=60u64 {
        let b = build(seed);
        for o in &b.ops {
            let fan: BTreeSet<String> = activity::recipients(&b.w.c, o).unwrap().into_iter().collect();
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
            let scope_accounts =
                b.w.count("SELECT count(*) FROM scope_access WHERE scope = ?1", &[&o.scope as &dyn rusqlite::ToSql])
                    as usize;
            hidden += usize::from(sync.len() + 1 < scope_accounts);
        }
        // the SQL page path (digests) agrees with the per-op rule both sides now share
        for scope in &b.scopes {
            let all = oplog::scope_after(&b.w.c, scope, 0, 100_000).unwrap();
            for a in &b.accounts {
                let mut expected = Digest::default();
                for o in all.iter().filter(|o| visibility::op_visible_to(&b.w.c, a, o).unwrap()) {
                    expected.add(&o.id);
                }
                let has_scope = b.w.count(
                    "SELECT count(*) FROM scope_access WHERE scope = ?1 AND account_id = ?2",
                    &[scope as &dyn rusqlite::ToSql, a as &dyn rusqlite::ToSql],
                ) > 0;
                if has_scope {
                    assert_eq!(
                        visibility::visible_digest(&b.w.c, a, scope).unwrap(),
                        expected,
                        "seed {seed}: digest of {a} in {scope} disagrees with op_visible_to"
                    );
                }
            }
        }
    }
    // the generator must actually exercise both outcomes
    assert!(checked > 300, "only {checked} ops checked");
    assert!(nonempty > 100, "only {nonempty} ops reached anyone");
    assert!(hidden > 50, "only {hidden} ops were hidden from someone");
}
