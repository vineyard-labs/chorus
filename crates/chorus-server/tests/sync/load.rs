//! Many-devices load mode (docs/SCALING.md §2, D-164, OPS.md §8): the real server binary on a
//! pre-seeded database, with headless devices on the real client engine
//! (`chorus_core::sync::ClientEngine`) over real WebSockets, timed scenario by scenario.
//!
//! The database is built in-process through the server's own ingest path (accounts with devices
//! and members, follows, a big shared space per friend group, small shared spaces, DMs, and a
//! history of messages, reactions, edits, read marks and switches, weighted towards a few heavy
//! accounts). Then the server starts with `/metrics` on, and:
//!
//! - cold: every device connects from nothing, in waves (initial sync of the whole fleet);
//! - a: connect storm, every device connects at once with an up-to-date replica;
//! - c: steady state, devices send messages into shared spaces and DMs at a set rate; send to
//!   receive latency;
//! - b + d: a brand-new device of the heaviest account catches up from nothing while the others
//!   stay live, and REST reads (a channel page, a profile, the follower view) run meanwhile: the
//!   "one lock" symptom, against the same reads on an idle server;
//! - e: reconnect storm, every device drops and reconnects, some with unsent messages.
//!
//! After each scenario the server's `/metrics` is read and the lock, digest and fan-out numbers
//! are printed beside the harness's own timings. Everything ends in one table, and one JSON line
//! (`LOAD_JSON {...}`; also appended to `CHORUS_LOAD_OUT` if set) so runs can be diffed.
//!
//! The default run (12 accounts, 36 devices, 3 000 ops) is in the gate and asserts correctness
//! only: every device converges (digests agree with the server's, no repairs, empty outboxes),
//! every message reached every device that should have it. The full run is ignored:
//!
//! `cargo test --profile gate -p chorus-server --test load load_full -- --ignored --nocapture`
//!
//! `CHORUS_LOAD_ACCOUNTS`, `CHORUS_LOAD_DEVICES`, `CHORUS_LOAD_OPS` (seeded history),
//! `CHORUS_LOAD_SECONDS` (steady state), `CHORUS_LOAD_RATE` (messages per second),
//! `CHORUS_LOAD_DIR` (where the database goes; needs room: roughly 1.85 KB per op),
//! `CHORUS_LOAD_WAVE` (devices per cold-sync wave), `CHORUS_LOAD_OUT`, `CHORUS_LOAD_SEED_DIR`
//! `CHORUS_LOAD_REST_TRIALS` (empty-replica b/d windows: 1 small, 8 full),
//! (a pristine reusable seed), `CHORUS_LOAD_SEED_ONLY=1`, `CHORUS_LOAD_KEEP=1`.

#![allow(clippy::needless_range_loop)]

use crate::common;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chorus_core::hlc::HlcClock;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::sync::{AckError, ClientEngine, ClientStore, ClockReading, Digest, Frame, ParentState, Stamp};
use chorus_core::time::TimeSource;
use chorus_server::config::Config;
use chorus_server::{auth, follows, ingest, metrics, spaces};
use common::{Rng, ServerProc, pubkey};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

// the server binary's allocator, so the seeding here runs like the real thing
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

// ─── parameters ──────────────────────────────────────────────────────────────

struct Params {
    accounts: usize,
    devices: usize,
    ops: usize,
    seconds: u64,
    rate: u64,
    wave: usize,
    group: usize,
    rest_trials: usize,
    vps: bool,
    dir: PathBuf,
}

fn env_num(name: &str) -> Option<usize> {
    std::env::var(name).ok().and_then(|v| v.replace('_', "").parse().ok())
}

fn params(full: bool) -> Params {
    let pick = |name: &str, small: usize, big: usize| env_num(name).unwrap_or(if full { big } else { small });
    let accounts = pick("CHORUS_LOAD_ACCOUNTS", 12, 500).max(3);
    let ops = pick("CHORUS_LOAD_OPS", 3_000, 2_000_000);
    Params {
        accounts,
        vps: std::env::var("CHORUS_LOAD_VPS").is_ok_and(|v| v == "1"),
        devices: pick("CHORUS_LOAD_DEVICES", 36, 1_500).max(accounts),
        ops,
        seconds: pick("CHORUS_LOAD_SECONDS", 2, 30) as u64,
        rate: pick("CHORUS_LOAD_RATE", 30, 100) as u64,
        wave: pick("CHORUS_LOAD_WAVE", 1_000_000, 100),
        group: pick("CHORUS_LOAD_GROUP", 12, 12).max(3),
        rest_trials: pick("CHORUS_LOAD_REST_TRIALS", 1, 8).max(1),
        dir: std::env::var("CHORUS_LOAD_DIR").map(PathBuf::from).unwrap_or_else(|_| common::http_test_dir("load")),
    }
}

// ─── the seeded world ────────────────────────────────────────────────────────

struct Acct {
    id: String,
    handle: String,
    /// (device id, session token)
    devices: Vec<(String, String)>,
    members: Vec<String>,
}

struct Space {
    scope: String,
    channel: String,
    accounts: Vec<usize>,
    dm: bool,
    home: bool,
}

struct Seeded {
    accts: Vec<Acct>,
    spaces: Vec<Space>,
    by_acct: Vec<Vec<usize>>,
    ops: usize,
}

impl Seeded {
    fn to_json(&self) -> Value {
        json!({
            "ops": self.ops,
            "by_acct": self.by_acct,
            "accts": self.accts.iter().map(|a| json!({"id": a.id, "handle": a.handle, "devices": a.devices, "members": a.members})).collect::<Vec<_>>(),
            "spaces": self.spaces.iter().map(|s| json!({"scope": s.scope, "channel": s.channel, "accounts": s.accounts, "dm": s.dm, "home": s.home})).collect::<Vec<_>>(),
        })
    }

    fn from_json(v: &Value) -> Seeded {
        let strs =
            |v: &Value| -> Vec<String> { v.as_array().unwrap().iter().map(|x| x.as_str().unwrap().into()).collect() };
        let nums =
            |v: &Value| -> Vec<usize> { v.as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as usize).collect() };
        Seeded {
            ops: v["ops"].as_u64().unwrap() as usize,
            by_acct: v["by_acct"].as_array().unwrap().iter().map(nums).collect(),
            accts: v["accts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| Acct {
                    id: a["id"].as_str().unwrap().into(),
                    handle: a["handle"].as_str().unwrap().into(),
                    devices: a["devices"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|d| (d[0].as_str().unwrap().into(), d[1].as_str().unwrap().into()))
                        .collect(),
                    members: strs(&a["members"]),
                })
                .collect(),
            spaces: v["spaces"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| Space {
                    scope: s["scope"].as_str().unwrap().into(),
                    channel: s["channel"].as_str().unwrap().into(),
                    accounts: nums(&s["accounts"]),
                    dm: s["dm"].as_bool().unwrap(),
                    home: s["home"].as_bool().unwrap(),
                })
                .collect(),
        }
    }
}

fn must(r: (chorus_core::sync::AckResult, Option<ingest::Accepted>), what: &str) -> ingest::Accepted {
    match r {
        (_, Some(a)) => a,
        (ack, None) => panic!("seeding {what} was refused: {:?}", ack.error),
    }
}

/// Deliver the follower notifications that fell due by `now` (virtual time), so the pending queue
/// stays as small as a running notifier keeps it. Without it the queue grows with the history
/// and every switch gets slower (the planner collapses an account's pending rows).
fn drain_notifier(conn: &rusqlite::Connection, now: i64, secs: &mut f64) {
    let t = Instant::now();
    while chorus_server::notifier::process_due(conn, now).unwrap().handled > 0 {}
    *secs += t.elapsed().as_secs_f64();
}

