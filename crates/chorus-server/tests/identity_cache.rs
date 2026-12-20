//! ACCESS-0 (D-448) invalidation proof: `identity_cache_equals_cold_resolve_after_every_op`.
//!
//! `docs/ACCESS.md` §4.3 and §6.6 R3-1: the identity cache may answer only with the answer a cold
//! load and resolve give, after every op kind that can change one, after a rebuild and a purge, and
//! across a `SAVEPOINT` that rolls back. The comparison is `chorus_server::access::identity::chat_policy` (shortcut,
//! then cache) against `chorus_server::access::identity::resolved` (always cold) for every account and every channel
//! of a small world that holds what each classification arm needs: a configured account with named
//! fronts and a legacy one, a shared space with a thread, an internal space, a DM with a kept chat,
//! a guest, an exclusion, `chat.hide_private`, `identity.*`, `state.*`, `member_subsystem:`,
//! joins/leaves, `channel.*` and a late parent message.
//!
//! Timed bounds (`at1 < front op < at2`) are asked in both orders for both kinds of account, and the
//! cache's own counters say which path answered: a config op must miss, a front op must re-resolve
//! from the cached config alone, and a historical question must bypass the LRU without filling it.

mod common;

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_core::{identity::access, op};
use chorus_server::access::identity::CacheStats;
use chorus_server::{config, db, fronts, ingest, project, purge};
use common::identity::{World, dm, internal};
use rusqlite::Connection;
use serde_json::json;

/// A time after every front op this test writes, so a question at it is the live one (`World`'s own
/// clock is `NOW + n * 1000`, far below this; the timed-bounds cases sit below it too).
const LIVE: i64 = common::identity::NOW + 1_950_000_000;

/// The closed answer [`access::ChatPolicy`] gives for an archived chain or a hidden chat.
const CLOSED: access::ChatPolicy =
    access::ChatPolicy { kept: access::Kept::Closed, speakers: access::Speakers::Closed };

fn session(account: &str) -> ingest::Session {
    ingest::Session {
        // a current device: this release's caps (R2a2's relation writes set `ident4`)
        caps: chorus_core::sync::ENABLED_CAPS_FOR_RELEASE.iter().map(|c| c.to_string()).collect(),
        account_id: account.into(),
        device_id: "phone".into(),
        sample: ClockSample { server_time: common::identity::NOW, mono: None, boot_id: None, offset_ms: 0 },
    }
}

/// An op built by hand, for the ids and times the test chooses.
fn op_of(kind: &str, scope: &str, entity: &str, payload: serde_json::Value, at: i64) -> Op {
    Op {
        id: new_id(at as u64, [0x51; 10]),
        kind: kind.into(),
        v: 1,
        scope: scope.into(),
        entity_id: Some(entity.into()),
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
    }
}

