//! `docs/IDENTITY.md` §13's cost bench, on the server side: the shape the design names — 500
//! members, 60 containment links nested six deep, three named fronts with eight configured layers,
//! and 400 chats built through the real ingest path — then the loader, the resolver and 400 channel
//! answers, three times, after a switch.
//!
//! §13's targets: full cold resolve ≤ 10 ms, warm presence-only resolve ≤ 2 ms, warm `may_speak`
//! ≤ 0.2 ms. The loader is not part of the resolver in §13, but it is part of what a server call
//! pays, so its share of the cold number is printed beside it.
//!
//! Run it explicitly in **release** (it is `#[ignore]` so the gate's ordinary run skips it):
//!
//! ```text
//! cargo test --release -p chorus-server --test identity identity_cost -- --ignored --nocapture
//! ```
//!
//! §13's numbers were measured in release, and the `gate` profile (LTO off, 16 codegen units) is
//! about twice as slow on the same shapes — the core bench's own 2 ms line fails there too — so run
//! it in release to compare. On this machine (loaded by other checkouts) it reports load
//! 2.1–2.2 ms, cold 3.7–3.8 ms, warm 1.63 ms, 400 answers 8.4–8.6 ms and `may_speak` 20 µs.
//!
//! It measures the loader and resolver as they are today; it switches no call site.

use crate::common;

use std::time::{Duration, Instant};

use chorus_core::identity::access;
use chorus_core::identity::{self, Moment};
use common::identity::{World, internal};
use serde_json::json;