fn seed(p: &Params, cfg: &Config) -> Seeded {
    let t = Instant::now();
    let lock = chorus_server::server_lock::ServerLock::hold(cfg).unwrap();
    let mut conn = chorus_server::open_for_server(cfg, &lock).unwrap();
    drop(lock);
    // setup happens 31 days ago and the history spreads over the 30 days after it, as a month of
    // use would; the notifier runs over it in virtual time (below), as the real one would have
    let setup = chorus_server::now_ms() - 31 * 86_400_000;
    let ttl = 60 * 86_400_000;
    let per = p.devices / p.accounts;
    let extra = p.devices % p.accounts;
    let mut accts: Vec<Acct> = Vec::new();
    for a in 0..p.accounts {
        let code =
            auth::create_invite(&conn, auth::InviteKind::System, None, "load", auth::INVITE_TTL_MS, 1, setup).unwrap();
        let handle = format!("a{a:04}");
        let first = auth::redeem(
            &mut conn,
            &code,
            &auth::DeviceIn { name: "d0".into(), platform: "cli".into(), public_key: pubkey(1 + (a % 200) as u8) },
            Some(&auth::AccountIn { display_name: Some(handle.clone()), handle: Some(handle.clone()), kind: None }),
            setup,
            ttl,
        )
        .unwrap();
        let mut devices = vec![(first.device_id.clone(), first.session.clone())];
        for d in 1..(per + usize::from(a < extra)).max(1) {
            let code = auth::create_invite(
                &conn,
                auth::InviteKind::Device,
                Some(&first.account_id),
                "load",
                auth::INVITE_TTL_MS,
                1,
                setup,
            )
            .unwrap();
            let e = auth::redeem(
                &mut conn,
                &code,
                &auth::DeviceIn {
                    name: format!("d{d}"),
                    platform: "cli".into(),
                    public_key: pubkey(1 + ((a + d) % 200) as u8),
                },
                None,
                setup,
                ttl,
            )
            .unwrap();
            devices.push((e.device_id, e.session));
        }
        // four members each
        let scope = format!("account:{}", first.account_id);
        let mut members = Vec::new();
        for m in 0..4 {
            let id = new_id(setup as u64, rand::random());
            must(
                ingest::op_as(
                    &conn,
                    &first.account_id,
                    ingest::SERVER_DEVICE,
                    "member.create",
                    &scope,
                    Some(&id),
                    json!({"name": format!("m{m}")}),
                    setup,
                    None,
                )
                .unwrap(),
                "member.create",
            );
            members.push(id);
        }
        accts.push(Acct { id: first.account_id, handle, devices, members });
        if a % 100 == 99 {
            println!("enrolled {} accounts ({:.0} s)", a + 1, t.elapsed().as_secs_f64());
        }
    }

    println!("accounts enrolled ({:.0} s)", t.elapsed().as_secs_f64());
    // friend groups: everyone follows the group's hub, and each follows the next (a ring)
    let group_of = |a: usize| a / p.group;
    let hub_of = |a: usize| group_of(a) * p.group;
    let next_of = |a: usize| {
        let n = a + 1;
        (n < p.accounts && group_of(n) == group_of(a) && n != hub_of(a)).then_some(n)
    };
    let befriend = |conn: &rusqlite::Connection, f: usize, t: usize| -> String {
        let asked = follows::ask(conn, &accts[f].id, &accts[t].handle, setup).unwrap();
        must(
            ingest::op_as(
                conn,
                &accts[t].id,
                ingest::SERVER_DEVICE,
                "follow.accept",
                &format!("account:{}", accts[t].id),
                Some(&asked.id),
                json!({}),
                setup,
                None,
            )
            .unwrap(),
            "follow.accept",
        );
        asked.id
    };
    for a in 0..p.accounts {
        if a != hub_of(a) {
            befriend(&conn, a, hub_of(a));
        }
        if let Some(n) = next_of(a).filter(|_| a != hub_of(a)) {
            befriend(&conn, a, n);
        }
    }

    println!("follows made ({:.0} s)", t.elapsed().as_secs_f64());
    // spaces
    let mut spaces_v: Vec<Space> = Vec::new();
    let mut by_acct: Vec<Vec<usize>> = vec![Vec::new(); p.accounts];
    let channel_of = |conn: &rusqlite::Connection, space: &str| -> String {
        conn.query_row("SELECT id FROM channel WHERE space_id = ?1 ORDER BY created_at LIMIT 1", [space], |r| r.get(0))
            .unwrap()
    };
    let mut add_space = |conn: &rusqlite::Connection, id: &str, accounts: Vec<usize>, dm: bool, home: bool| {
        let idx = spaces_v.len();
        for a in &accounts {
            by_acct[*a].push(idx);
        }
        spaces_v.push(Space { scope: format!("space:{id}"), channel: channel_of(conn, id), accounts, dm, home });
    };
    for a in 0..p.accounts {
        let home: String = conn
            .query_row("SELECT id FROM space WHERE kind = 'internal' AND owner_account_id = ?1", [&accts[a].id], |r| {
                r.get(0)
            })
            .unwrap();
        add_space(&conn, &home, vec![a], false, true);
    }
    for hub in (0..p.accounts).step_by(p.group) {
        let others: Vec<usize> = (hub + 1..(hub + p.group).min(p.accounts)).collect();
        if others.is_empty() {
            continue;
        }
        let ids: Vec<String> = others.iter().map(|o| accts[*o].id.clone()).collect();
        let (club, _) = spaces::create(&conn, &accts[hub].id, "shared", Some("Club"), &ids, setup).unwrap();
        add_space(&conn, &club, std::iter::once(hub).chain(others.iter().copied()).collect(), false, false);
        for &i in &others {
            let Some(n) = next_of(i) else { continue };
            let (dm, _) = spaces::create(&conn, &accts[i].id, "dm", None, &[accts[n].id.clone()], setup).unwrap();
            add_space(&conn, &dm, vec![i, n], true, false);
            if i % 3 == 1 {
                let with = vec![accts[hub].id.clone(), accts[n].id.clone()];
                let (crew, _) =
                    spaces::create(&conn, &accts[i].id, "shared", Some(&format!("Crew {i}")), &with, setup).unwrap();
                add_space(&conn, &crew, vec![i, hub, n], false, false);
            }
        }
    }

    println!("spaces made ({:.0} s)", t.elapsed().as_secs_f64());
    // history, weighted to a few heavy accounts
    let weight =
        |a: usize| 1 + if a.is_multiple_of(p.group) { 5 } else { 0 } + if a.is_multiple_of(25) { 9 } else { 0 };
    let cumulative: Vec<usize> = (0..p.accounts)
        .scan(0, |acc, a| {
            *acc += weight(a);
            Some(*acc)
        })
        .collect();
    let total_weight = *cumulative.last().unwrap();
    let mut rng = Rng(0x5eed_1234_abcd_u64);
    let start = setup + 3_600_000;
    let span = 30 * 86_400_000;
    let mut last: HashMap<usize, (String, i64, usize)> = HashMap::new();
    let mut drain_secs = 0f64;
    let mut by_kind: BTreeMap<&str, (u64, f64)> = BTreeMap::new();
    let mut totals: BTreeMap<&str, (u64, f64)> = BTreeMap::new();
    conn.execute_batch("BEGIN").unwrap();
    let mut done = 0usize;
    for n in 0..p.ops {
        let at = start + (n as i64 * span) / p.ops.max(1) as i64;
        let w = rng.below(total_weight as u64) as usize;
        let a = cumulative.partition_point(|c| *c <= w);
        let mine = &by_acct[a];
        let sp = if rng.chance(50) { mine[0] } else { mine[rng.below(mine.len() as u64) as usize] };
        let space = &spaces_v[sp];
        let who = accts[a].members[rng.below(4) as usize].clone();
        let roll = rng.below(100);
        let known = last.get(&sp).cloned();
        let acct_id = accts[a].id.clone();
        let (kind, scope, entity, payload): (&str, String, String, Value) = match (roll, known) {
            (0..=1, _) => {
                let id = new_id(at as u64, rand::random());
                let e = json!([{"subject_type": "member", "subject_id": who, "level": "front", "is_primary": true}]);
                ("front.switch", format!("account:{acct_id}"), id, json!({"entries": e}))
            }
            (2..=11, Some((id, mat, _))) => (
                "read.mark",
                space.scope.clone(),
                String::new(),
                json!({"channel_id": space.channel, "message_id": id, "message_at": mat, "reader_member_id": ""}),
            ),
            (12..=21, Some((id, _, _))) => (
                "reaction.add",
                space.scope.clone(),
                id.clone(),
                json!({"target_type": "message", "target_id": id, "emoji": "💜", "member_id": who}),
            ),
            (22..=26, Some((id, _, author))) if author == a => {
                ("message.edit", space.scope.clone(), id, json!({"text": "edited", "entities": []}))
            }
            _ => {
                let id = new_id(at as u64, rand::random());
                last.insert(sp, (id.clone(), at, a));
                let text = format!("message {n} with a few words in it, like people write");
                (
                    "message.send",
                    space.scope.clone(),
                    id,
                    json!({"channel_id": space.channel, "authors": [who], "text": text, "entities": []}),
                )
            }
        };
        let entity = (!entity.is_empty()).then_some(entity);
        let one = Instant::now();
        let (ack, acc) =
            ingest::op_as(&conn, &acct_id, ingest::SERVER_DEVICE, kind, &scope, entity.as_deref(), payload, at, None)
                .unwrap();
        let e = by_kind.entry(kind).or_insert((0u64, 0f64));
        e.0 += 1;
        let secs = one.elapsed().as_secs_f64();
        e.1 += secs;
        let total = totals.entry(kind).or_insert((0, 0.0));
        total.0 += 1;
        total.1 += secs;
        assert!(acc.is_some(), "seeding {kind} was refused: {:?}", ack.error);
        done += 1;
        if n % 2000 == 1999 {
            drain_notifier(&conn, at + 3_600_000, &mut drain_secs);
            conn.execute_batch("COMMIT; BEGIN").unwrap();
        }
        if n % 20_000 == 19_999 {
            let line: Vec<String> =
                by_kind.iter().map(|(k, (c, s))| format!("{k} {:.2} ms", s * 1000.0 / (*c).max(1) as f64)).collect();
            println!(
                "seeding {} ops ({:.0} s, notifier drain so far {drain_secs:.0} s): mean over the last 20k {}",
                n + 1,
                t.elapsed().as_secs_f64(),
                line.join(", ")
            );
            by_kind.clear();
        }
        if n % 200_000 == 199_999 {
            println!("seeded {n} of {} ops ({:.0} s)", p.ops, t.elapsed().as_secs_f64());
        }
    }
    for (kind, (n, secs)) in &totals {
        println!("  seed {kind:<14} {n:>9} ops {:>8.1} s {:>8.3} ms each", secs, secs * 1000.0 / *n as f64);
    }
    drain_notifier(&conn, chorus_server::now_ms(), &mut drain_secs);
    println!("  seed notifier   {drain_secs:>8.1} s (delivering what the ops queued, in virtual time)");
    conn.execute_batch("COMMIT").unwrap();
    let total: i64 = conn.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    drop(conn);
    let bytes = std::fs::metadata(cfg.db_path()).map(|m| m.len()).unwrap_or(0);
    println!(
        "seeded {total} ops ({done} of history) for {} accounts, {} devices, {} spaces in {:.1} s; database {:.0} MB",
        p.accounts,
        accts.iter().map(|a| a.devices.len()).sum::<usize>(),
        spaces_v.len(),
        t.elapsed().as_secs_f64(),
        bytes as f64 / 1e6
    );
    Seeded { accts, spaces: spaces_v, by_acct, ops: total as usize }
}

// ─── a replica that keeps ids and digests, not ops ───────────────────────────