/// Every channel id in the world.
fn channels(w: &World) -> Vec<String> {
    let mut st = w.c.prepare("SELECT id FROM channel ORDER BY id").unwrap();
    st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

/// What one `chat_policy` answer paid.
#[derive(Clone, Copy, Debug, Default)]
struct Paid {
    loads: u64,
    stats: CacheStats,
}

impl Paid {
    /// How many times the identity cache ran: one is the only sensible number for an answer that
    /// was not a shortcut.
    fn cache(&self) -> u64 {
        self.stats.hits + self.stats.misses + self.stats.warm_front_hits + self.stats.bypasses
    }
}

/// One answer through the cache beside the cold resolve's, at `at`.
fn answer_at(w: &World, account: &str, channel: &str, at: i64, stage: &str) -> (access::ChatPolicy, Paid) {
    let loads = chorus_server::access::identity::loads_on_this_thread();
    chorus_server::access::identity::reset_cache_stats();
    let fast = chorus_server::access::identity::policy(&w.c, account, channel, at).unwrap();
    let paid = Paid {
        loads: chorus_server::access::identity::loads_on_this_thread() - loads,
        stats: chorus_server::access::identity::cache_stats(),
    };
    let full = chorus_server::access::identity::resolved(&w.c, account, at, channel).unwrap();
    assert_eq!(fast, full, "{stage}: {account} in {channel} at {at}");
    (fast, paid)
}

/// Every account's answer in every channel at [`LIVE`], through the cache and cold.
fn compare(w: &World, accounts: &[&str], stage: &str) {
    for a in accounts {
        for ch in &channels(w) {
            answer_at(w, a, ch, LIVE, stage);
        }
    }
}

/// One accepted op pushed as `who`, so a refused step fails loudly.
fn push(w: &mut World, who: &str, o: Op, at: i64) {
    let _ = accept(&w.c, who, o, at);
}

/// The same, on any connection: the write path's own connection, or a transaction a test holds.
fn accept(conn: &Connection, who: &str, o: Op, at: i64) -> Op {
    let kind = o.kind.clone();
    let (r, new) = ingest::accept(conn, &session(who), o, at, false).unwrap();
    assert!(r.error.is_none(), "{kind}: {:?}", r.error);
    new.expect("accepted").op
}

/// A named switch (`front.change`, action `switch`) at `at`, for the rollback rounds.
fn named_switch_op(account: &str, front: &str, entry: serde_json::Value, at: i64) -> Op {
    op_of("front.change", &format!("account:{account}"), front, json!({"action": "switch", "entries": [entry]}), at)
}

/// A `message.send` with a chosen entity id (so a thread can wait for it), through ingest; returns
/// the accepted op.
fn send_message(w: &mut World, who: &str, space: &str, channel: &str, member: &str, id: &str, at: i64) -> Op {
    let o = op_of(
        "message.send",
        &format!("space:{space}"),
        id,
        json!({"channel_id": channel, "authors": [member], "text": "late parent", "entities": []}),
        at,
    );
    let (r, new) = ingest::accept(&w.c, &session(who), o, at, false).unwrap();
    assert!(r.error.is_none(), "message.send: {:?}", r.error);
    new.expect("accepted").op
}

/// A hand-written table edit stands in for an op the projector would have bumped a revision for
/// (ACCESS-0): only ops bump, so a test that plants rows must bump them itself.
fn plant_chats(w: &World) {
    w.c.execute("UPDATE space SET chats_seq = chats_seq + 1, chats_op_id = chats_op_id || 'x'", []).unwrap();
}

/// ACCESS-0 (Opus r3 M1): one whole-batch rollback that leaves a cache fill at `(N+1, X)`, then a
/// committed op `b` at `N` and a retry of `x` that lands on `N+1` again — the second way a
/// rolled-back key can be reused, after a *different* prefix. `x` must not be answered from the
/// rolled-back batch's fill, whichever counter it (and `b`) bumps. Fills are made inside the
/// batch on purpose: the write path's speaker check and fan-out fill there.
fn rollback_then_retry(w: &mut World, who: &str, y: Op, x: Op, b: Op, accounts: &[&str], stage: &str) {
    let (y_at, x_at, b_at) = (y.device_at, x.device_at, b.device_at);
    let t = w.c.unchecked_transaction().unwrap();
    accept(&t, who, y, y_at);
    let seq = accept(&t, who, x.clone(), x_at).seq.expect("an accepted op has its seq");
    for a in accounts {
        for ch in &channels(w) {
            chorus_server::access::identity::policy(&t, a, ch, LIVE).unwrap();
        }
    }
    drop(t); // the whole batch never happened
    accept(&w.c, who, b, b_at);
    let again = accept(&w.c, who, x, x_at);
    assert_eq!(again.seq, Some(seq), "{stage}: the retry must reuse the rolled-back seq");
    compare(w, accounts, stage);
}

#[test]
fn identity_cache_equals_cold_resolve_after_every_op() {
    let mut w = World::new();
    w.enable_release_caps();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let carol = w.account("person", "carol");
    let am = w.member(&alice, "A");
    let am2 = w.member(&alice, "A2");
    let bm = w.member(&bob, "B");
    let bm2 = w.member(&bob, "B2");
    let _cm = w.member(&carol, "C");
    let acct = format!("account:{alice}");
    let accounts = [alice.as_str(), bob.as_str(), carol.as_str()];

    // a configured account: named fronts and layers, so stages 2–3 have work to cache
    for (i, layer) in ["front", "cocon", "quiet"].iter().enumerate() {
        w.layer(&alice, layer, &layer.to_uppercase(), 10 + i as i32);
    }
    w.define(
        &alice,
        &alice.clone(),
        json!({
            "name": "Body",
            "authorship_layers": ["front"],
            "purpose_layers": {"access": ["front", "cocon"], "chat_alerts": ["front"], "mentions": ["front"], "reading": ["front", "quiet"]}
        }),
    );
    w.named_switch(&alice, &alice.clone(), json!([World::named_entry_primary("front", &am)]));
    // a legacy account: the unconfigured `front`/`cocon` levels
    w.legacy_switch(&bob, json!([World::entry_primary("front", &bm)]));

    // a shared space with a thread, a DM with a general and a kept chat, an internal space
    let shared = w.space(&alice, "shared", "Shared");
    let shared_scope = format!("space:{shared}");
    w.join(&alice, &shared, &bob);
    let root = w.channel(&alice, &shared, "text", "root", json!({}));
    let side = w.channel(&alice, &shared, "text", "side", json!({}));
    let first = w.say(&alice, &shared, &root, &[am.as_str()], "first");
    let _thread = w.channel(&alice, &shared, "thread", "t", json!({"parent_message_id": first}));
    let (dm_space, general) = dm(&mut w, &alice, &bob);
    let dm_scope = format!("space:{dm_space}");
    let kept = w.private_channel(&alice, &dm_space, "kept", &[am.as_str()]);
    let home = internal(&mut w, &alice);
    let _own = w.private_channel(&alice, &home, "own", &[am.as_str()]);
    // carol is a guest: no membership, `view` on the root alone
    w.op(
        &alice,
        "channel.set_permission",
        &shared_scope,
        &root,
        json!({"target_type": "account", "target_id": carol, "allow": ["view"], "deny": []}),
    );

    // the cold answers, and every (account, channel) pair warmed
    compare(&w, &accounts, "as built");

    // a warm answer is an exact hit and loads nothing
    let (_, paid) = answer_at(&w, &alice, &kept, LIVE, "warm");
    assert_eq!(paid.loads, 0, "a warm answer loads nothing");
    assert_eq!((paid.stats.hits, paid.cache()), (1, 1), "and it is an exact hit: {paid:?}");

    // ── config ops: a cold resolve each, and the answers still agree ────────
    w.op(&alice, "member.set", &acct, &am2, json!({"name": "A2 renamed"}));
    compare(&w, &accounts, "member.set");
    w.archive(&alice, &am2);
    compare(&w, &accounts, "member.archive");
    w.delete(&alice, &am2);
    compare(&w, &accounts, "member.delete");
    w.op(&alice, "member.restore", &acct, &am2, json!({}));
    compare(&w, &accounts, "member.restore");

    let group = w.group(&alice, "Parts", "subsystem");
    w.group_member(&alice, &group, &am2);
    compare(&w, &accounts, "group.create and group.add_member");
    w.subsystem(&alice, &am, &group);
    compare(&w, &accounts, "member_subsystem: pref");

    let state = w.id();
    w.op(&alice, "state.create", &acct, &state, json!({"name": "Sleepy"}));
    compare(&w, &accounts, "state.create");
    w.op(&alice, "state.set", &acct, &state, json!({"name": "Very sleepy"}));
    compare(&w, &accounts, "state.set");
    w.op(&alice, "state.delete", &acct, &state, json!({}));
    compare(&w, &accounts, "state.delete");
    w.op(&alice, "state.restore", &acct, &state, json!({}));
    compare(&w, &accounts, "state.restore");

    w.pref(&bob, &format!("chat_exclude:{root}"), json!([bm]));
    compare(&w, &accounts, "chat_exclude: on the chain");
    w.pref(&bob, &format!("chat_exclude:{root}"), json!(null));
    compare(&w, &accounts, "chat_exclude: cleared");
    w.pref(&alice, "chat.hide_private", json!(false));
    compare(&w, &accounts, "chat.hide_private off");
    w.pref(&alice, "chat.hide_private", json!(true));
    compare(&w, &accounts, "chat.hide_private on");
    w.pref(&alice, "identity.fronting_layers", json!(["front", "cocon", "quiet"]));
    compare(&w, &accounts, "identity.fronting_layers");
    w.pref(&alice, "identity.limit", json!(4));
    compare(&w, &accounts, "identity.limit");
    // R2a2: relation types and rows are `Config` (the loader reads them), each write a revision
    let (dual, [v1, v2]) = chorus_core::identity::template_patches(&alice, "dual").unwrap();
    w.push(&alice, "reltype.set", &acct, &dual, v1).unwrap();
    w.push(&alice, "reltype.set", &acct, &dual, v2).unwrap();
    compare(&w, &accounts, "reltype.set (Dual)");
    let row = w.id();
    let peer = |m: &str| json!({"role": "peer", "kind": "member", "id": m});
    w.push(
        &alice,
        "relationship.set",
        &acct,
        &row,
        json!({"form": "v2", "type_id": dual, "ends": [peer(&am), peer(&am2)]}),
    )
    .unwrap();
    compare(&w, &accounts, "relationship.set (a Dual row)");
    w.push(&alice, "relationship.set", &acct, &row, json!({"see": "off"})).unwrap();
    compare(&w, &accounts, "relationship.set (an override)");
    w.push(&alice, "relationship.set", &acct, &row, json!({"see": "inherit"})).unwrap();
    compare(&w, &accounts, "relationship.set v3 (inherit)");
    w.push(&alice, "reltype.set", &acct, &dual, json!({"see": "off"})).unwrap();
    compare(&w, &accounts, "reltype.set (the type's effect)");
    w.push(&alice, "relationship.delete", &acct, &row, json!({})).unwrap();
    compare(&w, &accounts, "relationship.delete");
    // prefs that are not `Config` inputs touch nothing; the answers must still agree
    w.pref(&alice, &format!("chat_hidden:{root}"), json!(1));
    compare(&w, &accounts, "chat_hidden: (not a Config input)");
    w.pref(&alice, &format!("notify_member:{am}"), json!({"dms": "always"}));
    compare(&w, &accounts, "notify_member: (not a Config input)");

    // ── front ops: presence only, and the cached config answers ─────────────
    w.named_switch(
        &alice,
        &alice.clone(),
        json!([World::named_entry_primary("front", &am), World::named_entry("cocon", &am2)]),
    );
    // before anything warms the new presence key: the front change reuses the cached config
    let (_, paid) = answer_at(&w, &alice, &kept, LIVE, "warm presence");
    assert_eq!(paid.loads, 0, "a front change re-resolves from the cached config");
    assert_eq!(paid.stats.warm_front_hits, 1, "{paid:?}");
    assert_eq!(paid.stats.graph_reuses, 1, "and reuses its stage-3 graph (R2a1 r3): {paid:?}");
    compare(&w, &accounts, "front.change (named switch)");
    // a legacy account's `front.switch` takes the same warm path (Neon r2 finding 9)
    w.legacy_switch(&bob, json!([World::entry_primary("front", &bm2)]));
    let (_, paid) = answer_at(&w, &bob, &root, LIVE, "warm presence (legacy front.switch)");
    assert_eq!(paid.loads, 0, "a legacy front switch re-resolves from the cached config");
    assert_eq!(paid.stats.warm_front_hits, 1, "{paid:?}");
    assert_eq!(paid.stats.graph_reuses, 1, "{paid:?}");
    compare(&w, &accounts, "front.switch (legacy)");
    // `front.retract` and `front.unretract` are front ops too (the old probe missed the unretract)
    let switched = w.named_switch(&alice, &alice.clone(), json!([World::named_entry_primary("front", &am2)]));
    let target = w.id();
    let at = common::identity::NOW + 60_000_000;
    push(&mut w, &alice, op_of("front.retract", &acct, &target, json!({"target_op_id": switched.id}), at), at);
    compare(&w, &accounts, "front.retract");
    let flag = w.id();
    let at = common::identity::NOW + 61_000_000;
    push(&mut w, &alice, op_of("front.unretract", &acct, &flag, json!({"target_op_id": switched.id}), at), at);
    compare(&w, &accounts, "front.unretract");

    // ── channel ops: stage 4's lists ────────────────────────────────────────
    w.op(&alice, "channel.set", &shared_scope, &root, json!({"name": "Root renamed"}));
    compare(&w, &accounts, "channel.set");
    w.op(&alice, "channel.archive", &shared_scope, &side, json!({}));
    compare(&w, &accounts, "channel.archive");
    w.op(&alice, "channel.unarchive", &shared_scope, &side, json!({}));
    compare(&w, &accounts, "channel.unarchive");
    let new_channel = w.id();
    w.op(
        &alice,
        "channel.create",
        &shared_scope,
        &new_channel,
        json!({"space_id": shared, "kind": "text", "name": "new"}),
    );
    compare(&w, &accounts, "channel.create");
    w.op(
        &alice,
        "channel.set_permission",
        &shared_scope,
        &side,
        json!({"target_type": "account", "target_id": carol, "allow": ["view"], "deny": []}),
    );
    compare(&w, &accounts, "channel.set_permission");

    // a guest who joins and leaves the space
    w.join(&alice, &shared, &carol);
    compare(&w, &accounts, "space.join");
    w.op(&carol, "space.leave", &shared_scope, &shared, json!({"account_id": carol}));
    compare(&w, &accounts, "space.leave");

    // a DM member list edit moves the chat into the D-098 branch and out again
    w.op(&alice, "channel.set", &dm_scope, &kept, json!({"member_ids": [am, am2]}));
    compare(&w, &accounts, "channel.set member_ids");
    w.op(&alice, "channel.set", &dm_scope, &kept, json!({"member_ids": [am]}));
    compare(&w, &accounts, "channel.set member_ids back");

    // ── a late parent message fills a waiting thread ────────────────────────
    let late_parent = w.id();
    let late_thread = w.id();
    w.c.execute(
        "INSERT INTO channel(id, space_id, kind, name, parent_message_id, created_at)
         VALUES (?1, ?2, 'thread', 'late', ?3, 0)",
        rusqlite::params![late_thread, shared, late_parent],
    )
    .unwrap();
    plant_chats(&w);
    let (waiting, _) = answer_at(&w, &alice, &late_thread, LIVE, "a thread waiting for its parent");
    compare(&w, &accounts, "a thread waiting for its parent");
    let at = common::identity::NOW + 62_000_000;
    send_message(&mut w, &alice, &shared, &root, &am, &late_parent, at);
    compare(&w, &accounts, "the late parent arrives");
    let (filled, _) = answer_at(&w, &alice, &late_thread, LIVE, "the filled thread");
    assert_ne!(waiting, filled, "the late parent must change the thread's answer, not a stale chats cache");

    // ── a dry run whose SAVEPOINT rolls back ────────────────────────────────
    w.c.execute_batch("SAVEPOINT dry_run").unwrap();
    {
        let at = common::identity::NOW + 63_000_000;
        push(&mut w, &alice, op_of("member.set", &acct, &am2, json!({"name": "Dry run"}), at), at);
        // fill the cache from inside the savepoint: its key carries the dry run's own (seq, op_id)
        let (_, paid) = answer_at(&w, &alice, &kept, LIVE, "inside the dry run");
        assert_eq!(paid.stats.misses, 1, "{paid:?}");
    }
    w.c.execute_batch("ROLLBACK TO dry_run; RELEASE dry_run").unwrap();
    compare(&w, &accounts, "a rolled-back dry run");
    // the next real op bumps with its own (seq, op_id) and misses: no dry-run entry answers it
    w.op(&alice, "member.set", &acct, &am2, json!({"name": "Real"}));
    let (_, paid) = answer_at(&w, &alice, &kept, LIVE, "after the rollback");
    assert_eq!(paid.stats.misses, 1, "the next real op misses: {paid:?}");
    compare(&w, &accounts, "after the rollback");

    // ── a whole batch that rolls back, retried onto the rolled-back seqs ────
    // `op.seq` is a rowid without AUTOINCREMENT, so a rolled-back seq is handed out again; a
    // retry can put the same op id back at the same seq after a *different* prefix. Each round
    // rolls back a batch [Y, X] (X at N+1), commits `b` at N and retries X at N+1 again (Opus r3
    // M1). One round per counter the key carries: config, presence, chats.
    let at = w.at();
    let y = op_of("member.set", &acct, &am2, json!({"name": "Rolled back"}), at);
    let at = w.at();
    let x = op_of("pref.set", &acct, &w.id(), json!({"device": "", "key": "identity.limit", "value": 2}), at);
    let at = w.at();
    let b = op_of(
        "pref.set",
        &acct,
        &w.id(),
        json!({"device": "", "key": format!("chat_exclude:{root}"), "value": [am]}),
        at,
    );
    rollback_then_retry(&mut w, &alice, y, x, b, &accounts, "a batch rollback (config retry)");

    let at = w.at();
    let y = op_of("member.set", &acct, &am2, json!({"name": "Rolled back again"}), at);
    let at = w.at();
    let x = named_switch_op(&alice, &alice, World::named_entry_primary("front", &am), at);
    let at = w.at();
    let b = named_switch_op(&alice, &alice, World::named_entry_primary("front", &am2), at);
    rollback_then_retry(&mut w, &alice, y, x, b, &accounts, "a batch rollback (presence retry)");

    let at = w.at();
    let y = op_of("member.set", &acct, &am2, json!({"name": "Rolled back once more"}), at);
    let at = w.at();
    let x = op_of("channel.set", &shared_scope, &side, json!({"name": "Side renamed"}), at);
    let at = w.at();
    let b = op_of("channel.archive", &shared_scope, &side, json!({}), at);
    rollback_then_retry(&mut w, &alice, y, x, b, &accounts, "a batch rollback (chats retry)");
    // and the archive really did change an answer: the round above was not vacuous
    let (archived, _) = answer_at(&w, &alice, &side, LIVE, "the archived side");
    assert_eq!(archived, CLOSED, "an archived chat is closed");

    // ── NoCacheFillGuard: a synthetic dry run adds nothing ──────────────────
    w.op(&alice, "member.set", &acct, &am2, json!({"name": "Guarded"}));
    {
        let _guard = chorus_server::access::identity::NoCacheFillGuard::new();
        let (_, first) = answer_at(&w, &alice, &kept, LIVE, "under the guard");
        let (_, second) = answer_at(&w, &alice, &kept, LIVE, "under the guard again");
        assert_eq!((first.stats.misses, second.stats.misses), (1, 1), "the guard filled the cache: {second:?}");
    }
    let (_, third) = answer_at(&w, &alice, &kept, LIVE, "the guard dropped");
    assert_eq!(third.stats.misses, 1, "nothing was cached while the guard was up: {third:?}");
    compare(&w, &accounts, "the guard dropped");

    // ── timed bounds: `at1 < front op < at2`, both query orders ─────────────
    // bob's own exclusion on his DM's general chat keeps 4c off, so his answers take the cache path
    w.pref(&bob, &format!("chat_exclude:{general}"), json!([bm]));
    let tick = 400_000;
    let t_configured = common::identity::NOW + 1_900_000_000;
    let t_legacy = t_configured + tick;
    w.named_switch_at(&alice, &alice.clone(), json!([World::named_entry_primary("front", &am)]), t_configured);
    w.legacy_switch_at(&bob, json!([World::entry_primary("front", &bm2)]), t_legacy);
    for (who, channel, t) in [(&alice, &kept, t_configured), (&bob, &general, t_legacy)] {
        // future first, then past, then future again
        let (f_answer, future) = answer_at(&w, who, channel, t + tick / 2, "at2");
        assert_eq!(future.stats.bypasses, 0, "a live question is cached: {future:?}");
        let (p_answer, past) = answer_at(&w, who, channel, t - tick / 2, "at1");
        assert_eq!(
            (past.stats.bypasses, past.cache()),
            (1, 1),
            "a historical question bypasses ({who} in {channel} at {}): {future:?} / {p_answer:?} / {past:?} / live was {f_answer:?}",
            t - tick / 2
        );
        let (_, past_again) = answer_at(&w, who, channel, t - tick / 2, "at1 again");
        assert_eq!(past_again.stats.bypasses, 1, "and is answered cold again: {past_again:?}");
        // the other order: the past before any future answer
        let (_, past_first) = answer_at(&w, who, channel, t - tick / 4, "at1 first");
        assert_eq!(past_first.stats.bypasses, 1, "{past_first:?}");
        let (_, future_again) = answer_at(&w, who, channel, t + tick / 4, "at2 after");
        assert_eq!(future_again.cache(), 1, "{future_again:?}");
    }
    compare(&w, &accounts, "after the timed bounds");

    // ── hits inside ingest::accept ──────────────────────────────────────────
    compare(&w, &accounts, "warm for the fan-out");
    let at = LIVE;
    let loads = chorus_server::access::identity::loads_on_this_thread();
    chorus_server::access::identity::reset_cache_stats();
    let id = w.id();
    send_message(&mut w, &alice, &dm_space, &kept, &am, &id, at);
    assert_eq!(
        chorus_server::access::identity::loads_on_this_thread() - loads,
        0,
        "an accepted op loaded identity data"
    );
    assert!(
        chorus_server::access::identity::cache_stats().hits >= 1,
        "the write path's policy must come from the cache inside accept: {:?}",
        chorus_server::access::identity::cache_stats()
    );
    compare(&w, &accounts, "after an accepted message");

    // ── a rebuild starts the cache over ─────────────────────────────────────
    let before = db::generation(&w.c).unwrap();
    project::rebuild(&mut w.c).unwrap();
    assert_ne!(before, db::generation(&w.c).unwrap(), "a rebuild rotates the generation token");
    // the first question after it knows nothing: every entry is keyed on the old token
    let (_, paid) = answer_at(&w, &alice, &kept, LIVE, "after a rebuild");
    assert_eq!(paid.stats.misses, 1, "every entry is unreachable after a rebuild: {paid:?}");
    compare(&w, &accounts, "after a rebuild");

    // ── a purge rebuilds within its transaction, and rotates too ────────────
    let dir = common::http_test_dir("identity-cache-purge");
    std::fs::create_dir_all(&dir).unwrap();
    let mut cfg = config::Config::default();
    cfg.server.data_dir = dir.clone();
    let before = db::generation(&w.c).unwrap();
    if let Err(error) = purge::run(&cfg, &mut w.c, &purge::Target::Message(first.clone()), "ACCESS-0 test") {
        panic!("purge: {error:#}");
    }
    assert_ne!(before, db::generation(&w.c).unwrap(), "a purge rotates the generation token");
    compare(&w, &accounts, "after a purge");
    let _ = std::fs::remove_dir_all(dir);
}

/// ACCESS-0 (Neon r2 finding 3): `space.create` is an LWW upsert (`Action::Create`), so a second one
/// for an existing space with a higher clock changes `space.kind` while `project::write`'s
/// `ON CONFLICT(id) DO UPDATE` preserves the row's `(chats_seq, chats_op_id)`. `Chats` stores the
/// space kind into every chat and stage 4 answers from it, so the op must bump the space's chats
/// revision exactly as a `channel.*` op does — otherwise a DM's D-098 limit (`Kept::Members`,
/// `Speakers::Members`) is answered from the stale `internal` reading (`Kept::Open`).
#[test]
fn space_create_updating_kind_invalidates_chats_and_answers() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let am1 = w.member(&alice, "A1");
    let _am2 = w.member(&alice, "A2");
    let home = internal(&mut w, &alice);
    let ch = w.private_channel(&alice, &home, "kept", &[am1.as_str()]);

    let (as_internal, _) = answer_at(&w, &alice, &ch, LIVE, "as internal");
    assert_eq!(
        as_internal,
        access::ChatPolicy { kept: access::Kept::Open, speakers: access::Speakers::Open },
        "an internal space has no D-098 speaker limit"
    );

    // a second, higher-clock space.create for the same id: only its kind changes
    w.op(&alice, "space.create", &format!("space:{home}"), &home, json!({"kind": "dm", "name": "Home"}));

    let (as_dm, paid) = answer_at(&w, &alice, &ch, LIVE, "after the kind change");
    assert_ne!(as_dm, as_internal, "the space's kind change must change the answer ({paid:?})");
    match &as_dm.kept {
        access::Kept::Members(ids) => assert_eq!(ids.as_slice(), std::slice::from_ref(&am1), "{as_dm:?}"),
        other => panic!("a DM's D-098 list must limit the kept set, got {other:?} ({paid:?})"),
    }
    match &as_dm.speakers {
        access::Speakers::Members(ids) => assert_eq!(ids.as_slice(), std::slice::from_ref(&am1), "{as_dm:?}"),
        other => panic!("a DM's D-098 list must limit the speakers, got {other:?} ({paid:?})"),
    }
}