fn best(runs: &[Duration]) -> Duration {
    *runs.iter().min().expect("at least one run")
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

#[test]
#[ignore = "cost bench: run with --ignored --nocapture"]
fn the_identity_bench_meets_its_budgets() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let members: Vec<String> = (0..500).map(|i| w.member(&a, &format!("M{i:03}"))).collect();

    // ── 60 containment links, six deep ────────────────────────────────────────
    // Ten chains of six members: `M`'s `member_subsystem:` pref names a subsystem group that holds
    // the next member, whose own pref continues the chain, so containment from the first member
    // reaches the sixth. Each group also holds two further live members (a warm pool in every step).
    for chain in 0..10 {
        for depth in 0..6 {
            let n = chain * 6 + depth;
            let group = w.group(&a, &format!("S{n:02}"), "subsystem");
            if depth + 1 < 6 {
                w.group_member(&a, &group, &members[n + 1]);
            }
            w.group_member(&a, &group, &members[100 + n]);
            w.group_member(&a, &group, &members[200 + n]);
            w.pref(&a, &format!("member_subsystem:{}", members[n]), json!(group));
        }
    }

    // ── three named fronts, eight configured layers ───────────────────────────
    let layers = ["front", "cocon", "present", "quiet", "loud", "sleep", "work", "rest"];
    for (i, layer) in layers.iter().enumerate().skip(3) {
        w.layer(&a, layer, &layer.to_uppercase(), 10 + i as i32);
    }
    let body = a.clone();
    let mut fronts = vec![body];
    for name in ["chorus", "muse"] {
        let front = w.id();
        w.define(&a, &front, json!({"name": name}));
        fronts.push(front);
    }
    for (i, front) in fronts.iter().enumerate() {
        w.define(
            &a,
            front,
            json!({
                "name": if i == 0 { "Body".to_string() } else { format!("Front {i}") },
                "authorship_layers": ["front", "quiet"],
                "purpose_layers": {
                    "access": ["front", "cocon"],
                    "mentions": ["front", "cocon"],
                    "reading": ["front", "quiet"],
                    "chat_alerts": ["front", "loud"]
                }
            }),
        );
        let entries: Vec<_> = members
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
        w.named_switch(&a, front, json!(entries));
    }

    // ── 400 chats through ingest ──────────────────────────────────────────────
    let home = internal(&mut w, &a);
    let chats: Vec<String> = (0..400)
        .map(|i| {
            let listed: Vec<String> = members.iter().skip(i % 400).take(3 + i % 5).cloned().collect();
            w.channel(&a, &home, "text", &format!("room{i:03}"), json!({"member_ids": listed}))
        })
        .collect();

    let mut colds: Vec<Duration> = Vec::new();
    let mut warms: Vec<Duration> = Vec::new();
    let mut loads: Vec<Duration> = Vec::new();
    let mut answers: Vec<Duration> = Vec::new();
    let mut speaks: Vec<Duration> = Vec::new();
    let mut visible_total = 0usize;
    let mut pool_total = 0usize;

    for round in 0..3 {
        // A fresh time and the loader plus a full resolve: what a cold server call pays.
        let now = w.at();
        let started = Instant::now();
        let loaded = chorus_server::access::identity::load(&w.c, &a, now).expect("load");
        let load = started.elapsed();
        let started = Instant::now();
        let moment = Moment { at: now, presence: &loaded.presence, reader: None };
        let resolved = identity::resolve(&loaded.config, &moment);
        let cold = started.elapsed();
        let counted = resolved.counted.value().clone();
        assert!(!counted.present.is_empty());
        loads.push(load);
        colds.push(load + cold);

        // A switch changes presence only; the config and the edges would be cached. The timed
        // region is `identity::resolve` itself; the `Counted` clone a consumer takes is not part of
        // §13's resolve budget. Every round
        // keeps one member on `front` and one on `cocon` (the `access` purpose's layers), so the
        // pool and the visible chats are never empty; the rest rotate through all eight layers.
        let mut entries = vec![
            json!({"subject_type": "member", "subject_id": members[0], "layer_id": "front", "is_primary": true}),
            json!({"subject_type": "member", "subject_id": members[1], "layer_id": "cocon"}),
        ];
        entries.extend(members.iter().skip(2 + round * 11).take(6).enumerate().map(|(n, m)| {
            json!({
                "subject_type": "member",
                "subject_id": m,
                "layer_id": layers[(round + n) % layers.len()],
            })
        }));
        w.named_switch(&a, &a, json!(entries));
        let now = w.at();
        let loaded = chorus_server::access::identity::load(&w.c, &a, now).expect("load after switch");
        let started = Instant::now();
        let moment = Moment { at: now, presence: &loaded.presence, reader: None };
        let resolved = identity::resolve(&loaded.config, &moment);
        warms.push(started.elapsed());
        let counted = resolved.counted.value().clone();

        // 400 channel answers, then one `may_speak` per channel, both against that resolve.
        let started = Instant::now();
        let mut visible = 0usize;
        for id in &chats {
            let answer = access::chat(&loaded.config, &counted, &loaded.chats, id, None);
            visible += usize::from(answer.visible);
        }
        answers.push(started.elapsed());
        visible_total = visible;
        pool_total = counted.present[&a]["access"].len();
        let started = Instant::now();
        for (n, id) in chats.iter().enumerate() {
            let _ = access::may_speak(&loaded.config, &counted, &loaded.chats, id, &members[n % members.len()]);
        }
        speaks.push(started.elapsed() / chats.len() as u32);
    }

    let cold = best(&colds);
    let warm = best(&warms);
    let load = best(&loads);
    let answer = best(&answers);
    let speak = best(&speaks);
    let per_answer = answer / chats.len() as u32;
    eprintln!(
        "identity cost (500 members, 60 links six deep, 3 fronts × 8 layers, {} chats): load {:.2} ms \
         ({:.0}% of cold); cold resolve {:.2} ms; warm presence-only resolve {:.2} ms; 400 channel answers \
         {:.2} ms ({:.3} ms each, {visible_total} visible); may_speak {:.1} µs each; access pool {}",
        chats.len(),
        ms(load),
        100.0 * ms(load) / ms(cold).max(f64::MIN_POSITIVE),
        ms(cold),
        ms(warm),
        ms(answer),
        ms(per_answer),
        speak.as_secs_f64() * 1e6,
        pool_total,
    );

    // §13's targets. The per-answer line has no §13 number of its own; 2 ms each is a generous
    // regression guard over `may_speak`'s 0.2 ms and the whole chat answer together.
    assert!(ms(cold) <= 10.0, "full cold resolve {:.2} ms over 10 ms", ms(cold));
    assert!(ms(warm) <= 2.0, "warm presence-only resolve {:.2} ms over 2 ms", ms(warm));
    assert!(ms(speak) <= 0.2, "may_speak {:.3} ms over 0.2 ms", ms(speak));
    assert!(ms(per_answer) <= 2.0, "one channel answer {:.3} ms over 2 ms", ms(per_answer));
    assert!(visible_total > 0, "the bench's chats must be visible to its own account");
    assert!(pool_total > 0, "the access pool is empty");
}
