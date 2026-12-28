//! Server budgets (SPEC.md §9): op ingestion ≥ 2 000 ops/s sustained, and rebuilding every
//! projection from a 1M-op log ≤ 60 s. Ignored by default (release build, a file-backed database,
//! minutes of work):
//!
//! `cargo test --release -p chorus-server --test perf -- --ignored --nocapture`
//!
//! `CHORUS_PERF_OPS` sets the log size (default 1 000 000), `CHORUS_PERF_DIR` where the database
//! goes (default: the system temp directory). To time rebuilds without ingesting every time, set
//! `CHORUS_PERF_DB=<file>`: the first run keeps a copy of the ingested database there, later runs
//! start from that copy and only rebuild.

use crate::common;

use std::time::Instant;

// the server binary's allocator (main.rs), so the budgets measure what runs
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::{db, ingest, project};
use serde_json::{Value, json};

const T0: i64 = 1_790_000_000_000;
/// Time between ops: 30 s, so the 3 % switches come ~90 a day (a heavy switcher; 1M ops ≈ a year).
const STEP: i64 = 30_000;

fn op(n: u64, kind: &str, scope: &str, entity: Option<String>, payload: Value) -> Op {
    let at = T0 + n as i64 * STEP;
    let mut r = [0u8; 10];
    r[..8].copy_from_slice(&n.to_be_bytes());
    Op {
        id: new_id(at as u64, r),
        kind: kind.into(),
        v: 1,
        scope: scope.into(),
        entity_id: entity,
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

/// A plausible busy system: 20 members, 8 channels; mostly messages, with the switches, reads,
/// reactions, edits and member changes that come with them.
fn history(total: u64, acct: &str, space: &str) -> Vec<Op> {
    let acct_scope = format!("account:{acct}");
    let space_scope = format!("space:{space}");
    let mut ops = Vec::with_capacity(total as usize);
    let members: Vec<String> = (0..20u64).map(|i| new_id(T0 as u64, [i as u8 + 1; 10])).collect();
    let channels: Vec<String> = (0..8u64).map(|i| new_id(T0 as u64, [i as u8 + 100; 10])).collect();
    let mut n = 0u64;
    let mut next = || {
        n += 1;
        n
    };
    ops.push(op(next(), "space.create", &space_scope, Some(space.into()), json!({"kind": "internal", "name": "Home"})));
    for (i, m) in members.iter().enumerate() {
        ops.push(op(
            next(),
            "member.create",
            &acct_scope,
            Some(m.clone()),
            json!({"name": format!("m{i}"), "color": "#C0694E"}),
        ));
    }
    for (i, c) in channels.iter().enumerate() {
        ops.push(op(
            next(),
            "channel.create",
            &space_scope,
            Some(c.clone()),
            json!({"space_id": space, "kind": "text", "name": format!("c{i}")}),
        ));
    }
    let mut last_msg: Vec<Option<(String, i64)>> = vec![None; channels.len()];
    while (ops.len() as u64) < total {
        let k = next();
        let ch = (k % channels.len() as u64) as usize;
        let who = &members[(k / 7 % members.len() as u64) as usize];
        let at = T0 + k as i64 * STEP;
        match k % 100 {
            0..=2 => {
                let e = json!([{"subject_type": "member", "subject_id": who, "level": "front", "is_primary": true}]);
                ops.push(op(
                    k,
                    "front.switch",
                    &acct_scope,
                    Some(new_id(at as u64, [(k % 241) as u8; 10])),
                    json!({"entries": e}),
                ));
            }
            3..=9 => {
                if let Some((id, at)) = &last_msg[ch] {
                    ops.push(op(
                        k,
                        "read.mark",
                        &space_scope,
                        None,
                        json!({"channel_id": channels[ch], "message_id": id, "message_at": at, "reader_member_id": ""}),
                    ));
                }
            }
            10..=13 => {
                if let Some((id, _)) = &last_msg[ch] {
                    ops.push(op(
                        k,
                        "reaction.add",
                        &space_scope,
                        Some(id.clone()),
                        json!({"target_type": "message", "target_id": id, "emoji": "💜", "member_id": who}),
                    ));
                }
            }
            14..=15 => {
                if let Some((id, _)) = &last_msg[ch] {
                    ops.push(op(
                        k,
                        "message.edit",
                        &space_scope,
                        Some(id.clone()),
                        json!({"text": "edited", "entities": []}),
                    ));
                }
            }
            16 => ops.push(op(k, "member.set", &acct_scope, Some(who.clone()), json!({"pronouns": format!("p{k}")}))),
            _ => {
                let id = new_id(at as u64, [(k % 251) as u8; 10]);
                let text = format!("message {k} with a few words in it, like people write");
                ops.push(op(
                    k,
                    "message.send",
                    &space_scope,
                    Some(id.clone()),
                    json!({"channel_id": channels[ch], "authors": [who], "text": text, "entities": []}),
                ));
                last_msg[ch] = Some((id, at));
            }
        }
    }
    ops
}

#[test]
#[ignore]
fn ingest_and_rebuild_budgets() {
    let total: u64 = std::env::var("CHORUS_PERF_OPS").ok().and_then(|s| s.parse().ok()).unwrap_or(1_000_000);
    let dir = std::env::var("CHORUS_PERF_DIR").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let path = dir.join(format!("chorus-perf-{}.db", std::process::id()));
    let saved = std::env::var("CHORUS_PERF_DB").ok().map(std::path::PathBuf::from);
    if let Some(saved) = saved.as_ref().filter(|p| p.exists()) {
        std::fs::copy(saved, &path).unwrap();
        let mut c = db::open(&path).unwrap();
        db::migrate(&mut c).unwrap(); // a copy kept by an older build
        println!("rebuilding a copy of {} in place", saved.display());
        let (in_place, _) = timed_rebuild(&mut c);
        drop(c);
        remove_db(&path);
        // what `chorus-server rebuild` does (R19): into a fresh file, then swapped in
        std::fs::copy(saved, &path).unwrap();
        db::migrate(&mut db::open(&path).unwrap()).unwrap();
        println!("rebuilding a copy of {} into a fresh file", saved.display());
        let (swapped, _) = timed_rebuild_swap(&path);
        remove_db(&path);
        if total >= 1_000_000 {
            assert!(in_place.min(swapped) <= 60.0, "SPEC §9: rebuild of a 1M-op log ≤ 60 s");
        }
        return;
    }
    let mut c = db::open(&path).unwrap();
    db::migrate(&mut c).unwrap();
    let acct = new_id(1, [9; 10]);
    let space = new_id(1, [8; 10]);
    c.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', 'perf', 0)", [&acct]).unwrap();
    chorus_server::access::scope::grant(&c, &acct, &format!("account:{acct}")).unwrap();
    chorus_server::access::scope::grant(&c, &acct, &format!("space:{space}")).unwrap();
    let ops = history(total, &acct, &space);
    let s = ingest::Session {
        caps: Vec::new(),
        account_id: acct.clone(),
        device_id: "dev".into(),
        sample: ClockSample { server_time: T0, mono: None, boot_id: None, offset_ms: 0 },
    };

    // ingestion: push frames of 100 ops, one transaction each, as the sync socket does
    let t = Instant::now();
    let mut window = Instant::now();
    let mut worst = f64::MAX;
    let mut by_kind: std::collections::BTreeMap<String, (u64, f64)> = Default::default();
    for (i, chunk) in ops.chunks(100).enumerate() {
        let tx = c.transaction().unwrap();
        for o in chunk {
            let now = o.device_at;
            let one = Instant::now();
            let (r, _) = ingest::accept(&tx, &s, o.clone(), now, false).unwrap();
            let e = by_kind.entry(o.kind.clone()).or_default();
            e.0 += 1;
            e.1 += one.elapsed().as_secs_f64();
            assert!(r.error.is_none(), "{}: {:?}", o.kind, r.error);
        }
        tx.commit().unwrap();
        if (i + 1) % 100 == 0 {
            let rate = 10_000.0 / window.elapsed().as_secs_f64();
            worst = worst.min(rate);
            println!("ingested {:>8}: {rate:>7.0} ops/s over the last 10k", (i + 1) * 100);
            window = Instant::now();
        }
    }
    let secs = t.elapsed().as_secs_f64();
    println!(
        "ingest: {} ops in {secs:.1} s = {:.0} ops/s (slowest 10k window {worst:.0} ops/s)",
        ops.len(),
        ops.len() as f64 / secs
    );
    for (kind, (n, t)) in &by_kind {
        println!("  {kind:<14} {n:>8} ops  {:>8.1} s total  {:>8.3} ms each", t, t * 1000.0 / *n as f64);
    }

    let (sw, distinct): (i64, i64) = c
        .query_row("SELECT count(*), count(DISTINCT occurred_at) FROM switch", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    println!("switch rows {sw}, distinct times {distinct}");
    if let Some(saved) = &saved {
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        std::fs::copy(&path, saved).unwrap();
        println!("kept the ingested database as {}", saved.display());
    }
    let (rebuild, _) = timed_rebuild(&mut c);

    drop(c);
    remove_db(&path);
    assert!(worst >= 2000.0, "SPEC §9: ingestion ≥ 2 000 ops/s sustained");
    if total >= 1_000_000 {
        assert!(rebuild <= 60.0, "SPEC §9: rebuild of a 1M-op log ≤ 60 s");
    }
}

/// Rebuild every projection, printing the time per op kind and phase: (seconds, ops).
fn timed_rebuild(c: &mut rusqlite::Connection) -> (f64, u64) {
    let t = Instant::now();
    let mut by_kind: std::collections::BTreeMap<String, (u64, f64)> = Default::default();
    let n = project::rebuild_timed(c, &mut |kind, d| {
        let e = by_kind.entry(kind.to_string()).or_default();
        e.0 += 1;
        e.1 += d.as_secs_f64();
    })
    .unwrap();
    let rebuild = t.elapsed().as_secs_f64();
    println!("rebuild: {n} ops in {rebuild:.1} s");
    for (kind, (n, t)) in &by_kind {
        println!("  {kind:<14} {n:>8} ops  {:>8.1} s total  {:>8.3} ms each", t, t * 1000.0 / *n as f64);
    }
    (rebuild, n)
}

/// [`timed_rebuild`] the `chorus-server rebuild` way (`project::rebuild_swap`).
fn timed_rebuild_swap(path: &std::path::Path) -> (f64, u64) {
    let t = Instant::now();
    let mut by_kind: std::collections::BTreeMap<String, (u64, f64)> = Default::default();
    let n = project::rebuild_swap_timed(path, &mut |kind, d| {
        let e = by_kind.entry(kind.to_string()).or_default();
        e.0 += 1;
        e.1 += d.as_secs_f64();
    })
    .unwrap();
    let rebuild = t.elapsed().as_secs_f64();
    println!("rebuild into a fresh file and swap: {n} ops in {rebuild:.1} s");
    for (kind, (n, t)) in by_kind.iter().filter(|(k, _)| k.starts_with('(')) {
        println!("  {kind:<34} {n:>3}  {t:>8.1} s");
    }
    (rebuild, n)
}

fn remove_db(path: &std::path::Path) {
    for ext in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
    }
}

/// D-133's history rule joins every visibility check (`chorus_server::access::item::history_sql`): a late joiner's
/// catch-up digest over a busy shared space must stay inside the reconnect budget (SPEC §9: a
/// week offline fully synced ≤ 10 s), and a page of messages from before joining must stay quick.
/// `CHORUS_PERF_MSGS` sets the number of messages (default 100 000).
#[test]
#[ignore]
fn history_rule_budget() {
    use chorus_server::{api_data::Principal, messages};
    let total: i64 = std::env::var("CHORUS_PERF_MSGS").ok().and_then(|s| s.parse().ok()).unwrap_or(100_000);
    let mut c = db::open_memory().unwrap();
    db::migrate(&mut c).unwrap();
    let tx = c.transaction().unwrap();
    tx.execute_batch(
        "INSERT INTO space(id,kind,owner_account_id,created_at) VALUES ('s','shared','a',0);
         INSERT INTO channel(id,space_id,kind,created_at) VALUES ('c','s','text',0);
         INSERT INTO scope_access(account_id,scope) VALUES ('a','space:s'),('b','space:s');",
    )
    .unwrap();
    chorus_server::access::chain::fill_roots(&tx).unwrap();
    tx.execute(
        "INSERT INTO space_member(space_id,account_id,role,joined_hlc,joined_at) VALUES ('s','a','member','1',0),('s','b','member','1',?1)",
        [total / 2],
    )
    .unwrap();
    for i in 0..total {
        let id = format!("m{i:08}");
        tx.execute(
            "INSERT INTO message(id,channel_id,account_id,occurred_at,received_at,text) VALUES (?1,'c','a',?2,?2,'x')",
            rusqlite::params![id, i],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO op(id,scope,kind,entity_id,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at)
             VALUES (?1,'space:s','message.send',?1,'{\"channel_id\":\"c\"}','0','a','d',?2,?2,0,?2)",
            rusqlite::params![id, i],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    for (label, rule) in [("history allowed", "[]"), ("history denied", "[\"history\"]")] {
        c.execute(
            "INSERT OR REPLACE INTO space_permission(space_id,target_type,target_id,allow,deny,hlc) VALUES ('s','role','everyone','[]',?1,'1')",
            [rule],
        )
        .unwrap();
        let t = Instant::now();
        let d = chorus_server::access::read::visible_digest(&c, "b", "space:s").unwrap();
        let digest = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let page = messages::Page { before: Some(total / 2), ..Default::default() };
        messages::list(&c, &Principal::owner("b"), "c", &page).unwrap();
        let back = t.elapsed().as_secs_f64();
        println!(
            "{label}: digest of {total} ops {digest:.2} s ({} visible); a page from before joining {:.0} ms",
            d.count,
            back * 1000.0
        );
        assert!(digest <= 10.0, "SPEC §9: a late joiner's catch-up digest within the reconnect budget");
    }
}

/// Which chat policy path a fan-out world's recipients take (`chorus_server::access::identity::chat_policy_after`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Shape {
    /// A shared space, nobody with a `chat_exclude:` pref: every policy is answered from the walk.
    Shared,
    /// The same space, every account with an exclusion on another channel (off this chain): each
    /// recipient paid one cold resolve until the D3 merge; now the shortcut answers it (review
    /// finding 4b: only exclusions on the chain count).
    SharedExcluding,
    /// The same space, every account with an exclusion on the chain's root: each ringing
    /// recipient pays one cold resolve.
    SharedExcludingHere,
    /// As [`Shape::SharedExcludingHere`], but nobody rings (every account at the default level, no
    /// mention): until the D3 merge each recipient still paid a cold resolve; now none is worked
    /// out (review finding 4a).
    SharedExcludingHereQuiet,
    /// A DM space between two accounts: its one recipient pays one cold resolve; since ACCESS-0
    /// (4c) an unlisted DM takes no resolve at all.
    Dm,
    /// A DM whose chat lists the recipient's own member (D-098): 4c cannot answer it, so the
    /// identity cache does (ACCESS-0).
    DmKept,
}

/// A space with 10 member accounts (2 for [`Shape::Dm`]) and a thread chain `depth` levels deep
/// under its root channel, with `msgs` messages (and their ops) at the leaf; every account rings
/// for every message at the leaf (`notify_channel: all`), so a fan-out notifies every recipient.
/// Returns the connection, the leaf channel and up to 500 of those ops for the timings.
fn chain_world(depth: usize, msgs: i64) -> (rusqlite::Connection, String, Vec<Op>) {
    chain_world_shaped(depth, msgs, Shape::Shared)
}

fn chain_world_shaped(depth: usize, msgs: i64, shape: Shape) -> (rusqlite::Connection, String, Vec<Op>) {
    let mut c = db::open_memory().unwrap();
    db::migrate(&mut c).unwrap();
    let tx = c.transaction().unwrap();
    let (kind, accounts) = if matches!(shape, Shape::Dm | Shape::DmKept) { ("dm", 2) } else { ("shared", 10) };
    tx.execute("INSERT INTO space(id,kind,owner_account_id,created_at) VALUES ('s',?1,'a0',0)", [kind]).unwrap();
    tx.execute("INSERT INTO channel(id,space_id,kind,name,created_at) VALUES ('root','s','text','root',0)", [])
        .unwrap();
    chorus_server::access::chain::fill_roots(&tx).unwrap();
    for i in 0..accounts {
        let acct = format!("a{i}");
        tx.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [&acct]).unwrap();
        tx.execute("INSERT INTO scope_access(account_id,scope) VALUES (?1,'space:s')", [&acct]).unwrap();
        tx.execute(
            "INSERT INTO space_member(space_id,account_id,role,joined_hlc,joined_at) VALUES ('s',?1,'member','1',0)",
            [&acct],
        )
        .unwrap();
        tx.execute("INSERT INTO member(id,account_id,name,created_at) VALUES (?1,?2,?1,0)", [format!("mem{i}"), acct])
            .unwrap();
    }
    // root -> t01 -> t02 -> ... -> t{depth}
    let mut leaf = "root".to_string();
    for level in 1..=depth {
        let pm = format!("p{level:02}");
        let th = format!("t{level:02}");
        tx.execute(
            "INSERT INTO message(id,channel_id,account_id,occurred_at,received_at,text,entities)
             VALUES (?1,?2,'a0',?3,?3,'parent','[]')",
            rusqlite::params![pm, leaf, level as i64],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO channel(id,space_id,kind,name,parent_message_id,created_at)
             VALUES (?1,'s','thread',?1,?2,?3)",
            rusqlite::params![th, pm, level as i64],
        )
        .unwrap();
        chorus_server::access::chain::fill_roots(&tx).unwrap();
        leaf = th;
    }
    for i in 0..accounts {
        let acct = format!("a{i}");
        if shape != Shape::SharedExcludingHereQuiet {
            tx.execute(
                "INSERT INTO pref(account_id,device_id,key,value,hlc) VALUES (?1,'',?2,'\"all\"','1')",
                [&acct, &format!("notify_channel:{leaf}")],
            )
            .unwrap();
        }
        let excluded = match shape {
            Shape::SharedExcluding => Some("elsewhere"),
            Shape::SharedExcludingHere | Shape::SharedExcludingHereQuiet | Shape::DmKept => Some("root"),
            Shape::Shared | Shape::Dm => None,
        };
        // `DmKept`'s own D-098 list is what keeps 4c away; no exclusion is needed there
        if let Some(on) = excluded.filter(|_| shape != Shape::DmKept) {
            tx.execute(
                "INSERT INTO pref(account_id,device_id,key,value,hlc) VALUES (?1,'',?2,?3,'1')",
                [&acct, &format!("chat_exclude:{on}"), &json!([format!("mem{i}")]).to_string()],
            )
            .unwrap();
        }
    }
    // `DmKept`: the leaf lists every account's own member, so no 4c shortcut can answer it
    if shape == Shape::DmKept {
        let listed: Vec<String> = (0..accounts).map(|i| format!("mem{i}")).collect();
        tx.execute(
            "UPDATE channel SET kind = 'member_dm', member_ids = ?2 WHERE id = ?1",
            rusqlite::params![leaf, json!(listed).to_string()],
        )
        .unwrap();
        // a D-098 kept chat is hidden unless the kept member is here: each account fronts its own
        for i in 0..accounts {
            tx.execute(
                "INSERT INTO front_interval(id, account_id, subject_type, subject_id, level, is_primary,
                    position, start_at, end_at, start_switch_id, end_switch_id, start_tz_offset_min)
                 VALUES (?1, ?2, 'member', ?3, 'front', 1, 0, 0, NULL, ?1, NULL, 0)",
                rusqlite::params![format!("fi{i}"), format!("a{i}"), format!("mem{i}")],
            )
            .unwrap();
        }
    }
    let mut sample_ops = Vec::with_capacity(500);
    for i in 0..msgs {
        let id = format!("dm{i:06}");
        let at = 100 + i;
        let payload = json!({"channel_id": leaf, "authors": ["mem0"], "text": "deep msg", "entities": []});
        tx.execute(
            "INSERT INTO message(id,channel_id,account_id,occurred_at,received_at,text,entities)
             VALUES (?1,?2,'a0',?3,?3,'deep msg','[]')",
            rusqlite::params![id, leaf, at],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO op(id,scope,kind,entity_id,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at)
             VALUES (?1,'space:s','message.send',?1,?2,'0','a0','d0',?3,?3,0,?3)",
            rusqlite::params![id, payload.to_string(), at],
        )
        .unwrap();
        if i < 500 {
            let mut o = op((i + 1) as u64, "message.send", "space:s", Some(id.clone()), payload);
            o.account_id = Some("a0".into());
            o.occurred_at = Some(at);
            o.received_at = Some(at);
            sample_ops.push(o);
        }
    }
    tx.commit().unwrap();
    (c, leaf, sample_ops)
}

/// Milliseconds per op of `activity::on_op` over the first 200 sample ops, and how many
/// notifications each queued (the world rings every recipient, so the queue runs for each).
fn fanout_ms_per_op(c: &rusqlite::Connection, ops: &[Op]) -> (f64, f64) {
    // warm the statement cache first, as a running server has it
    for (idx, o) in ops.iter().skip(200).take(20).enumerate() {
        chorus_server::activity::on_op(c, o, 5_000 + idx as i64).unwrap();
    }
    let queued = || -> i64 { c.query_row("SELECT count(*) FROM notification", [], |r| r.get(0)).unwrap() };
    let before = queued();
    let t = Instant::now();
    for (idx, o) in ops.iter().take(200).enumerate() {
        chorus_server::activity::on_op(c, o, 10_000 + idx as i64).unwrap();
    }
    let ms = t.elapsed().as_secs_f64() * 1000.0 / 200.0;
    (ms, (queued() - before) as f64 / 200.0)
}

/// SPEC §9 "server op ingestion ≥ 2 000 ops/s sustained": 0.5 ms per op, amortised. Notification
/// fan-out (`activity::on_op`) runs inside the ingest call, so it must fit in it on its own.
const INGEST_MS_PER_OP: f64 = 1000.0 / 2000.0;

/// D-442 32-deep nested thread chain budgets (SPEC §9, D3 r8, r9, r10):
/// measures sync visibility filtering (`op_visible_to`, `messages::list`), digest computation
/// (`digests::digest_in` cold & warm over 5,000 deep-thread ops), and notification fan-out
/// (`activity::on_op` across 10 space members, every one of the 9 recipients ringing, so the
/// queue runs and inserts for each) at the maximum 32-level nesting depth, against a depth-0
/// control so the cost depth adds is visible apart from the per-recipient work.
///
/// This is the shared-space case: no recipient has a `chat_exclude:` pref, so every chat policy is
/// answered from the op's one walk without a resolve (`chorus_server::access::identity::chat_policy_after`, D3 r10).
/// A DM and recipients with exclusions still pay one cold resolve each: that is
/// [`fanout_identity_cache_gap`], the named `identity_cache` gap.
///
/// Run in release mode:
/// `cargo test --release -p chorus-server --test perf deep_thread_chain_32_budgets -- --ignored --nocapture`
#[test]
#[ignore]
fn deep_thread_chain_32_budgets() {
    use chorus_server::{api_data::Principal, digests, messages};

    let msgs_at_depth: i64 = std::env::var("CHORUS_PERF_DEEP_MSGS").ok().and_then(|s| s.parse().ok()).unwrap_or(5_000);
    let (c, leaf, sample_ops) = chain_world(32, msgs_at_depth);
    assert_eq!(leaf, "t32");

    // 1. Sync visibility filtering at depth 32 (`op_visible_to` x 500) + REST page of 100
    let t = Instant::now();
    let mut vis_ok = 0usize;
    for o in &sample_ops {
        if chorus_server::access::read::op_visible_to(&c, "a1", o).unwrap() {
            vis_ok += 1;
        }
    }
    let vis_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(vis_ok, sample_ops.len());

    let t = Instant::now();
    let page =
        messages::list(&c, &Principal::owner("a1"), "t32", &messages::Page { limit: Some(100), ..Default::default() })
            .unwrap()
            .unwrap();
    let page_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(page["items"].as_array().unwrap().len(), 100);

    // 2. Digest computation at depth 32 (cold 5,000-op refold + warm cached read)
    digests::clear(&c).unwrap();
    let t = Instant::now();
    let cold_d = digests::digest_in(&c, "a1", "space:s", None).unwrap();
    let cold_digest_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(cold_d.count, msgs_at_depth as u64);

    let t = Instant::now();
    let warm_d = digests::digest_in(&c, "a1", "space:s", None).unwrap();
    let warm_digest_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(warm_d, cold_d);

    // 3. Notification fan-out at depth 32 and, as a control, in a flat channel; everyone rings
    let (deep_fanout, deep_rings) = fanout_ms_per_op(&c, &sample_ops);
    let (flat, _, flat_ops) = chain_world(0, 300);
    let (flat_fanout, flat_rings) = fanout_ms_per_op(&flat, &flat_ops);
    assert_eq!((deep_rings, flat_rings), (9.0, 9.0), "every recipient is notified, so the queue runs for each");

    println!(
        "32-deep thread budgets ({msgs_at_depth} msgs, 10 members):\n  \
         sync op_visible_to (500 ops): {vis_ms:.2} ms ({:.3} ms/op)\n  \
         REST messages::list (100 rows): {page_ms:.2} ms (budget <= 150 ms)\n  \
         digest_in cold ({msgs_at_depth} ops): {cold_digest_ms:.2} ms (budget <= 10000 ms)\n  \
         digest_in warm: {warm_digest_ms:.3} ms\n  \
         activity::on_op fan-out, 9 recipients all notified: depth 32 {deep_fanout:.3} ms/op ({:.0} ops/s), \
         depth 0 {flat_fanout:.3} ms/op ({:.0} ops/s); budget <= {INGEST_MS_PER_OP} ms/op",
        vis_ms / 500.0,
        1000.0 / deep_fanout,
        1000.0 / flat_fanout,
    );

    assert!(page_ms <= 150.0, "SPEC §9: deep-thread page {page_ms:.1} ms exceeded 150 ms budget");
    assert!(
        cold_digest_ms <= 10_000.0,
        "SPEC §9: deep-thread digest {cold_digest_ms:.1} ms exceeded 10 s reconnect budget"
    );
    assert!(
        vis_ms / 500.0 <= INGEST_MS_PER_OP,
        "SPEC §9 ingest (2 000 ops/s): sync visibility {:.3} ms/op at depth 32",
        vis_ms / 500.0
    );
    assert!(
        deep_fanout <= INGEST_MS_PER_OP,
        "SPEC §9 ingest (2 000 ops/s): notification fan-out {deep_fanout:.3} ms/op at depth 32 \
         (depth 0: {flat_fanout:.3} ms/op), shared space, every recipient notified"
    );
    assert!(
        flat_fanout <= INGEST_MS_PER_OP,
        "SPEC §9 ingest (2 000 ops/s): notification fan-out {flat_fanout:.3} ms/op flat, every recipient notified"
    );
}

/// The fan-out cases that pay, or paid, a cold identity resolve per recipient (SPEC §9 ingest
/// budget, D3 r10, D3 merge), at depth 32 and flat: a DM (its one recipient); a shared space whose
/// 9 recipients each exclude one of their members on the chain's root, all notified
/// (`SharedExcludingHere`) and none notified (`SharedExcludingHereQuiet`); the same space with the
/// exclusions on another channel (`SharedExcluding`); and a DM whose chat lists the recipient's own
/// member (`DmKept`, D-098), which 4c cannot answer.
///
/// **ACCESS-0 (ACCESS.md §4.7, §6.6 R3-3/F2).** Every shape again with the recipient shaped like
/// `tests/identity_cost.rs`'s world (500 members, 60 containment links six deep, three named
/// fronts with eight layers, 400 chats: 3.7-3.8 ms per cold load and resolve) flowing through the
/// real `ingest::accept`, so the numbers are what an op costs the server. The identity cache makes
/// the steady state a hit for every restricted recipient: no cold load repeats, and the budget
/// stays strict. An unlisted DM takes 4c and a quiet shared fan-out takes none (review finding 4a),
/// so those two shapes must touch neither a load nor the cache.
///
/// `cargo test --release -p chorus-server --test perf fanout_identity_cache_gap -- --ignored --nocapture`
#[test]
#[ignore]
fn fanout_identity_cache_gap() {
    let mut lines = Vec::new();
    let mut over = Vec::new();
    for shape in
        [Shape::Dm, Shape::DmKept, Shape::SharedExcludingHere, Shape::SharedExcludingHereQuiet, Shape::SharedExcluding]
    {
        for depth in [32usize, 0] {
            let (c, _, ops) = chain_world_shaped(depth, 300, shape);
            let (ms, rings) = fanout_ms_per_op(&c, &ops);
            let recipients = match shape {
                Shape::Dm | Shape::DmKept => 1.0,
                Shape::SharedExcludingHereQuiet => 0.0,
                _ => 9.0,
            };
            assert_eq!(rings, recipients, "{shape:?} depth {depth}: who is notified");
            lines.push(format!("{shape:?} depth {depth}: {ms:.3} ms/op ({:.0} ops/s), {rings} rings", 1000.0 / ms));
            if ms > INGEST_MS_PER_OP {
                over.push(format!("{shape:?} depth {depth} {ms:.3} ms/op"));
            }
        }
    }
    // the §13-sized recipient, through the real ingest path
    let mut sized = Vec::new();
    let mut cache_shapes = 0usize;
    for shape in
        [Shape::Dm, Shape::DmKept, Shape::SharedExcludingHere, Shape::SharedExcludingHereQuiet, Shape::SharedExcluding]
    {
        let mut w = identity_world(shape);
        let (ingest, fanout, rings, hits, loads) = ingest_ms_per_op(&mut w);
        let expects_cache = matches!(shape, Shape::DmKept | Shape::SharedExcludingHere);
        if expects_cache {
            cache_shapes += 1;
            assert!(hits > 0.0, "{shape:?}: no cache hit inside ingest::accept ({loads} cold loads)");
            assert_eq!(loads, 0, "{shape:?}: a steady-state op paid {loads} cold loads again");
        } else {
            assert_eq!((hits, loads), (0.0, 0), "{shape:?}: neither the shortcut nor 4a may resolve");
        }
        sized.push(format!(
            "{shape:?} (32 deep, section-13 recipient): fan-out {fanout:.3} ms/op \
             ({:.0} ops/s), ingest {ingest:.3} ms/op, {rings} rings, {hits} cache hits/op",
            1000.0 / fanout
        ));
        if fanout > INGEST_MS_PER_OP {
            over.push(format!("{shape:?} section-13 fan-out {fanout:.3} ms/op"));
        }
    }
    assert_eq!(cache_shapes, 2, "the two cache-path shapes were measured");
    println!("fan-out, budget <= {INGEST_MS_PER_OP} ms/op:\n  {}\n  {}", lines.join("\n  "), sized.join("\n  "));
    assert!(
        over.is_empty(),
        "SPEC §9 ingest (2 000 ops/s): {}; the identity_cache gap, see docs/NOTES.md",
        over.join(", ")
    );
}

/// The ACCESS-0 fan-out world with the `tests/identity_cost.rs` recipient: `big` owns the
/// section-13 identity (500 members, 60 containment links six deep, three named fronts with eight
/// layers, 400 chats in its own space) and the shadowed space has a thread chain 32 levels deep,
/// every recipient ringing. `Shape` decides the space kind, the chat's D-098 list and the
/// exclusions.
fn identity_world(shape: Shape) -> common::identity::World {
    use common::identity::World;
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let big = w.account("system", "bob");
    let others: Vec<String> =
        ["carol", "dave", "erin", "frank", "grace", "heidi", "ivan"].iter().map(|h| w.account("person", h)).collect();
    let mut accounts = vec![alice.clone(), big.clone()];
    accounts.extend(others);
    let members: Vec<String> = accounts.iter().map(|a| w.member(a, "M")).collect();

    // the section-13 identity for `big`
    let big_members: Vec<String> = (0..500).map(|i| w.member(&big, &format!("B{i:03}"))).collect();
    for chain in 0..10 {
        for depth in 0..6 {
            let n = chain * 6 + depth;
            let group = w.group(&big, &format!("S{n:02}"), "subsystem");
            if depth + 1 < 6 {
                w.group_member(&big, &group, &big_members[n + 1]);
            }
            w.group_member(&big, &group, &big_members[100 + n]);
            w.group_member(&big, &group, &big_members[200 + n]);
            w.subsystem(&big, &big_members[n], &group);
        }
    }
    let layers = ["front", "cocon", "present", "quiet", "loud", "sleep", "work", "rest"];
    for (i, layer) in layers.iter().enumerate().skip(3) {
        w.layer(&big, layer, &layer.to_uppercase(), 10 + i as i32);
    }
    let mut fronts = vec![big.clone()];
    for name in ["chorus", "muse"] {
        let front = w.id();
        w.define(&big, &front, json!({"name": name}));
        fronts.push(front);
    }
    for (i, front) in fronts.iter().enumerate() {
        w.define(
            &big,
            front,
            json!({
                "name": format!("Front {i}"),
                "authorship_layers": ["front", "quiet"],
                "purpose_layers": {
                    "access": ["front", "cocon"],
                    "mentions": ["front", "cocon"],
                    "reading": ["front", "quiet"],
                    "chat_alerts": ["front", "loud"]
                }
            }),
        );
        let entries: Vec<_> = big_members
            .iter()
            .skip(i * 20)
            .take(8)
            .enumerate()
            .map(|(n, m)| {
                json!({
                    "subject_type": "member",
                    "subject_id": m,
                    "layer_id": layers[(i + n) % layers.len()],
                    "is_primary": n == 0,
                })
            })
            .collect();
        w.named_switch(&big, front, json!(entries));
    }
    let home = common::identity::internal(&mut w, &big);
    for i in 0..400 {
        let listed: Vec<String> = big_members.iter().skip(i % 400).take(3 + i % 5).cloned().collect();
        w.channel(&big, &home, "text", &format!("room{i:03}"), json!({"member_ids": listed}));
    }

    // the fan-out space: a DM with `big`, or a shared space with the other eight accounts
    let (space, root) = match shape {
        Shape::Dm | Shape::DmKept => common::identity::dm(&mut w, &alice, &big),
        _ => {
            let space = w.space(&alice, "shared", "Shared");
            for a in accounts.iter().skip(1) {
                w.join(&alice, &space, a);
            }
            let root = w.channel(&alice, &space, "text", "root", json!({}));
            (space, root)
        }
    };
    let mut channel = match shape {
        // the D-098 chat 4c cannot answer: it lists the recipient's own (fronting) member
        Shape::DmKept => w.private_channel(&alice, &space, "kept", &[big_members[0].as_str()]),
        _ => root,
    };
    for hop in 0..32usize {
        let parent = w.say(&alice, &space, &channel, &[members[0].as_str()], "hop");
        channel = w.channel(&alice, &space, "thread", &format!("t{hop:02}"), json!({"parent_message_id": parent}));
    }
    for (i, a) in accounts.iter().enumerate() {
        if shape != Shape::SharedExcludingHereQuiet {
            w.pref(a, &format!("notify_channel:{channel}"), json!("all"));
        }
        let excluded = match shape {
            Shape::SharedExcluding => Some(w.id()),
            Shape::SharedExcludingHere | Shape::SharedExcludingHereQuiet => Some(channel.clone()),
            Shape::Shared | Shape::Dm | Shape::DmKept => None,
        };
        // the recipient's own member, so an on-chain exclusion is its own hard one. The author is
        // not one: excluding its own member would refuse its own writes (the tiny worlds inject
        // their message rows instead, so they can exclude everyone).
        if let Some(on) = excluded.filter(|_| i > 0) {
            w.pref(a, &format!("chat_exclude:{on}"), json!([members[i]]));
        }
    }
    w.memo.insert("space".into(), space);
    w.memo.insert("channel".into(), channel);
    w.memo.insert("author".into(), alice);
    w
}

/// Milliseconds per accepted op through `ingest::accept` (the real budget path) over 200 messages
/// at the leaf, then the fan-out alone (`activity::on_op`) over the same ops, plus what the
/// fan-out's identity work cost per op: rings, cache hits, cold loads. The first 20 ops warm the
/// cache and the statement cache, as a running server has them.
///
/// Two numbers because they answer two questions: the fan-out is the SPEC §9 budget path this bench
/// has always gated (the same `activity::on_op` the tiny worlds measure), while the ingest figure
/// also contains the op's own work — in this 32-level chain that is 0.6-0.7 ms/op with no identity
/// data at all (`tests/identity_cache.rs`'s measurement), so it is reported, not gated.
fn ingest_ms_per_op(w: &mut common::identity::World) -> (f64, f64, f64, f64, u64) {
    let space = w.memo["space"].clone();
    let channel = w.memo["channel"].clone();
    let author = w.memo["author"].clone();
    let member: String =
        w.c.query_row("SELECT id FROM member WHERE account_id = ?1 ORDER BY id LIMIT 1", [&author], |r| r.get(0))
            .unwrap();
    let queued = |w: &common::identity::World| -> i64 {
        w.c.query_row("SELECT count(*) FROM notification", [], |r| r.get(0)).unwrap()
    };
    let accept = |w: &mut common::identity::World, n: u64| -> Op {
        let at = T0 + n as i64 * STEP;
        let mut o = op(
            n,
            "message.send",
            &format!("space:{space}"),
            None,
            json!({"channel_id": channel, "authors": [member], "text": "deep msg", "entities": []}),
        );
        o.entity_id = Some(new_id(at as u64, [n as u8; 10]));
        let s = ingest::Session {
            caps: Vec::new(),
            account_id: author.clone(),
            device_id: "phone".into(),
            sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
        };
        let (r, new) = ingest::accept(&w.c, &s, o, at, false).unwrap();
        assert!(r.error.is_none(), "message.send: {:?}", r.error);
        new.expect("accepted").op
    };
    for n in 0..20 {
        accept(w, 10_000 + n);
    }
    let before = queued(w);
    let loads = chorus_server::access::identity::loads_on_this_thread();
    chorus_server::access::identity::reset_cache_stats();
    let t = Instant::now();
    let mut ops = Vec::with_capacity(200);
    for n in 0..200 {
        ops.push(accept(w, 100_000 + n));
    }
    let ingest = t.elapsed().as_secs_f64() * 1000.0 / 200.0;
    let stats = chorus_server::access::identity::cache_stats();
    let cold = chorus_server::access::identity::loads_on_this_thread() - loads;
    let rings = (queued(w) - before) as f64 / 200.0;
    // the fan-out alone; the accepted ops queued their notifications already, so clear those
    for o in &ops {
        w.c.execute("DELETE FROM notification WHERE source_op_id = ?1", [&o.id]).unwrap();
    }
    chorus_server::access::identity::reset_cache_stats();
    let t = Instant::now();
    for o in &ops {
        chorus_server::activity::on_op(&w.c, o, o.time()).unwrap();
    }
    let fanout = t.elapsed().as_secs_f64() * 1000.0 / 200.0;
    (ingest, fanout, rings, stats.hits as f64 / 200.0, cold)
}