/// Neon r2 finding 1: `identity_load`'s contract is read-only (`docs/ACCESS.md` §4.3, D-448: Slice 1b
/// runs every read surface on a `Db::read()` handle, `PRAGMA query_only = ON`), so neither
/// `chat_policy` nor `load` may reach `fronts::current`'s repair, which DELETEs and INSERTs the named
/// front tables. Two states exercise the repair path: a missing `front_system_cache` row for an
/// account whose front ops are intact, and an account whose only named-front op was purged (its
/// payload is opaque, so `any_named` is false and no cache row can ever be built, yet
/// `has_named_ops` stays true forever).
#[test]
fn chat_policy_and_load_never_write_under_query_only() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let am = w.member(&alice, "A");
    let acct = format!("account:{alice}");
    let (dm_space, _general) = dm(&mut w, &alice, &bob);
    // a D-098 chat: its list names one of alice's members, so 4c never shortcuts it
    let kept = w.private_channel(&alice, &dm_space, "kept", &[am.as_str()]);
    // one named-front op, and nothing else named: after a purge `any_named` is false and no cache
    // row can ever be built again, while `has_named_ops` stays true
    let define = w.op(&alice, "front.define", &acct, &alice.clone(), json!({"name": "Body"}));
    // the ordinary case first (Opus r3 N2): a current cache row answers the same through both reads
    assert_eq!(
        fronts::current_readonly(&w.c, &alice).unwrap(),
        fronts::current(&w.c, &alice).unwrap(),
        "an ordinary account"
    );

    let expected = chorus_server::access::identity::resolved(&w.c, &alice, LIVE, &kept).unwrap();

    // (a) a stale/missing cache row: the repair would rebuild it from the log
    w.c.execute("DELETE FROM front_system_cache WHERE account_id = ?1", [&alice]).unwrap();
    assert_reads_without_writing(&w.c, &alice, &kept, &expected, "missing front_system_cache");

    // (b) the only named-front op purged: `has_named_ops` is still true, `any_named` is false, so a
    // repair clears the account on every call and can never cache a row again
    let dir = common::http_test_dir("identity-cache-query-only");
    std::fs::create_dir_all(&dir).unwrap();
    let mut cfg = config::Config::default();
    cfg.server.data_dir = dir.clone();
    if let Err(error) = purge::run(&cfg, &mut w.c, &purge::Target::Op(define.id.clone()), "ACCESS-0 r2 test") {
        panic!("purge: {error:#}");
    }
    let purged: i64 =
        w.c.query_row("SELECT count(*) FROM front_system_cache WHERE account_id = ?1", [&alice], |r| r.get(0)).unwrap();
    assert_eq!(purged, 0, "a purged named front leaves no cache row");
    let named: i64 =
        w.c.query_row(
            "SELECT count(*) FROM op WHERE id = ?1 AND kind = 'front.define' AND status = 'applied'",
            [&define.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(named, 1, "the op keeps its kind and status, so `has_named_ops` stays true");
    let expected = chorus_server::access::identity::resolved(&w.c, &alice, LIVE, &kept).unwrap();
    assert_reads_without_writing(&w.c, &alice, &kept, &expected, "purged front.define");
    let _ = std::fs::remove_dir_all(dir);
}

/// Both read surfaces on a connection that refuses writes, compared with the cold resolve. Then the
/// same two states on a writable connection: `fronts::current_readonly` must equal `fronts::current`,
/// which is the repairing read and the one every other caller uses (Opus, ACCESS-0 r3 finding N2 —
/// comparing the read-only fold with itself proved only that it writes nothing).
fn assert_reads_without_writing(
    conn: &Connection,
    account: &str,
    channel: &str,
    expected: &access::ChatPolicy,
    stage: &str,
) {
    conn.execute_batch("PRAGMA query_only = ON").unwrap();
    let fast = chorus_server::access::identity::policy(conn, account, channel, LIVE);
    let loaded = chorus_server::access::identity::load(conn, account, LIVE);
    let loaded = match loaded {
        Ok(loaded) => {
            let moment = chorus_core::identity::Moment { at: LIVE, presence: &loaded.presence, reader: None };
            let resolution = chorus_core::identity::resolve(&loaded.config, &moment);
            access::server_chat_policy(&loaded.config, resolution.counted.value(), &loaded.chats, channel)
        }
        Err(error) => {
            conn.execute_batch("PRAGMA query_only = OFF").unwrap();
            panic!("{stage}: load wrote on a read handle: {error:#}");
        }
    };
    conn.execute_batch("PRAGMA query_only = OFF").unwrap();
    match fast {
        Ok(fast) => assert_eq!(&fast, expected, "{stage}: chat_policy agrees with the cold resolve"),
        Err(error) => panic!("{stage}: chat_policy wrote on a read handle: {error:#}"),
    }
    assert_eq!(&loaded, expected, "{stage}: load agrees with the cold resolve");

    // N2: on a writable connection the read-only fold is what `current` itself answers, in both the
    // missing-cache-row and the purged-`front.define` state (where the repair can never build a row)
    let readonly = fronts::current_readonly(conn, account).unwrap();
    let repairing = fronts::current(conn, account).unwrap();
    assert_eq!(readonly, repairing, "{stage}: current_readonly answers what fronts::current answers");
}

/// Neon r2 finding 5: before `db::migrate` wrote `server_meta.generation` inside the final migration's
/// transaction, a crash between that commit and the token write left a v35 database with no
/// `'generation'` row. `IDENTITY_ROW` then returns no row at all, `identity_row()` fell back to
/// `("", 0, "", 0, "")` — silently discarding `identity_cache`'s real counters — and every later op
/// kept hitting the same stale entry. With no generation token the cache must fail closed: bypass
/// every LRU and answer from the cold resolve.
#[test]
fn missing_generation_fails_closed_instead_of_collapsing_counters() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let am = w.member(&alice, "A");
    let (dm_space, _general) = dm(&mut w, &alice, &bob);
    let kept = w.private_channel(&alice, &dm_space, "kept", &[am.as_str()]);

    w.c.execute("DELETE FROM server_meta WHERE key = 'generation'", []).unwrap();
    let (warm, _) = answer_at(&w, &alice, &kept, LIVE, "without a generation token");

    // an identity pref: the projector bumps `identity_cache`, but a collapsed key never sees it
    w.pref(&alice, &format!("chat_exclude:{kept}"), json!([am]));
    let (after, paid) = answer_at(&w, &alice, &kept, LIVE, "after a config op without a generation");
    assert_ne!(warm, after, "the exclusion must change the answer ({paid:?})");
}