fn short_hash(id: &str) -> [u8; 16] {
    Sha256::digest(id.as_bytes())[..16].try_into().unwrap()
}

#[derive(Default)]
struct IdSet {
    ids: HashSet<[u8; 16]>,
    digest: Digest,
}

impl IdSet {
    fn add(&mut self, id: &str) {
        let h = short_hash(id);
        if self.ids.insert(h) {
            for (x, b) in self.digest.xor.iter_mut().zip(h) {
                *x ^= b;
            }
            self.digest.count += 1;
        }
    }
}

/// The client store of a headless device: 1 500 of them holding whole op logs would not fit in
/// memory, and what the server's work depends on is only the cursors and digests it hears.
#[derive(Default)]
struct Lite {
    epoch: Option<String>,
    cursors: HashMap<String, i64>,
    scopes: Vec<String>,
    confirmed: HashMap<String, IdSet>,
    pending: BTreeMap<String, Op>,
    rejected: BTreeMap<String, AckError>,
}

impl ClientStore for Lite {
    fn epoch(&self) -> Option<String> {
        self.epoch.clone()
    }
    fn set_epoch(&mut self, epoch: &str) {
        self.epoch = Some(epoch.into());
    }
    fn cursor(&self, scope: &str) -> i64 {
        *self.cursors.get(scope).unwrap_or(&0)
    }
    fn set_cursor(&mut self, scope: &str, seq: i64) {
        self.cursors.insert(scope.into(), seq);
    }
    fn scopes(&self) -> Vec<String> {
        self.scopes.clone()
    }
    fn set_scopes(&mut self, scopes: &[String]) {
        self.scopes = scopes.to_vec();
    }
    fn put_remote(&mut self, op: Op) {
        self.pending.remove(&op.id);
        self.rejected.remove(&op.id);
        self.confirmed.entry(op.scope.clone()).or_default().add(&op.id);
    }
    fn ack(&mut self, id: &str, _stamp: &Stamp) {
        if let Some(o) = self.pending.remove(id) {
            self.confirmed.entry(o.scope).or_default().add(id);
        }
    }
    fn reject(&mut self, id: &str, error: AckError) {
        if self.pending.contains_key(id) {
            self.rejected.insert(id.into(), error);
        }
    }
    fn pending(&self, skip: &std::collections::BTreeSet<String>, limit: usize, restore: bool) -> Vec<Op> {
        if restore {
            return Vec::new();
        }
        self.pending
            .values()
            .filter(|o| !skip.contains(&o.id) && !self.rejected.contains_key(&o.id))
            .take(limit)
            .cloned()
            .collect()
    }
    fn demote_for_restore(&mut self, _scope: &str) {}
    fn digest(&self, scope: &str) -> Digest {
        self.confirmed.get(scope).map(|s| s.digest).unwrap_or_default()
    }
    fn reset_scope(&mut self, scope: &str) {
        self.cursors.insert(scope.into(), 0);
    }
    fn evict(&mut self, scope: &str, keep: &std::collections::BTreeSet<String>) {
        let mut set = IdSet::default();
        for id in keep {
            set.add(id);
        }
        self.confirmed.insert(scope.into(), set);
    }
    fn digest_kept(&self, scope: &str, keep: &std::collections::BTreeSet<String>) -> Digest {
        let Some(have) = self.confirmed.get(scope) else { return Digest::default() };
        let mut set = IdSet::default();
        for id in keep.iter().filter(|id| have.ids.contains(&short_hash(id))) {
            set.add(id);
        }
        set.digest
    }
    fn forget(&mut self, scope: &str) {
        self.confirmed.remove(scope);
    }
    fn trim(&mut self, _window: i64) {}
    fn trim_ids(&mut self, _window: i64, _ids: &[String]) {}
    fn unaccepted(&self, id: &str) -> bool {
        self.pending.contains_key(id) && !self.rejected.contains_key(id)
    }
    fn parent_state(&self, id: &str) -> ParentState {
        // Lite keeps only the ids of confirmed ops, so it can tell a rejected or pending parent
        // from one it never had, not a confirmed one
        let Some(op) = self.pending.get(id) else { return ParentState::Unknown };
        let op_deps = chorus_core::sync::deps(op);
        let mut state = ParentState::Unknown;
        for dep in &op_deps {
            let mut dep_rejected = false;
            let mut dep_pending = false;
            for o in self.pending.values() {
                if o.id == id {
                    continue;
                }
                // the one answer to "which `(table, entity)` does this op create" (D-443), shared
                // with `MemStore::table_dep_state`, so an upsert-only parent reads `Pending` here too
                let Some(created) = chorus_core::sync::created_dep(o) else { continue };
                if created.id != dep.id || !dep.matches_table(created.table) {
                    continue;
                }
                if self.rejected.contains_key(&o.id) {
                    dep_rejected = true;
                } else {
                    dep_pending = true;
                }
            }
            if dep_rejected && !dep_pending {
                return ParentState::Rejected;
            }
            if dep_pending {
                state = ParentState::Pending;
            }
        }
        state
    }
}

// ─── devices ─────────────────────────────────────────────────────────────────

struct Report {
    pending: usize,
    rejected: usize,
    repairs: u64,
    scopes: BTreeMap<String, Digest>,
}

enum Cmd {
    Connect,
    Drop(oneshot::Sender<()>),
    Send {
        scope: String,
        channel: String,
        member: String,
        text: String,
    },
    /// An edit of one of this device's own recent messages.
    Edit,
    /// A delete of an older one of its own messages.
    Delete,
    /// Any other op: the everyday acts of steady traffic (archive, role and permission changes).
    Op {
        kind: String,
        scope: String,
        entity: String,
        payload: serde_json::Value,
    },
    PauseInbound(bool),
    Report(oneshot::Sender<Report>),
}

enum Event {
    Caught { ms: f64, ops: u64 },
    Failed(String),
}

struct World {
    base: String,
    /// While set, messages devices receive are matched with when they were sent.
    track: AtomicBool,
    sent: Mutex<HashMap<String, Instant>>,
    latency_ms: Mutex<Vec<f64>>,
    delivered: AtomicU64,
    expected: AtomicU64,
    unexpected_closes: AtomicU64,
    events: mpsc::UnboundedSender<Event>,
}

struct Device {
    world: Arc<World>,
    token: String,
    engine: ClientEngine,
    store: Lite,
    clock: HlcClock,
    sink: Option<futures_util::stream::SplitSink<Ws, Message>>,
    stream: Option<futures_util::stream::SplitStream<Ws>>,
    t0: Instant,
    welcome: Option<usize>,
    caught: usize,
    reported: bool,
    ops_in: u64,
    got: HashSet<String>,
    inbound_paused: bool,
    /// (scope, id) of the messages this device wrote, newest last, for the edits and deletes of
    /// steady traffic.
    recent: Vec<(String, String)>,
}