/// D-448: two databases never share a generation token, so two in-memory worlds (and a rolled-back
/// test) can never answer from each other's entries. The token is random, not a counter.
#[test]
fn a_second_world_starts_from_a_different_generation() {
    let a = World::new();
    let b = World::new();
    assert_ne!(db::generation(&a.c).unwrap(), db::generation(&b.c).unwrap());
    assert_eq!(db::generation(&a.c).unwrap().len(), 32);
    let _ = op::CATALOGUE.len();
}

/// ACCESS-0 (Opus r3 finding N1): the `Chats` entry's key is `(generation, space, seq, op_id)`, with
/// no account, so it is exact only because the readability gate runs first. The type system now
/// enforces that (`chats_for` wants a `ReadableSpace`); this pins the behaviour it protects: an
/// account that may not read the space is closed and warms nothing, so the next account that reads
/// the space still gets the space's real chat list rather than the stranger's empty one.
#[test]
fn an_unreadable_space_does_not_answer_from_or_fill_a_readable_accounts_chats() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let carol = w.account("person", "carol");
    let bm = w.member(&bob, "B");
    let shared = w.space(&alice, "shared", "Shared");
    w.join(&alice, &shared, &bob);
    let root = w.channel(&alice, &shared, "text", "root", json!({}));
    // bob's exclusion on the chain keeps the 4b shortcut off: his answers read the space's `Chats`
    w.pref(&bob, &format!("chat_exclude:{root}"), json!([bm]));
    let (member, _) = answer_at(&w, &bob, &root, LIVE, "the member reads the space");
    assert_ne!(member, CLOSED, "a member reads the space");

    // carol is in neither the space nor its scope: the gate closes her before any chats are read
    let (stranger, paid) = answer_at(&w, &carol, &root, LIVE, "a stranger");
    assert_eq!(stranger, CLOSED, "a space outside the account's scope is closed ({paid:?})");
    assert_eq!(paid.loads, 0, "an unreadable space is answered from the gate, not a load");

    // bob re-resolves with the same chats revision (a config-only op): his answer must still be the
    // space's own chats, not an empty list a stranger's read left under the shared key
    w.pref(&bob, "chat.hide_private", json!(false));
    let (again, paid) = answer_at(&w, &bob, &root, LIVE, "the member reads it again");
    assert_eq!(again, member, "the stranger's answer did not replace the space's chats");
    assert_eq!(paid.stats.hits, 0, "the config op made the identity entry miss: {paid:?}");
}

/// ACCESS-0 (Opus r3 M1, blocks merge): `op.seq` is `INTEGER PRIMARY KEY` without AUTOINCREMENT
/// (`0001_init.sql`), so SQLite hands a rolled-back seq out again. `(seq, op_id)` therefore does
/// **not** name one history: a batch that filled its caches at `(N+1, X)` and rolled back can see the
/// same `(N+1, X)` arrive again after a *different* committed prefix (device B landed at `N`), and
/// before the fix the stale entry answered it — a stale D-098 kept set and D-264 speaker list, held
/// until the next config op, an eviction or a restart (D-448's exactness promise).
///
/// The fix chains each revision id (`rev = H(prev_rev ‖ digest(op as stored))`), so a key names the
/// whole bump history: the same `(seq, op_id)` after another prefix is a different revision and misses.
#[test]
fn batch_rollback_then_reordered_retry_cannot_reuse_a_key() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let am = w.member(&alice, "A");
    let am2 = w.member(&alice, "A2");
    let acct = format!("account:{alice}");
    // alice's DM chat `kept` lists her own member `am`: the D-098 kept set and speaker list
    let (dm_space, _general) = dm(&mut w, &alice, &bob);
    let kept = w.private_channel(&alice, &dm_space, "kept", &[am.as_str()]);
    let baseline = chorus_server::access::identity::resolved(&w.c, &alice, LIVE, &kept).unwrap();

    // the ids and times first: the transaction below borrows `w.c`
    let y_at = w.at();
    let y = op_of("member.set", &acct, &am2, json!({"name": "Rolled back"}), y_at);
    let x_at = w.at();
    let x = op_of("pref.set", &acct, &w.id(), json!({"device": "", "key": "identity.limit", "value": 2}), x_at);

    let t = w.c.unchecked_transaction().unwrap();
    accept(&t, &alice, y, y_at);
    let seq = accept(&t, &alice, x.clone(), x_at).seq.expect("an accepted op has its seq");
    // the speaker check of a message in `kept` reads the policy: warm it inside the batch
    chorus_server::access::identity::reset_cache_stats();
    let inside = chorus_server::access::identity::policy(&t, &alice, &kept, LIVE).unwrap();
    assert_eq!(inside, chorus_server::access::identity::resolved(&t, &alice, LIVE, &kept).unwrap(), "inside the batch");
    assert_eq!(chorus_server::access::identity::cache_stats().misses, 1, "the batch fills the cache at its own key");
    drop(t); // rollback: nothing in the batch happened

    // device B commits a `chat_exclude:` at the seq the rolled-back `Y` held ...
    w.pref(&alice, &format!("chat_exclude:{kept}"), json!([am]));
    // ... so the retry of `X` lands at the same `(seq, op_id)` as the rolled-back fill
    let again = accept(&w.c, &alice, x, x_at);
    assert_eq!(again.seq, Some(seq), "the retry reuses the rolled-back seq");

    chorus_server::access::identity::reset_cache_stats();
    let fast = chorus_server::access::identity::policy(&w.c, &alice, &kept, LIVE).unwrap();
    let paid = chorus_server::access::identity::cache_stats();
    let cold = chorus_server::access::identity::resolved(&w.c, &alice, LIVE, &kept).unwrap();
    assert_eq!(fast, cold, "the retry must not be answered from the rolled-back batch: {paid:?}");
    assert_eq!((paid.hits, paid.misses), (0, 1), "the retry's key is a different history: {paid:?}");
    assert_ne!(cold, baseline, "the committed exclusion changes the answer, so the test is not vacuous");
}