impl Device {
    /// A local op of any kind, in the shape the server accepts from a device.
    fn local_op(&mut self, kind: &str, scope: &str, entity: &str, payload: serde_json::Value) -> Op {
        let now = chorus_server::now_ms();
        Op {
            id: new_id(now as u64, rand::random()),
            kind: kind.into(),
            v: 1,
            scope: scope.into(),
            entity_id: Some(entity.into()),
            hlc: self.clock.tick(now as u64),
            device_at: now,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: self.store.cursor(scope),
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

    async fn send(&mut self, frames: Vec<Frame>) {
        for f in frames {
            let Some(sink) = self.sink.as_mut() else { return };
            let text = serde_json::to_string(&f).unwrap();
            if sink.send(Message::Text(text.into())).await.is_err() {
                self.drop_conn();
                return;
            }
        }
    }

    fn drop_conn(&mut self) {
        self.sink = None;
        self.stream = None;
        self.engine.on_disconnect();
    }

    async fn connect(&mut self) {
        self.t0 = Instant::now();
        let url = format!("ws://{}/api/v1/sync", self.world.base);
        let mut tries = 0u32;
        let ws = loop {
            match tokio_tungstenite::connect_async(&url).await {
                Ok((ws, _)) => break ws,
                Err(e) => {
                    tries += 1;
                    if tries > 60 {
                        let _ = self.world.events.send(Event::Failed(format!("connect: {e}")));
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(50 * u64::from(tries.min(10)))).await;
                }
            }
        };
        let (sink, stream) = ws.split();
        self.sink = Some(sink);
        self.stream = Some(stream);
        (self.welcome, self.caught, self.reported, self.ops_in) = (None, 0, false, 0);
        let clock = ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None };
        let hello = self.engine.on_connect(&mut self.store, clock, &self.token);
        self.send(vec![hello]).await;
    }

    async fn on_message(&mut self, msg: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>) {
        let Some(Ok(msg)) = msg else {
            if self.stream.is_some() {
                self.world.unexpected_closes.fetch_add(1, Relaxed);
            }
            self.drop_conn();
            return;
        };
        let Message::Text(text) = msg else {
            if matches!(msg, Message::Close(_)) {
                self.drop_conn();
            }
            return;
        };
        let Ok(f) = serde_json::from_str::<Frame>(&text) else { return };
        match &f {
            Frame::Welcome { scopes, .. } => self.welcome = Some(scopes.len()),
            Frame::Caught { .. } => self.caught += 1,
            Frame::Ops { ops, .. } => {
                self.ops_in += ops.len() as u64;
                if self.world.track.load(Relaxed) {
                    for o in ops.iter().filter(|o| o.kind == "message.send") {
                        let sent = self.world.sent.lock().unwrap().get(&o.id).copied();
                        if let Some(t) = sent
                            && self.got.insert(o.id.clone())
                        {
                            self.world.latency_ms.lock().unwrap().push(t.elapsed().as_secs_f64() * 1000.0);
                            self.world.delivered.fetch_add(1, Relaxed);
                        }
                    }
                }
            }
            Frame::Error { code, message } => {
                let _ = self.world.events.send(Event::Failed(format!("error frame {code}: {message}")));
            }
            _ => {}
        }
        let out = self.engine.on_frame(&mut self.store, f);
        self.send(out).await;
        if !self.reported && self.welcome.is_some_and(|n| self.caught >= n) {
            self.reported = true;
            let _ = self
                .world
                .events
                .send(Event::Caught { ms: self.t0.elapsed().as_secs_f64() * 1000.0, ops: self.ops_in });
        }
    }

    async fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Connect => self.connect().await,
            Cmd::Drop(done) => {
                self.drop_conn();
                let _ = done.send(());
            }
            Cmd::Send { scope, channel, member, text } => {
                let now = chorus_server::now_ms();
                let id = new_id(now as u64, rand::random());
                let op = Op {
                    id: id.clone(),
                    kind: "message.send".into(),
                    v: 1,
                    scope: scope.clone(),
                    entity_id: Some(id.clone()),
                    hlc: self.clock.tick(now as u64),
                    device_at: now,
                    tz_offset_min: 0,
                    mono: None,
                    boot_id: None,
                    time_source: TimeSource::Auto,
                    seen_seq: self.store.cursor(&scope),
                    member_id: None,
                    payload: json!({"channel_id": channel, "authors": [member], "text": text, "entities": []}),
                    seq: None,
                    account_id: None,
                    device_id: None,
                    occurred_at: None,
                    received_at: None,
                    unit: Vec::new(),
                };
                if self.world.track.load(Relaxed) {
                    self.world.sent.lock().unwrap().insert(id.clone(), Instant::now());
                }
                self.recent.push((scope.clone(), id.clone()));
                if self.recent.len() > 32 {
                    self.recent.remove(0);
                }
                self.store.pending.insert(id, op);
                let out = self.engine.pump(&self.store);
                self.send(out).await;
            }
            Cmd::Edit => {
                if let Some((scope, id)) = self.recent.last().cloned() {
                    let op = self.local_op(
                        "message.edit",
                        &scope,
                        &id,
                        json!({"message_id": id, "text": "edited", "entities": []}),
                    );
                    self.store.pending.insert(op.id.clone(), op);
                    let out = self.engine.pump(&self.store);
                    self.send(out).await;
                }
            }
            Cmd::Delete => {
                // an older message, so the edit above is not the one removed
                let pick = if self.recent.len() > 2 { self.recent.len() / 2 } else { 0 };
                if let Some((scope, id)) = self.recent.get(pick).cloned() {
                    let op = self.local_op("message.delete", &scope, &id, json!({}));
                    self.store.pending.insert(op.id.clone(), op);
                    let out = self.engine.pump(&self.store);
                    self.send(out).await;
                }
            }
            Cmd::Op { kind, scope, entity, payload } => {
                let op = self.local_op(&kind, &scope, &entity, payload);
                self.store.pending.insert(op.id.clone(), op);
                let out = self.engine.pump(&self.store);
                self.send(out).await;
            }
            Cmd::PauseInbound(paused) => self.inbound_paused = paused,
            Cmd::Report(to) => {
                let _ = to.send(Report {
                    pending: self.store.pending.len() - self.store.rejected.len(),
                    rejected: self.store.rejected.len(),
                    repairs: self.engine.repairs,
                    scopes: self.store.scopes.iter().map(|s| (s.clone(), self.store.digest(s))).collect(),
                });
            }
        }
    }
}

async fn next_message(
    stream: &mut Option<futures_util::stream::SplitStream<Ws>>,
    paused: bool,
) -> Option<Result<Message, tokio_tungstenite::tungstenite::Error>> {
    if paused {
        return std::future::pending().await;
    }
    match stream {
        Some(s) => s.next().await,
        None => std::future::pending().await,
    }
}

fn spawn_device(world: Arc<World>, idx: usize, device_id: &str, token: String) -> mpsc::UnboundedSender<Cmd> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Cmd>();
    let mut d = Device {
        world,
        token,
        engine: ClientEngine::new(device_id),
        store: Lite::default(),
        clock: HlcClock::new(0xc000_0000 + idx as u32),
        sink: None,
        stream: None,
        t0: Instant::now(),
        welcome: None,
        caught: 0,
        reported: false,
        ops_in: 0,
        got: HashSet::new(),
        inbound_paused: false,
        recent: Vec::new(),
    };
    tokio::spawn(async move {
        loop {
            tokio::select! {
                cmd = rx.recv() => match cmd { Some(c) => d.command(c).await, None => break },
                msg = next_message(&mut d.stream, d.inbound_paused) => d.on_message(msg).await,
            }
        }
    });
    tx
}

// ─── measuring ───────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct H {
    buckets: Vec<(f64, f64)>,
    sum: f64,
    count: f64,
}

impl H {
    fn of(m: &BTreeMap<String, f64>, name: &str, labels: &str) -> H {
        let prefix =
            if labels.is_empty() { format!("{name}_bucket{{le=\"") } else { format!("{name}_bucket{{{labels},le=\"") };
        let mut buckets: Vec<(f64, f64)> = m
            .iter()
            .filter_map(|(k, v)| {
                let le = k.strip_prefix(&prefix)?.trim_end_matches("\"}");
                Some((if le == "+Inf" { f64::INFINITY } else { le.parse().ok()? }, *v))
            })
            .collect();
        buckets.sort_by(|a, b| a.0.total_cmp(&b.0));
        let suffix = if labels.is_empty() { String::new() } else { format!("{{{labels}}}") };
        H {
            buckets,
            sum: m.get(&format!("{name}_sum{suffix}")).copied().unwrap_or(0.0),
            count: m.get(&format!("{name}_count{suffix}")).copied().unwrap_or(0.0),
        }
    }

    fn minus(&self, before: &H) -> H {
        let mut out = self.clone();
        for (i, b) in out.buckets.iter_mut().enumerate() {
            b.1 -= before.buckets.get(i).map_or(0.0, |x| x.1);
        }
        out.sum -= before.sum;
        out.count -= before.count;
        out
    }

    fn plus(&self, other: &H) -> H {
        if self.buckets.is_empty() {
            return other.clone();
        }
        let mut out = self.clone();
        for (i, b) in out.buckets.iter_mut().enumerate() {
            b.1 += other.buckets.get(i).map_or(0.0, |x| x.1);
        }
        out.sum += other.sum;
        out.count += other.count;
        out
    }

    /// Upper bound of the bucket holding the q-th observation, in the metric's unit.
    fn q(&self, q: f64) -> f64 {
        if self.count <= 0.0 {
            return 0.0;
        }
        let want = (self.count * q).ceil().max(1.0);
        let finite = self.buckets.iter().rfind(|b| b.0.is_finite()).map_or(0.0, |b| b.0);
        self.buckets.iter().find(|b| b.1 >= want).map_or(finite, |b| if b.0.is_finite() { b.0 } else { finite })
    }

    fn mean(&self) -> f64 {
        if self.count > 0.0 { self.sum / self.count } else { 0.0 }
    }
}

const CLASSES: [&str; 7] = ["catchup", "ingest", "rest_read", "rest_write", "notifier", "blob", "other"];

fn pct(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[((v.len() as f64 * q).ceil() as usize).clamp(1, v.len()) - 1]
}

#[derive(Default)]
struct Row {
    name: String,
    what: String,
    wall_s: f64,
    /// The scenario's own latency: p50, p95, p99, max in ms
    lat: [f64; 4],
    lat_label: String,
    /// lock numbers from the server's metrics delta
    busy_pct: f64,
    wait_p50_ms: f64,
    wait_p95_ms: f64,
    wait_p99_ms: f64,
    hold_p95_ms: f64,
    by_class: Vec<(String, f64, f64, f64, f64)>,
    readers_by_class: Vec<(String, f64, f64, f64, f64)>,
    digests_filtered: (f64, f64),
    digests_plain: (f64, f64),
    fanout: (f64, f64, f64),
    queue_high: f64,
    rss_mb: Option<f64>,
    extra: Vec<(String, f64)>,
}

struct Rig {
    p: Params,
    seeded: Seeded,
    server: ServerProc,
    http: reqwest::Client,
    admin: String,
    world: Arc<World>,
    events: mpsc::UnboundedReceiver<Event>,
    devs: Arc<Vec<mpsc::UnboundedSender<Cmd>>>,
    /// device index → account index
    owner: Vec<usize>,
    rng: Rng,
    rows: Vec<Row>,
    /// Steady traffic's admin-shaped acts: (scope, spare channel, owner's device).
    noise: Option<(String, String, usize)>,
    ticks: u64,
}

fn peak_rss_mb(pid: u32) -> Option<f64> {
    #[cfg(windows)]
    {
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &format!("(Get-Process -Id {pid}).PeakWorkingSet64")])
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().ok()? / 1e6)
    }
    #[cfg(not(windows))]
    {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let kb: f64 = status.lines().find(|l| l.starts_with("VmHWM:"))?.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024.0 / 1e6)
    }
}

/// Restrict only the real server to one logical CPU; put all harness threads on the rest.
/// This is a CPU shape, not a RAM limit: exceeding the VPS's 955 MB remains visible.
fn pin_vps(server: u32) {
    let harness = std::process::id();
    #[cfg(windows)]
    let mut cmd = {
        let script = format!(
            r#"
            $ErrorActionPreference='Stop'
            $h=Get-Process -Id {harness}
            $s=Get-Process -Id {server}
            $allowed=[int64]$h.ProcessorAffinity
            $one=$allowed -band (-$allowed)
            $rest=$allowed -bxor $one
            if ($rest -eq 0) {{ throw 'VPS load needs at least two available CPUs' }}
            $s.ProcessorAffinity=[IntPtr]$one
            $h.ProcessorAffinity=[IntPtr]$rest
            if ([int64]$s.ProcessorAffinity -ne $one -or [int64]$h.ProcessorAffinity -ne $rest) {{ throw 'affinity did not stick' }}
            Write-Output "VPS affinity: server=$one, harness=$rest"
        "#
        );
        let mut c = std::process::Command::new("powershell");
        c.args(["-NoProfile", "-Command", &script]);
        c
    };
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let allowed =
            status.lines().find(|l| l.starts_with("Cpus_allowed_list:")).unwrap().split_whitespace().nth(1).unwrap();
        let mut cpus = Vec::new();
        for range in allowed.split(',') {
            let (lo, hi) = range.split_once('-').unwrap_or((range, range));
            cpus.extend(lo.parse::<u32>().unwrap()..=hi.parse::<u32>().unwrap());
        }
        assert!(cpus.len() > 1, "VPS load needs at least two available CPUs");
        let one = cpus.remove(0).to_string();
        let rest = cpus.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let out = std::process::Command::new("taskset").args(["-apc", &rest, &harness.to_string()]).output().unwrap();
        assert!(out.status.success(), "taskset harness: {}", String::from_utf8_lossy(&out.stderr));
        let mut c = std::process::Command::new("taskset");
        c.args(["-apc", &one, &server.to_string()]);
        c
    };
    #[cfg(not(any(windows, target_os = "linux")))]
    compile_error!("VPS-shaped load affinity is implemented on Windows and Linux");
    let out = cmd.output().expect("set VPS processor affinity");
    assert!(out.status.success(), "VPS affinity failed: {}", String::from_utf8_lossy(&out.stderr));
    println!("{}", String::from_utf8_lossy(&out.stdout).trim());
}