/// ACCESS-0 (Opus r4 M1′): the chained revision names the op **as stored**, not its id. A phone whose
/// wall clock runs 1 s fast has the server store `min(device_at, received_at)`, so an op resent 3 s
/// after a rolled-back batch lands with the same id at a different `occurred_at` — and the presence
/// revision must differ with it. Before the fix the retry reused `H(prefix ‖ op_id)` and the batch's
/// fill answered a question between the two stamps as if the switch had already happened.
#[test]
fn a_retry_restamped_by_the_server_cannot_reuse_a_presence_key() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let am = w.member(&alice, "A");
    let am2 = w.member(&alice, "A2");
    let acct = format!("account:{alice}");
    let (dm_space, _general) = dm(&mut w, &alice, &bob);
    // a chat `am` sees and `am2` does not: which member is fronting decides its answer
    let kept = w.private_channel(&alice, &dm_space, "kept", &[am.as_str()]);
    // alice's legacy `front_interval` presence: a switch is halved at the op's own time, so a
    // question between two stored times is a different presence
    let base_at = w.at();
    w.legacy_switch_at(&alice, json!([World::entry_primary("front", &am2)]), base_at);
    // D-264: an excluded member who is here hides the chat, so this chat's answer follows the front
    w.pref(&alice, &format!("chat_exclude:{kept}"), json!([am]));

    // the phone's clock runs 1 s fast: the server stores `min(device_at, received_at)`
    let d = w.at();
    let fast_clock = d + 1000;
    let f = op_of("front.switch", &acct, &alice, json!({"entries": [World::entry_primary("front", &am)]}), fast_clock);
    let t = w.c.unchecked_transaction().unwrap();
    let first = accept(&t, &alice, f.clone(), d);
    assert_eq!(first.occurred_at, Some(d), "the first attempt is stored at the receive time");
    // the message in the batch reads the presence: the fill lands at this key
    chorus_server::access::identity::reset_cache_stats();
    let filled = chorus_server::access::identity::policy(&t, &alice, &kept, LIVE).unwrap();
    assert_eq!(filled, chorus_server::access::identity::resolved(&t, &alice, LIVE, &kept).unwrap(), "inside the batch");
    assert_eq!(filled, CLOSED, "with `am` here and excluded, the chat is hidden");
    assert!(chorus_server::access::identity::cache_stats().misses >= 1, "the batch fills the cache at its own key");
    drop(t); // the whole batch never happened

    // 3 s later the same op is resent: the same id is stored 1 s after the first stamp
    let again = accept(&w.c, &alice, f, d + 3000);
    assert_eq!(again.occurred_at, Some(fast_clock), "the retry is stored at `device_at`, 3 s later");
    assert_eq!(again.id, first.id, "the retry is the same client op: only the stored row differs");

    // a question between the two stamps: the retry says `am2` was still fronting then
    let between = d + 500;
    chorus_server::access::identity::reset_cache_stats();
    let fast = chorus_server::access::identity::policy(&w.c, &alice, &kept, between).unwrap();
    let paid = chorus_server::access::identity::cache_stats();
    let cold = chorus_server::access::identity::resolved(&w.c, &alice, between, &kept).unwrap();
    assert_eq!(fast, cold, "the retry must not be answered from the rolled-back batch: {paid:?}");
    assert_eq!(paid.hits, 0, "the retry's stored row is a different revision, so nothing hits: {paid:?}");
    assert!(paid.misses + paid.bypasses >= 1, "the question was answered through the cache path: {paid:?}");

    chorus_server::access::identity::reset_cache_stats();
    let live = chorus_server::access::identity::policy(&w.c, &alice, &kept, LIVE).unwrap();
    assert_eq!(live, chorus_server::access::identity::resolved(&w.c, &alice, LIVE, &kept).unwrap());
    assert_ne!(cold, live, "the switch really changes the answer, so the test is not vacuous");
}

/// ACCESS-0 (Opus r4 M1′), the other way in: an outbox that coalesces an edit before resending sends
/// the same id with a changed payload. The two stored rows differ, so the config revision must too.
#[test]
fn a_retry_with_a_changed_payload_cannot_reuse_a_config_key() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let am = w.member(&alice, "A");
    let acct = format!("account:{alice}");
    let (dm_space, _general) = dm(&mut w, &alice, &bob);
    // `am` fronting keeps the listed chat open, so the exclusion below is what closes it
    let kept = w.private_channel(&alice, &dm_space, "kept", &[am.as_str()]);
    let front_at = w.at();
    w.named_switch_at(&alice, &alice.clone(), json!([World::named_entry_primary("front", &am)]), front_at);
    let exclude = format!("chat_exclude:{kept}");

    let pref_at = w.at();
    let queued = op_of("pref.set", &acct, &w.id(), json!({"device": "", "key": exclude, "value": [am]}), pref_at);
    let t = w.c.unchecked_transaction().unwrap();
    accept(&t, &alice, queued.clone(), pref_at);
    chorus_server::access::identity::reset_cache_stats();
    let inside = chorus_server::access::identity::policy(&t, &alice, &kept, LIVE).unwrap();
    assert_eq!(inside, chorus_server::access::identity::resolved(&t, &alice, LIVE, &kept).unwrap(), "inside the batch");
    assert!(chorus_server::access::identity::cache_stats().misses >= 1, "the batch fills the cache at its own key");
    drop(t); // the batch never happened

    // the outbox coalesced the edit: the same id goes out with another value
    let mut edited = queued;
    edited.payload = json!({"device": "", "key": exclude, "value": []});
    let stored = accept(&w.c, &alice, edited, pref_at);
    assert_eq!(stored.payload.get("value"), Some(&json!([])), "the edit is the stored row");

    chorus_server::access::identity::reset_cache_stats();
    let fast = chorus_server::access::identity::policy(&w.c, &alice, &kept, LIVE).unwrap();
    let paid = chorus_server::access::identity::cache_stats();
    let cold = chorus_server::access::identity::resolved(&w.c, &alice, LIVE, &kept).unwrap();
    assert_eq!(fast, cold, "the edited op must not be answered from the rolled-back fill: {paid:?}");
    assert!(paid.misses >= 1, "the edited payload is a different revision: {paid:?}");
    assert_ne!(cold, inside, "the exclusion really changes the answer, so the test is not vacuous");
}