impl Rig {
    async fn scrape(&self) -> BTreeMap<String, f64> {
        let r = self
            .http
            .get(format!("http://{}/api/v1/metrics", self.server.base()))
            .bearer_auth(&self.admin)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "/metrics");
        metrics::parse(&r.text().await.unwrap())
    }

    /// Fill a row's server-side numbers from the metrics change between two scrapes.
    fn fill(&self, row: &mut Row, before: &BTreeMap<String, f64>, after: &BTreeMap<String, f64>) {
        let mut wait_all = H::default();
        let mut hold_all = H::default();
        for c in CLASSES {
            let l = format!("class=\"{c}\"");
            let w = H::of(after, "chorus_db_lock_wait_seconds", &l).minus(&H::of(
                before,
                "chorus_db_lock_wait_seconds",
                &l,
            ));
            let h = H::of(after, "chorus_db_lock_hold_seconds", &l).minus(&H::of(
                before,
                "chorus_db_lock_hold_seconds",
                &l,
            ));
            if h.count > 0.0 || w.count > 0.0 {
                row.by_class.push((c.into(), h.sum, w.q(0.95) * 1000.0, h.q(0.95) * 1000.0, h.count));
            }
            wait_all = wait_all.plus(&w);
            hold_all = hold_all.plus(&h);
            let w = H::of(after, "chorus_db_reader_wait_seconds", &l).minus(&H::of(
                before,
                "chorus_db_reader_wait_seconds",
                &l,
            ));
            let h = H::of(after, "chorus_db_reader_hold_seconds", &l).minus(&H::of(
                before,
                "chorus_db_reader_hold_seconds",
                &l,
            ));
            if h.count > 0.0 || w.count > 0.0 {
                row.readers_by_class.push((c.into(), h.sum, w.q(0.95) * 1000.0, h.q(0.95) * 1000.0, h.count));
            }
        }
        row.busy_pct = if row.wall_s > 0.0 { hold_all.sum / row.wall_s * 100.0 } else { 0.0 };
        row.wait_p50_ms = wait_all.q(0.5) * 1000.0;
        row.wait_p95_ms = wait_all.q(0.95) * 1000.0;
        row.wait_p99_ms = wait_all.q(0.99) * 1000.0;
        row.hold_p95_ms = hold_all.q(0.95) * 1000.0;
        let d = |m: &BTreeMap<String, f64>, k: &str| H::of(m, "chorus_digest_seconds", &format!("kind=\"{k}\""));
        let f = d(after, "filtered").minus(&d(before, "filtered"));
        let pl = d(after, "plain").minus(&d(before, "plain"));
        row.digests_filtered = (f.count, f.mean() * 1000.0);
        row.digests_plain = (pl.count, pl.mean() * 1000.0);
        let fo = H::of(after, "chorus_fanout_seconds", "").minus(&H::of(before, "chorus_fanout_seconds", ""));
        let peers = H::of(after, "chorus_fanout_peers", "").minus(&H::of(before, "chorus_fanout_peers", ""));
        row.fanout = (fo.count, fo.mean() * 1000.0, peers.mean());
        row.queue_high = after.get("chorus_socket_queue_depth_high_water").copied().unwrap_or(0.0);
        let grew = |k: &str| after.get(k).copied().unwrap_or(0.0) - before.get(k).copied().unwrap_or(0.0);
        row.extra.push((
            "hello_ms_mean".into(),
            (H::of(after, "chorus_hello_seconds", "").minus(&H::of(before, "chorus_hello_seconds", ""))).mean()
                * 1000.0,
        ));
        row.extra.push(("catchup_ops_sent".into(), grew("chorus_catchup_ops_sent_total")));
        row.extra.push(("ops_accepted".into(), grew("chorus_ops_total{result=\"accepted\"}")));
        for result in ["cached", "recomputed", "dropped"] {
            row.extra
                .push((format!("digests_{result}"), grew(&format!("chorus_digests_total{{result=\"{result}\"}}"))));
        }
        println!("scenario {}: {:.2} s, latency p95 {:.1} ms", row.name, row.wall_s, row.lat[1]);
    }

    async fn wait_caught(&mut self, n: usize, what: &str) -> Vec<(f64, u64)> {
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(1800);
        while out.len() < n {
            let ev = tokio::time::timeout(deadline - Instant::now().min(deadline), self.events.recv())
                .await
                .unwrap_or_else(|_| panic!("{what}: {} of {n} devices caught up before the deadline", out.len()))
                .unwrap();
            match ev {
                Event::Caught { ms, ops } => out.push((ms, ops)),
                Event::Failed(why) => panic!("{what}: a device failed: {why}"),
            }
        }
        out
    }

    async fn connect_wave(&mut self, devs: &[usize], what: &str) -> (Vec<f64>, u64) {
        for d in devs {
            self.devs[*d].send(Cmd::Connect).unwrap();
        }
        let got = self.wait_caught(devs.len(), what).await;
        (got.iter().map(|g| g.0).collect(), got.iter().map(|g| g.1).sum())
    }

    async fn drop_all(&mut self) {
        let mut waits = Vec::new();
        for d in self.devs.iter() {
            let (tx, rx) = oneshot::channel();
            d.send(Cmd::Drop(tx)).unwrap();
            waits.push(rx);
        }
        for w in waits {
            let _ = w.await;
        }
        // let the server notice every close before the next scenario's numbers start
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    async fn report(&self) -> Vec<Report> {
        let mut waits = Vec::new();
        for d in self.devs.iter() {
            let (tx, rx) = oneshot::channel();
            d.send(Cmd::Report(tx)).unwrap();
            waits.push(rx);
        }
        let mut out = Vec::new();
        for w in waits {
            out.push(w.await.unwrap());
        }
        out
    }

    /// Empty outboxes only prove that authors received their acks. Other sockets may still be
    /// draining catch-up or fan-out. Compare every replica to a consistent server snapshot, and
    /// require two matching rounds with the same server generation. Do not pull/reconnect here:
    /// that would hide a missing live delivery behind a successful catch-up.
    async fn settle(&self) -> usize {
        let conn = rusqlite::Connection::open_with_flags(
            self.server.data.last().unwrap().join("chorus.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        conn.busy_timeout(Duration::from_secs(30)).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let start = Instant::now();
        let mut generation = None;
        let mut expected = Vec::new();
        let mut matched = false;
        let mut rounds = 0;
        let mut lagged = 0;
        loop {
            let reports =
                tokio::time::timeout_at(deadline, self.report()).await.expect("settle: device report timed out");
            conn.execute_batch("BEGIN").unwrap();
            let seq: i64 = conn.query_row("SELECT coalesce(max(seq), 0) FROM op", [], |r| r.get(0)).unwrap();
            let unchanged = generation == Some(seq);
            if !unchanged {
                expected.clear();
                let verified =
                    chorus_server::digests::verify(&conn).expect("load: stored digests must equal full recomputes");
                println!("verified {verified} stored scope/account digests against full recomputes at seq {seq}");
                assert!(verified > 0, "load: no stored digest was checked; the cache was empty at verification");
                for a in &self.seeded.accts {
                    let scopes = chorus_server::access::scope::scopes_of(&conn, &a.id).unwrap();
                    let digests: BTreeMap<String, Digest> = scopes
                        .into_iter()
                        .map(|s| {
                            let d = chorus_server::access::read::visible_digest_in(&conn, &a.id, &s, None).unwrap();
                            (s, d)
                        })
                        .collect();
                    expected.push(digests);
                }
                generation = Some(seq);
            }
            conn.execute_batch("COMMIT").unwrap();
            let mut pending = 0;
            let mut different = 0;
            let mut first = String::new();
            for (d, r) in reports.iter().enumerate() {
                assert_eq!(r.rejected, 0, "device {d} had ops rejected");
                assert_eq!(r.repairs, 0, "device {d}: a digest check failed and the scope was repaired");
                pending += r.pending;
                let target = &expected[self.owner[d]];
                if r.scopes != *target {
                    different += 1;
                    if first.is_empty() {
                        let scope =
                            target.keys().chain(r.scopes.keys()).find(|s| r.scopes.get(*s) != target.get(*s)).unwrap();
                        first = format!(
                            "device {d}, account {}, {scope}: {:?} != server {:?}",
                            self.owner[d],
                            r.scopes.get(scope),
                            target.get(scope)
                        );
                    }
                }
            }
            rounds += 1;
            let complete = pending == 0 && different == 0;
            assert!(
                tokio::time::Instant::now() < deadline,
                "convergence deadline: {pending} pending, {different} devices differ; {first}"
            );
            if complete && matched && unchanged {
                assert_eq!(
                    self.world.unexpected_closes.load(Relaxed),
                    0,
                    "the server closed sockets it shouldn't have"
                );
                let checked: usize = expected.iter().map(BTreeMap::len).sum();
                println!(
                    "verified every device against {checked} (account, scope) server digests, stable across two rounds; settle {:.2} s, {rounds} rounds, {lagged} lagging rounds (no pulls)",
                    start.elapsed().as_secs_f64()
                );
                return lagged;
            }
            matched = complete;
            if !complete {
                lagged += 1;
                if lagged <= 3 {
                    println!("settle round {rounds}: {pending} pending, {different} devices differ; {first}");
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// One tick's worth of messages from random online devices into shared spaces and DMs, plus the
    /// everyday acts a real fleet also performs: edits and deletes of its own messages, and now and
    /// then a channel archive, a role definition and a space permission change (OPS.md, "Load
    /// mode", states the rates). None of them changes what anyone may see, so `settle`'s digest and
    /// zero-repair checks stay meaningful; what they exercise is the digest invalidation they cause.
    fn send_some(&mut self, n: usize) {
        for _ in 0..n {
            let d = self.rng.below(self.owner.len() as u64) as usize;
            let a = self.owner[d];
            let choices: Vec<usize> =
                self.seeded.by_acct[a].iter().copied().filter(|s| !self.seeded.spaces[*s].home).collect();
            let Some(&sp) = choices.get(self.rng.below(choices.len().max(1) as u64) as usize) else { continue };
            let space = &self.seeded.spaces[sp];
            let recipients: usize =
                space.accounts.iter().map(|x| self.owner.iter().filter(|o| **o == *x).count()).sum::<usize>() - 1;
            self.world.expected.fetch_add(recipients as u64, Relaxed);
            let member = self.seeded.accts[a].members[self.rng.below(4) as usize].clone();
            let text = format!("load {}", self.rng.below(1_000_000));
            self.devs[d]
                .send(Cmd::Send { scope: space.scope.clone(), channel: space.channel.clone(), member, text })
                .unwrap();
            // 5% of sends are followed by an edit of one of this device's own recent messages, and
            // 1% by a delete of an older one.
            if self.rng.chance(5) {
                self.devs[d].send(Cmd::Edit).unwrap();
            }
            if self.rng.chance(1) {
                self.devs[d].send(Cmd::Delete).unwrap();
            }
        }
        self.churn();
    }

    /// The occasional admin-shaped act: a custom role redefined and a permission nobody's visibility
    /// reads denied again every two minutes of steady traffic, and a spare channel archived and
    /// unarchived every three. Rare on purpose: each one drops the digest rows of that space's
    /// members by design, so a frequent one would refold a large scope for every account in it, over
    /// and over (the first draft did that every 5 s and starved a one-core run).
    fn churn(&mut self) {
        self.ticks += 1;
        let Some(noise) = self.noise.clone() else { return };
        let (scope, channel, dev) = noise;
        if self.ticks.is_multiple_of(2_400) {
            self.devs[dev]
                .send(Cmd::Op {
                    kind: "space.set_roles".into(),
                    scope: scope.clone(),
                    entity: scope.strip_prefix("space:").unwrap_or_default().to_string(),
                    payload: json!({"roles":[{"id":"load","name":"Load","perms":["view"]}]}),
                })
                .unwrap();
            self.devs[dev]
                .send(Cmd::Op {
                    kind: "space.set_permission".into(),
                    scope: scope.clone(),
                    entity: scope.strip_prefix("space:").unwrap_or_default().to_string(),
                    payload: json!({"target_type":"role","target_id":"everyone","allow":[],"deny":["pin"]}),
                })
                .unwrap();
        }
        if self.ticks.is_multiple_of(3_600) {
            let kind = if (self.ticks / 3_600) % 2 == 1 { "channel.archive" } else { "channel.unarchive" };
            self.devs[dev].send(Cmd::Op { kind: kind.into(), scope, entity: channel, payload: json!({}) }).unwrap();
        }
    }

    async fn traffic(&mut self, seconds: f64) {
        let ticks = (seconds * 20.0) as u64;
        let per_tick = (self.p.rate as f64 / 20.0).max(0.05);
        let mut owed = 0.0;
        let start = Instant::now();
        for t in 0..ticks {
            owed += per_tick;
            let n = owed.floor() as usize;
            owed -= n as f64;
            self.send_some(n);
            tokio::time::sleep_until(tokio::time::Instant::from_std(start + Duration::from_millis(50 * (t + 1)))).await;
        }
    }

    async fn settle_delivery(&self, what: &str) {
        let end = Instant::now() + Duration::from_secs(60);
        while self.world.delivered.load(Relaxed) < self.world.expected.load(Relaxed) {
            assert!(
                Instant::now() < end,
                "{what}: {} of {} deliveries arrived",
                self.world.delivered.load(Relaxed),
                self.world.expected.load(Relaxed)
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// REST reads of the kinds the apps make on opening a chat, a profile and a follow.
async fn reads(
    http: reqwest::Client,
    base: String,
    token: String,
    urls: Vec<(&'static str, String)>,
    stop: Arc<AtomicBool>,
    min_rounds: usize,
) -> BTreeMap<&'static str, Vec<f64>> {
    let mut out: BTreeMap<&'static str, Vec<f64>> = BTreeMap::new();
    let mut rounds = 0;
    while !stop.load(Relaxed) || rounds < min_rounds {
        for (name, path) in &urls {
            if stop.load(Relaxed) && rounds >= min_rounds {
                break;
            }
            let t = Instant::now();
            let r = http.get(format!("http://{base}/api/v1{path}")).bearer_auth(&token).send().await.unwrap();
            let status = r.status();
            let _ = r.bytes().await;
            assert!(status.is_success(), "{name} {path}: {status}");
            out.entry(name).or_default().push(t.elapsed().as_secs_f64() * 1000.0);
        }
        rounds += 1;
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    out
}

/// Eight independent samplers give the short b/d overlap enough observations for a useful
/// tail. Idle uses the same concurrency. During b there is no minimum after the stop signal:
/// only requests begun while b is running (plus their in-flight completions) count.
async fn parallel_reads(
    http: reqwest::Client,
    base: String,
    token: String,
    urls: Vec<(&'static str, String)>,
    stop: Arc<AtomicBool>,
    min_rounds: usize,
) -> BTreeMap<&'static str, Vec<f64>> {
    let tasks: Vec<_> = (0..8)
        .map(|_| tokio::spawn(reads(http.clone(), base.clone(), token.clone(), urls.clone(), stop.clone(), min_rounds)))
        .collect();
    let mut out: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for task in tasks {
        for (route, samples) in task.await.unwrap() {
            out.entry(route).or_default().extend(samples);
        }
    }
    out
}

// ─── the run ─────────────────────────────────────────────────────────────────

async fn run(p: Params, exercise_delayed_inbound: bool) {
    let t_all = Instant::now();
    let mut cfg = Config::default();
    let root = p.dir.clone();
    // Never overwrite a previous run or accidentally copy a kept seed onto itself.
    std::fs::create_dir(&root).expect("CHORUS_LOAD_DIR must be a new run directory");
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    cfg.server.data_dir = data.clone();
    let seeded = match std::env::var("CHORUS_LOAD_SEED_DIR").map(PathBuf::from) {
        // a pristine seeded database kept between runs: copied into this run's directory, so the
        // run's own writes never touch it, and later runs start from the same data
        Ok(keep) => {
            let meta = keep.join("seeded.json");
            if !meta.exists() {
                let mut seed_cfg = Config::default();
                seed_cfg.server.data_dir = keep.join("data");
                assert!(!seed_cfg.db_path().exists(), "a seed database without seeded.json must not be overwritten");
                std::fs::create_dir_all(&seed_cfg.server.data_dir).unwrap();
                let s = seed(&p, &seed_cfg);
                std::fs::write(&meta, s.to_json().to_string()).unwrap();
            } else {
                println!("reusing the seeded database in {}", keep.display());
            }
            let s = Seeded::from_json(&serde_json::from_slice(&std::fs::read(&meta).unwrap()).unwrap());
            assert_eq!(s.accts.len(), p.accounts, "seed account count differs from this run");
            assert_eq!(
                s.accts.iter().map(|a| a.devices.len()).sum::<usize>(),
                p.devices,
                "seed device count differs from this run"
            );
            std::fs::copy(keep.join("data").join("chorus.db"), data.join("chorus.db")).unwrap();
            s
        }
        Err(_) => seed(&p, &cfg),
    };
    if std::env::var("CHORUS_LOAD_SEED_ONLY").is_ok() {
        return;
    }

    let extra = if p.vps { "metrics = true\nworker_threads = 1\n" } else { "metrics = true\n" };
    let mut server = ServerProc::with_data(root.clone(), data.clone(), extra);
    let startup = Instant::now();
    let pending = {
        let copy =
            rusqlite::Connection::open_with_flags(data.join("chorus.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        chorus_server::db::pending_migrations(&copy).unwrap() > 0
    };
    if pending {
        // Upgrade the disposable copy before the socket-start deadline. Large old seeds need
        // a real pre-migration backup; its cost is reported separately from all scenarios.
        let upgrade = Instant::now();
        let result = server.cli(&["migrate"]);
        println!(
            "copied database migration including backup/backfill: {:.3} s; {}",
            upgrade.elapsed().as_secs_f64(),
            result.trim()
        );
    }
    server.start().await;
    println!("server startup including copied-database upgrade: {:.3} s", startup.elapsed().as_secs_f64());
    if p.vps {
        pin_vps(server.child.as_ref().unwrap().id());
    }
    let http = reqwest::Client::builder().timeout(Duration::from_secs(120)).pool_max_idle_per_host(4).build().unwrap();
    let (events_tx, events) = mpsc::unbounded_channel();
    let world = Arc::new(World {
        base: server.base(),
        track: AtomicBool::new(false),
        sent: Mutex::new(HashMap::new()),
        latency_ms: Mutex::new(Vec::new()),
        delivered: AtomicU64::new(0),
        expected: AtomicU64::new(0),
        unexpected_closes: AtomicU64::new(0),
        events: events_tx,
    });
    let mut devs = Vec::new();
    let mut owner = Vec::new();
    for (a, acct) in seeded.accts.iter().enumerate() {
        for (id, token) in &acct.devices {
            devs.push(spawn_device(world.clone(), devs.len(), id, token.clone()));
            owner.push(a);
        }
    }
    let admin = seeded.accts[0].devices[0].1.clone();
    let mut rig = Rig {
        p,
        seeded,
        server,
        http,
        admin,
        world,
        events,
        devs: Arc::new(devs),
        owner,
        rng: Rng(0x10ad_10ad_10ad_u64),
        rows: Vec::new(),
        noise: None,
        ticks: 0,
    };
    let n = rig.devs.len();
    println!("server up; {n} devices, {} ops in the log", rig.seeded.ops);
    let all: Vec<usize> = (0..n).collect();

    // cold: the whole fleet syncs from nothing, in waves
    let before = rig.scrape().await;
    let t = Instant::now();
    let (mut lat, mut ops) = (Vec::new(), 0);
    for wave in all.chunks(rig.p.wave) {
        let (l, o) = rig.connect_wave(wave, "cold sync").await;
        lat.extend(l);
        ops += o;
    }
    let after = rig.scrape().await;
    let mut row = Row {
        name: "cold".into(),
        what: format!("{n} devices sync from nothing, waves of {}", rig.p.wave.min(n)),
        wall_s: t.elapsed().as_secs_f64(),
        lat_label: "per-device catch-up ms".into(),
        ..Default::default()
    };
    row.lat = [pct(&mut lat, 0.5), pct(&mut lat, 0.95), pct(&mut lat, 0.99), pct(&mut lat, 1.0)];
    row.extra.push(("ops_received".into(), ops as f64));
    rig.fill(&mut row, &before, &after);
    row.rss_mb = rig.server.child.as_ref().and_then(|c| peak_rss_mb(c.id()));
    rig.rows.push(row);
    println!("cold sync of {n} devices: {:.1} s", t.elapsed().as_secs_f64());

    // a: connect storm with current replicas
    rig.drop_all().await;
    let before = rig.scrape().await;
    let t = Instant::now();
    let (mut lat, _) = rig.connect_wave(&all, "connect storm").await;
    let wall = t.elapsed().as_secs_f64();
    let after = rig.scrape().await;
    let mut row = Row {
        name: "a".into(),
        what: format!("connect storm: {n} devices at once, replicas current"),
        wall_s: wall,
        lat_label: "per-device ms to caught up".into(),
        ..Default::default()
    };
    row.lat = [pct(&mut lat, 0.5), pct(&mut lat, 0.95), pct(&mut lat, 0.99), pct(&mut lat, 1.0)];
    rig.fill(&mut row, &before, &after);
    rig.rows.push(row);

    // A spare channel in the big shared space, so steady traffic can archive and unarchive one
    // without touching what the REST samplers read; its space's owner performs the admin acts.
    {
        let club = rig
            .seeded
            .spaces
            .iter()
            .position(|s| s.accounts.len() > 2 && !s.dm && !s.home && s.accounts.contains(&1))
            .expect("a shared space with several accounts");
        let owner = rig.seeded.spaces[club].accounts[0];
        let dev = (0..rig.owner.len()).find(|d| rig.owner[*d] == owner).unwrap();
        let scope = rig.seeded.spaces[club].scope.clone();
        let space_id = scope.strip_prefix("space:").unwrap_or_default().to_string();
        let channel = new_id(chorus_server::now_ms() as u64, rand::random());
        rig.devs[dev]
            .send(Cmd::Op {
                kind: "channel.create".into(),
                scope: scope.clone(),
                entity: channel.clone(),
                payload: json!({"space_id": space_id, "kind": "text", "name": "noise"}),
            })
            .unwrap();
        rig.noise = Some((scope, channel, dev));
    }

    // c: steady state
    let before = rig.scrape().await;
    rig.world.track.store(true, Relaxed);
    let t = Instant::now();
    let seconds = rig.p.seconds as f64;
    rig.traffic(seconds).await;
    rig.settle_delivery("steady state").await;
    let wall = t.elapsed().as_secs_f64();
    let after = rig.scrape().await;
    let mut lat = std::mem::take(&mut *rig.world.latency_ms.lock().unwrap());
    let mut row = Row {
        name: "c".into(),
        what: format!("steady state: {} msgs/s for {} s into shared spaces and DMs", rig.p.rate, rig.p.seconds),
        wall_s: wall,
        lat_label: "send to receive ms".into(),
        ..Default::default()
    };
    row.lat = [pct(&mut lat, 0.5), pct(&mut lat, 0.95), pct(&mut lat, 0.99), pct(&mut lat, 1.0)];
    row.extra.push(("deliveries".into(), lat.len() as f64));
    rig.fill(&mut row, &before, &after);
    rig.rows.push(row);

    // b + d: a new device of the heaviest account catches up while others stay live and REST reads run
    let urls: Vec<(&'static str, String)> = {
        let club = rig
            .seeded
            .spaces
            .iter()
            .find(|s| s.accounts.len() > 2 && !s.dm && !s.home && s.accounts.contains(&1))
            .unwrap();
        vec![
            ("channel_page", format!("/channels/{}/messages?limit=50", club.channel)),
            ("profile", format!("/profiles/{}", rig.seeded.accts[1].members[0])),
            ("follower_view", format!("/accounts/{}/view", rig.seeded.accts[0].id)),
        ]
    };
    let reader = rig.seeded.accts[1].devices[0].1.clone();
    let idle_stop = Arc::new(AtomicBool::new(true));
    let mut idle =
        parallel_reads(rig.http.clone(), rig.server.base(), reader.clone(), urls.clone(), idle_stop, 30).await;
    let heavy = rig.seeded.accts[0].devices[0].1.clone();
    let code: Value = rig
        .http
        .post(format!("http://{}/api/v1/devices/invite", rig.server.base()))
        .bearer_auth(&heavy)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let enrolled: Value = rig
        .http
        .post(format!("http://{}/api/v1/auth/redeem", rig.server.base()))
        .json(&json!({"code": code["code"], "device": {"name": "new", "platform": "cli", "public_key": pubkey(250)}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let before = rig.scrape().await;
    let mut wall = 0.0;
    let mut lat = Vec::new();
    let mut received = 0;
    let mut during: BTreeMap<_, Vec<_>> = BTreeMap::new();
    // Each trial starts with an empty local store for the same newly enrolled device. This
    // repeats the real catch-up window, rather than counting idle requests after it has ended.
    for _ in 0..rig.p.rest_trials {
        let new_dev = spawn_device(
            rig.world.clone(),
            n,
            enrolled["device_id"].as_str().expect("the new device enrolled"),
            enrolled["session"].as_str().unwrap().into(),
        );
        let stop = Arc::new(AtomicBool::new(false));
        let read_task = tokio::spawn(parallel_reads(
            rig.http.clone(),
            rig.server.base(),
            reader.clone(),
            urls.clone(),
            stop.clone(),
            0,
        ));
        let t = Instant::now();
        new_dev.send(Cmd::Connect).unwrap();
        let mut caught = None;
        while caught.is_none() {
            rig.traffic(0.5).await;
            while let Ok(ev) = rig.events.try_recv() {
                match ev {
                    Event::Caught { ms, ops } => caught = Some((ms, ops)),
                    Event::Failed(why) => panic!("the new device failed: {why}"),
                }
            }
            assert!(t.elapsed() < Duration::from_secs(1800), "the new device never caught up");
        }
        wall += t.elapsed().as_secs_f64();
        stop.store(true, Relaxed);
        for (route, samples) in read_task.await.unwrap() {
            during.entry(route).or_default().extend(samples);
        }
        let (ms, ops) = caught.unwrap();
        lat.push(ms);
        received += ops;
        drop(new_dev);
        rig.settle_delivery("steady state during the catch-up").await;
    }
    let after = rig.scrape().await;
    let mut row = Row {
        name: "b".into(),
        what: format!(
            "{} empty-replica catch-ups of the newly enrolled heavy device while others stay live",
            rig.p.rest_trials
        ),
        wall_s: wall,
        lat_label: "per-trial fresh catch-up ms; wall sums active windows".into(),
        ..Default::default()
    };
    row.lat = [pct(&mut lat, 0.5), pct(&mut lat, 0.95), pct(&mut lat, 0.99), pct(&mut lat, 1.0)];
    row.extra.push(("ops_received".into(), received as f64));
    row.extra.push(("rest_trials".into(), rig.p.rest_trials as f64));
    row.extra.push(("wall_per_trial_s".into(), wall / rig.p.rest_trials as f64));
    rig.fill(&mut row, &before, &after);
    rig.rows.push(row);
    for (name, idle_v) in idle.iter_mut() {
        let dur = during.get_mut(name).unwrap();
        let mut row = Row {
            name: format!("d:{name}"),
            what: format!("REST {name} during (b); idle p50/p95 ms in extra"),
            wall_s: wall,
            lat_label: "REST ms while (b) runs".into(),
            ..Default::default()
        };
        row.lat = [pct(dur, 0.5), pct(dur, 0.95), pct(dur, 0.99), pct(dur, 1.0)];
        row.extra.push(("idle_p50_ms".into(), pct(idle_v, 0.5)));
        row.extra.push(("idle_p95_ms".into(), pct(idle_v, 0.95)));
        row.extra.push(("n_idle".into(), idle_v.len() as f64));
        row.extra.push(("n_during".into(), dur.len() as f64));
        rig.rows.push(row);
    }
    rig.world.track.store(false, Relaxed);

    // e: reconnect storm; every fifth device writes while it is offline
    rig.drop_all().await;
    for d in (0..n).step_by(5) {
        rig.send_some_from(d);
    }
    let before = rig.scrape().await;
    let t = Instant::now();
    let (mut lat, _) = rig.connect_wave(&all, "reconnect storm").await;
    let wall = t.elapsed().as_secs_f64();
    let after = rig.scrape().await;
    let mut row = Row {
        name: "e".into(),
        what: format!(
            "reconnect storm: every device drops and returns at once, {} with unsent messages",
            n.div_ceil(5)
        ),
        wall_s: wall,
        lat_label: "per-device ms to caught up".into(),
        ..Default::default()
    };
    row.lat = [pct(&mut lat, 0.5), pct(&mut lat, 0.95), pct(&mut lat, 0.99), pct(&mut lat, 1.0)];
    rig.fill(&mut row, &before, &after);
    rig.rows.push(row);

    if exercise_delayed_inbound {
        // Reproduce the old false success condition on a tiny real-server run: all authors have
        // their acks, but a recipient has not consumed the fan-out. Commands still run while its
        // inbound stream is paused. A later resume delivers the op without a pull or reconnect.
        rig.devs[0].send(Cmd::PauseInbound(true)).unwrap();
        rig.report().await;
        rig.send_some_from(1);
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let reports = rig.report().await;
            if reports.iter().all(|r| r.pending == 0) {
                assert_ne!(reports[0].scopes, reports[1].scopes, "paused recipient should be behind its sibling");
                println!("regression: every outbox empty while a recipient is missing a live op");
                break;
            }
            assert!(Instant::now() < end, "regression: author never received its ack");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let recipient = rig.devs[0].clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            recipient.send(Cmd::PauseInbound(false)).unwrap();
        });
    }
    let lagged = rig.settle().await;
    if exercise_delayed_inbound {
        assert!(lagged > 0, "settle must observe the missing inbound op before passing");
    }

    let after = rig.scrape().await;
    let rss = rig.server.child.as_ref().and_then(|c| peak_rss_mb(c.id()));
    let rss_cold = rig.rows[0].rss_mb;
    print_table(&rig, &after, rss, rss_cold, t_all.elapsed().as_secs_f64());
    drop(rig.devs);
    rig.server.kill();
    if std::env::var("CHORUS_LOAD_KEEP").is_err() {
        let _ = std::fs::remove_dir_all(&root);
    }
}

impl Rig {
    /// Device `d` writes a message into one of its account's shared spaces (queued when offline).
    fn send_some_from(&mut self, d: usize) {
        let a = self.owner[d];
        let choices: Vec<usize> =
            self.seeded.by_acct[a].iter().copied().filter(|s| !self.seeded.spaces[*s].home).collect();
        let Some(&sp) = choices.first() else { return };
        let space = &self.seeded.spaces[sp];
        let member = self.seeded.accts[a].members[0].clone();
        self.devs[d]
            .send(Cmd::Send {
                scope: space.scope.clone(),
                channel: space.channel.clone(),
                member,
                text: "written offline".into(),
            })
            .unwrap();
    }
}

fn print_table(rig: &Rig, last: &BTreeMap<String, f64>, rss: Option<f64>, rss_cold: Option<f64>, total_s: f64) {
    let p = &rig.p;
    println!(
        "shape: {}; peak server memory {:.1} / 955 MB ({:.1}%)",
        if p.vps { "VPS (one worker, one logical CPU)" } else { "PC (default workers/affinity)" },
        rss.unwrap_or(0.0),
        rss.unwrap_or(0.0) / 955.0 * 100.0
    );
    println!();
    println!(
        "LOAD baseline: {} accounts, {} devices, {} ops seeded, {} s steady at {} msg/s; total {:.0} s; server peak RSS {} MB at the end, {} MB after the cold sync",
        p.accounts,
        rig.owner.len(),
        rig.seeded.ops,
        p.seconds,
        p.rate,
        total_s,
        rss.map_or("n/a".into(), |r| format!("{r:.0}")),
        rss_cold.map_or("n/a".into(), |r| format!("{r:.0}"))
    );
    println!(
        "{:<14} {:>7}  {:>8} {:>8} {:>8} {:>8}  {:>6} {:>8} {:>8} {:>8} {:>8}  {:>9} {:>9}",
        "scenario",
        "wall s",
        "p50 ms",
        "p95 ms",
        "p99 ms",
        "max ms",
        "busy%",
        "waitp50",
        "waitp95",
        "waitp99",
        "holdp95",
        "dig-filt",
        "dig-plain"
    );
    for r in &rig.rows {
        println!(
            "{:<14} {:>7.2}  {:>8.1} {:>8.1} {:>8.1} {:>8.1}  {:>6.0} {:>8.2} {:>8.2} {:>8.2} {:>8.2}  {:>4.0}x{:>4.1} {:>4.0}x{:>4.1}   {}",
            r.name,
            r.wall_s,
            r.lat[0],
            r.lat[1],
            r.lat[2],
            r.lat[3],
            r.busy_pct,
            r.wait_p50_ms,
            r.wait_p95_ms,
            r.wait_p99_ms,
            r.hold_p95_ms,
            r.digests_filtered.0,
            r.digests_filtered.1,
            r.digests_plain.0,
            r.digests_plain.1,
            r.lat_label
        );
    }
    for r in &rig.rows {
        println!("  {:<14} {}", r.name, r.what);
    }
    println!(
        "(latency columns are the scenario's own; wait/hold are the server's lock, bucket upper bounds in ms; dig = count x mean ms)"
    );
    for r in &rig.rows {
        if r.by_class.is_empty() {
            continue;
        }
        println!(
            "  {} lock by class (hold total s, wait p95 ms, hold p95 ms, holds): {}",
            r.name,
            r.by_class
                .iter()
                .map(|c| format!("{} {:.2}/{:.1}/{:.1}/{:.0}", c.0, c.1, c.2, c.3, c.4))
                .collect::<Vec<_>>()
                .join("  ")
        );
    }
    for r in &rig.rows {
        if !r.readers_by_class.is_empty() {
            println!(
                "  {} readers by class (hold total s, pool wait p95 ms, hold p95 ms, holds): {}",
                r.name,
                r.readers_by_class
                    .iter()
                    .map(|c| format!("{} {:.2}/{:.1}/{:.1}/{:.0}", c.0, c.1, c.2, c.3, c.4))
                    .collect::<Vec<_>>()
                    .join("  ")
            );
        }
        let extras: Vec<String> = r.extra.iter().map(|(k, v)| format!("{k}={v:.1}")).collect();
        println!(
            "  {}: fan-outs {:.0} (mean {:.2} ms, {:.0} peers), queue high-water {:.0}, {}",
            r.name,
            r.fanout.0,
            r.fanout.1,
            r.fanout.2,
            r.queue_high,
            extras.join(" ")
        );
    }
    let json = json!({
        "params": {"accounts": p.accounts, "devices": rig.owner.len(), "ops": rig.seeded.ops, "seconds": p.seconds, "rate": p.rate, "wave": p.wave, "rest_trials": p.rest_trials},
        "shape": if p.vps { "vps" } else { "pc" },
        "peak_rss_mb": rss, "peak_rss_after_cold_mb": rss_cold,
        "db_bytes": last.get("chorus_db_bytes"),
        "scenarios": rig.rows.iter().map(|r| json!({
            "name": r.name, "wall_s": r.wall_s, "lat_ms": r.lat, "busy_pct": r.busy_pct,
            "wait_ms": [r.wait_p50_ms, r.wait_p95_ms, r.wait_p99_ms], "hold_p95_ms": r.hold_p95_ms,
            "digest_filtered": [r.digests_filtered.0, r.digests_filtered.1], "digest_plain": [r.digests_plain.0, r.digests_plain.1],
            "fanout": {"count": r.fanout.0, "mean_ms": r.fanout.1, "mean_peers": r.fanout.2},
            "queue_high_water": r.queue_high,
            "by_class": r.by_class.iter().map(|c| json!({"class": c.0, "hold_s": c.1, "wait_p95_ms": c.2, "hold_p95_ms": c.3, "holds": c.4})).collect::<Vec<_>>(),
            "readers_by_class": r.readers_by_class.iter().map(|c| json!({"class": c.0, "hold_s": c.1, "wait_p95_ms": c.2, "hold_p95_ms": c.3, "holds": c.4})).collect::<Vec<_>>(),
            "extra": r.extra.iter().map(|(k, v)| json!({k: v})).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });
    println!("LOAD_JSON {json}");
    if let Ok(path) = std::env::var("CHORUS_LOAD_OUT") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{json}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn load_small() {
    run(params(false), false).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn load_full() {
    run(params(true), false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settle_waits_for_inbound_with_empty_outboxes() {
    let mut p = params(false);
    p.accounts = 3;
    p.devices = 6;
    p.ops = 60;
    p.seconds = 0;
    p.dir = common::http_test_dir("load-delayed");
    run(p, true).await;
}
