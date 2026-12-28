//! I2a2a: random histories, live against replay (IDENTITY §8.2, §8.3, §13).
//!
//! The server advances the held ledger one op at a time and takes shortcuts where it can: the ledger
//! folded over its frontier (`held.rs`), the guarded append (`fronts.rs`, `project.rs`), the
//! publication read from the front cache (`notifier.rs`). Every one of them has an answer it stands
//! in for: core's fold of the whole log from empty evidence. The frontier is also checked against the
//! whole log under the same evidence (`held::load_whole_ledger`), after a purge as well. This test drives the real ingest with
//! histories that mix named and legacy front ops, corrections, remaps, reversals before and after
//! their remap, late and restored ops, resolutions, replacements, refused units, purges and rebuilds,
//! and after every op compares the server's answers with that fold.
//!
//! `HELD_REPLAY_CASES=2000` runs more histories; `HELD_REPLAY_SEED=17` runs one, printing its ops.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use chorus_core::front_history;
use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::identity::held::{self as core_held, Evidence, Ledger, Part, Reason};
use chorus_core::op::Op;
use chorus_server::config::Config;
use chorus_server::ingest::Session;
use chorus_server::{db, held, ingest, notifier, project, purge, space_fronts};
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::identity_held::{holds_on_op, make_account, mk_op, resolve_op, seed_members, split_op, uid};
use crate::identity_held_device::Device;

/// Later than the server's own clock, which a purge and a quarantine withdraw by: what they queue is
/// due at every check.
const BASE: i64 = 4_000_000_100_000;
const STEPS: u64 = 22;

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }
    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len() as u64) as usize]
    }
}

struct Run {
    seed: u64,
    conn: Connection,
    cfg: Config,
    acct: String,
    bob: String,
    space: String,
    front: String,
    members: Vec<String>,
    s1: Session,
    s2: Session,
    /// presence ops: `(id, front, legacy)`
    fronts: Vec<(String, String, bool)>,
    items: Vec<String>,
    /// names only an unconfirmed restored op gave: they must reach nobody
    secrets: Vec<(String, String)>,
    /// items the owner applied, also before the op they name arrived
    confirmed: BTreeSet<String>,
    purged: bool,
    verbose: bool,
    /// the account writes only `front.switch` and its legacy corrections
    legacy_only: bool,
    /// ops the account's ledger does not hold: another kind, another scope, another account's switch
    foreign: Vec<String>,
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.cfg.server.data_dir);
    }
}

impl Run {
    fn new(seed: u64, verbose: bool) -> Self {
        let mut conn = db::open_memory().unwrap();
        db::migrate(&mut conn).unwrap();
        db::rotate_generation(&conn).unwrap();
        let mut cfg = Config::default();
        cfg.server.data_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("held-replay-{seed}-{:016x}", rand::random::<u64>()));
        let (acct, bob, space, front) = (uid(1), uid(2), uid(3), uid(5));
        let (s1, s2) = make_account(&conn, &acct, "alice");
        let (b1, _) = make_account(&conn, &bob, "bob");
        let members: Vec<String> = (10..15).map(uid).collect();
        let pairs: Vec<(&str, &str)> = members.iter().map(|m| (m.as_str(), "M")).collect();
        seed_members(&conn, &s1, &pairs, 20);
        let bobs = crate::identity_held::switch_op(&b1, 40, &uid(20), 1000);
        let bobs = crate::identity_held::push(&conn, &b1, bobs, 1000, false).id;
        let mut run = Run {
            seed,
            conn,
            cfg,
            acct,
            bob,
            space,
            front,
            members,
            s1,
            s2,
            fronts: Vec::new(),
            items: Vec::new(),
            secrets: Vec::new(),
            confirmed: BTreeSet::new(),
            purged: false,
            verbose,
            legacy_only: false,
            foreign: vec![bobs],
        };
        let audience = run.audience();
        run.foreign.extend(audience);
        run
    }

    /// Bob follows alice, sees everything she shares at once, and is in a space with her. The ids of
    /// the account's `follow.accept` and the space's `space.create`.
    fn audience(&self) -> Vec<String> {
        let mut named = Vec::new();
        let ceiling = json!({
            "share_current_front": true, "switch_notifications": true, "delay": {"min_s": 0, "max_s": 0},
            "allow_now": true, "levels": ["front", "cocon", "present"], "layers": ["quiet"], "fronts": [self.front],
        });
        let follow = chorus_server::follows::ask(&self.conn, &self.bob, &self.acct, 1000).unwrap().id;
        let scope = format!("space:{}", self.space);
        chorus_server::access::scope::grant(&self.conn, &self.acct, &scope).unwrap();
        chorus_server::access::scope::grant(&self.conn, &self.bob, &scope).unwrap();
        let own = format!("account:{}", self.acct);
        let share = json!({"fronts": true, "fronts_delay_min": 0});
        for (n, kind, scope, entity, payload) in [
            (30, "follow.accept", &own, &follow, json!({})),
            (31, "follow.set_ceiling", &own, &follow, json!({"ceiling": ceiling})),
            (32, "space.create", &scope, &self.space, json!({"kind": "shared", "name": "S"})),
            (33, "space.join", &scope, &self.space, json!({"account_id": self.acct})),
            (34, "space.join", &scope, &self.space, json!({"account_id": self.bob})),
            (35, "space.set_sharing", &scope, &self.space, share),
        ] {
            let mut op = mk_op(&self.s1, n, kind, 1, Some(entity), 0, payload);
            op.scope.clone_from(scope);
            let op = crate::identity_held::push(&self.conn, &self.s1, op, 1000, false);
            if matches!(kind, "follow.accept" | "space.create") {
                named.push(op.id);
            }
        }
        named
    }

    /// An op of the account that names one its ledger does not hold (S1 review, L3): a correction's
    /// `target_op_id`, a decision's `review_id`, or a placement's `by`. The server may refuse it.
    fn foreign_named(&self, r: &mut Rng, s: &Session, n: u64) -> Op {
        let id = r.pick(&self.foreign).clone();
        match r.below(4) {
            0 => mk_op(s, n, "front.retract", 1, None, 0, json!({"target_op_id": id})),
            1 => self.change(s, n, 1, &self.acct, json!({"action": "retract", "target_op_id": id})),
            2 => {
                let part = r.pick(&[Part::Whole, Part::Lineage, Part::Restored]).clone();
                resolve_op(s, n, &core_held::item_id(&id, &part), r.pick(&["apply", "discard", "hold"]))
            }
            _ => {
                let item = if self.items.is_empty() || r.one_in(2) {
                    core_held::item_id(&id, &Part::Lineage)
                } else {
                    r.pick(&self.items).clone()
                };
                let mut o = resolve_op(s, n, &item, "replaced");
                o.payload["by"] = json!([id]);
                o
            }
        }
    }

    fn change(&self, s: &Session, n: u64, v: u32, front: &str, payload: Value) -> Op {
        mk_op(s, n, "front.change", v, Some(front), 0, payload)
    }

    /// One random op of the account.
    fn draw(&self, r: &mut Rng, s: &Session, n: u64, at: i64) -> Op {
        let m = r.pick(&self.members).clone();
        let layer = if r.one_in(4) { "quiet" } else { "front" };
        let front = if r.one_in(3) { self.front.clone() } else { self.acct.clone() };
        let entry = json!({"subject_type": "member", "subject_id": m, "layer_id": layer});
        let legacy_entry = json!({"subject_type": "member", "subject_id": m, "level": "front"});
        let remap = uid(200 + r.below(4));
        let at = at - (r.below(4) as i64) * 7000;
        if self.legacy_only {
            return match r.below(5) {
                0 if !self.fronts.is_empty() => {
                    let (id, _, _) = r.pick(&self.fronts).clone();
                    let action = *r.pick(&["retract", "unretract", "amend"]);
                    let p = if action == "amend" {
                        json!({"target_op_id": id, "entries": [legacy_entry], "occurred_at": at})
                    } else {
                        json!({"target_op_id": id})
                    };
                    mk_op(s, n, &format!("front.{action}"), 1, None, 0, p)
                }
                _ => {
                    let mut o = mk_op(s, n, "front.switch", 1, Some(&self.acct), 0, json!({"entries": [legacy_entry]}));
                    o.device_at = at;
                    o
                }
            };
        }
        match r.below(20) {
            0..=3 => self.change(s, n, 1, &front, json!({"action": "switch", "effective_at": at, "entries": [entry]})),
            4 => self.change(s, n, 1, &front, json!({"action": "add", "effective_at": at, "entry": entry})),
            5 | 6 => {
                let mut o = mk_op(s, n, "front.switch", 1, Some(&self.acct), 0, json!({"entries": [legacy_entry]}));
                o.device_at = at;
                o
            }
            7 if !self.fronts.is_empty() => {
                let (id, front, legacy) = r.pick(&self.fronts).clone();
                let action = *r.pick(&["retract", "retract", "unretract"]);
                if legacy {
                    mk_op(s, n, &format!("front.{action}"), 1, None, 0, json!({"target_op_id": id}))
                } else {
                    self.change(s, n, 1, &front, json!({"action": action, "target_op_id": id}))
                }
            }
            8 if !self.fronts.is_empty() => {
                let (id, front, legacy) = r.pick(&self.fronts).clone();
                if legacy {
                    let p = json!({"target_op_id": id, "entries": [legacy_entry], "occurred_at": at});
                    mk_op(s, n, "front.amend", 1, None, 0, p)
                } else {
                    self.change(s, n, 1, &front, json!({"action": "amend", "target_op_id": id, "entries": [entry]}))
                }
            }
            9 => {
                let p = match r.below(5) {
                    0 => json!({"follow_source": self.acct}),
                    1 => json!({"follow_source": null}),
                    2 => json!({"notification_layers": ["front"]}),
                    3 => json!({"deleted": r.one_in(2)}),
                    _ => json!({"name": format!("Name{n}")}),
                };
                mk_op(s, n, "front.define", 1, Some(&self.front), 0, p)
            }
            10 => {
                let p = json!({"layer_id": "quiet", "name": format!("Name{n}"), "level": -2});
                mk_op(s, n, "front.layer", 1, None, 0, p)
            }
            11 | 12 => {
                let i = r.below(5) as usize;
                let ms = &self.members;
                split_op(s, n, &remap, &ms[i], &ms[(i + 1) % 5], &ms[(i + 2) % 5], r.below(60) as i64)
            }
            13 | 14 => mk_op(s, n, "remap.reverse", 1, Some(&remap), 0, json!({"reversed": r.one_in(2)})),
            15 if !self.items.is_empty() => {
                let item = r.pick(&self.items).clone();
                let p = json!({"action": "switch", "history_only": true, "effective_at": at, "entries": [entry],
                    "replaces": [item]});
                self.change(s, n, 2, &self.acct, p)
            }
            _ if !self.items.is_empty() => {
                resolve_op(s, n, &r.pick(&self.items).clone(), r.pick(&["apply", "apply", "discard", "hold"]))
            }
            _ => self.change(s, n, 1, &front, json!({"action": "switch", "effective_at": at, "entries": [entry]})),
        }
    }

    /// Something that names `op`, which has not arrived: a decision, an amendment or a retraction.
    fn early(&self, r: &mut Rng, s: &Session, n: u64, op: &Op) -> Op {
        let legacy = op.kind == "front.switch";
        let presence = legacy || (op.kind == "front.change" && op.payload["replaces"].is_null());
        let front = op.entity_id.clone().unwrap_or_else(|| self.acct.clone());
        let mut o = match r.below(6) {
            0 if legacy => mk_op(s, n, "front.retract", 1, None, 0, json!({"target_op_id": op.id})),
            0 if presence => self.change(s, n, 1, &front, json!({"action": "retract", "target_op_id": op.id})),
            1 if legacy => {
                let entry = json!({"subject_type": "member", "subject_id": r.pick(&self.members), "level": "front"});
                let p = json!({"target_op_id": op.id, "entries": [entry], "occurred_at": op.device_at});
                mk_op(s, n, "front.amend", 1, None, 0, p)
            }
            1 if presence => {
                let entry = json!({"subject_type": "member", "subject_id": r.pick(&self.members), "layer_id": "front"});
                self.change(s, n, 1, &front, json!({"action": "amend", "target_op_id": op.id, "entries": [entry]}))
            }
            2 => {
                let mut o = resolve_op(s, n, &core_held::item_id(&op.id, &Part::Whole), "discard");
                o.payload["companion_action"] = json!("release");
                o
            }
            _ => {
                let part = r.pick(&[Part::Restored, Part::Restored, Part::Whole, Part::Lineage]).clone();
                let choice = *r.pick(&["apply", "discard", "hold"]);
                // a lineage item is placed, never applied
                let choice = if part == Part::Lineage && choice == "apply" { "hold" } else { choice };
                resolve_op(s, n, &core_held::item_id(&op.id, &part), choice)
            }
        };
        o.hlc = Hlc::new(op.hlc.pt + r.below(3) * 1000, 2, 1);
        o
    }

    /// Store `op`; `None` when the server refuses it.
    fn store(&self, s: &Session, mut op: Op, now: i64, restore: bool) -> Option<Op> {
        if restore {
            op.account_id = Some(self.acct.clone());
            op.occurred_at = Some(op.device_at);
            op.received_at = Some(op.device_at);
        }
        let shown = self.verbose.then(|| format!("{} v{} {} {}", op.kind, op.v, op.id, op.payload));
        let stored = ingest::accept(&self.conn, s, op, now, restore).unwrap().1.map(|a| a.op);
        if let Some(shown) = shown {
            println!(
                "  seq={:?} restore={restore} hlc={:?} {shown}",
                stored.as_ref().map(|o| o.seq),
                stored.as_ref().map(|o| o.hlc)
            );
        }
        stored
    }

    fn remember(&mut self, o: &Op, unproven_and_held: bool) {
        let presence = matches!(o.payload["action"].as_str(), Some("switch" | "add"));
        if o.kind == "front.switch" || (o.kind == "front.change" && o.v == 1 && presence) {
            let front = o.entity_id.clone().unwrap_or_else(|| self.acct.clone());
            self.fronts.push((o.id.clone(), front, o.kind == "front.switch"));
        }
        if o.kind.starts_with("front.") && o.kind != "front.review_resolve" || o.kind.starts_with("remap.") {
            for p in [Part::Whole, Part::Lineage, Part::Restored] {
                self.items.push(core_held::item_id(&o.id, &p));
            }
        }
        if unproven_and_held
            && matches!(o.kind.as_str(), "front.define" | "front.layer")
            && let Some(name) = o.payload["name"].as_str()
        {
            let item = core_held::item_id(&o.id, &Part::Restored);
            if !self.confirmed.contains(&item) {
                self.secrets.push((name.into(), item));
            }
        }
        // a confirmed name is no secret
        if o.kind == "front.review_resolve" && o.payload["resolution"] == "apply" {
            let item = o.payload["review_id"].as_str().unwrap_or_default();
            self.secrets.retain(|(_, i)| i != item);
            self.confirmed.insert(item.into());
        }
    }

    fn log(&self) -> (Vec<Op>, chorus_core::map::Set<String>) {
        let mut ops =
            chorus_server::oplog::scope_after(&self.conn, &format!("account:{}", self.acct), 0, 100_000).unwrap();
        ops.retain(|o| {
            o.kind.starts_with("front.")
                || o.kind.starts_with("remap.")
                || (o.kind == "pref.set" && o.payload["key"] == core_held::HOLDS_ON)
        });
        let unproven = self
            .conn
            .prepare("SELECT id FROM op WHERE restored = 1 OR unproven = 1")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        (ops, unproven)
    }

    /// The review cards without the server's clock.
    fn cards(&self) -> String {
        let sql = "SELECT id || '|' || account_id || '|' || clocks || '|' || switch_a || '|' || switch_b || '|' || coalesce(resolution, '-')
                          || '|' || coalesce(resolved_at, '-')
                   FROM front_review ORDER BY id";
        let mut st = self.conn.prepare(sql).unwrap();
        let rows = st.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.collect::<Result<Vec<_>, _>>().unwrap().join("\n")
    }

    /// Every table a rebuild must reproduce, as `backup::compare_rebuild` reads them.
    fn derived(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for table in chorus_server::data_locations::projections() {
            let text = match *table {
                // read at "now", or counters of the live path
                "front_daily" | "scope_digest" | "identity_cache" | "read_state" | "space" => continue,
                "front_review" => self.cards(),
                _ => held::table_text_for_test(&self.conn, table).unwrap(),
            };
            out.push((table.to_string(), text));
        }
        out
    }

    fn check(&self, when: &str) {
        let tag = || format!("seed {} {when}", self.seed);
        let (ops, unproven) = self.log();
        // what every reader gets: the ledger folded over its frontier
        let frontier = held::load_ledger(&self.conn, &self.acct).unwrap();
        // the same evidence over the whole log (design §11: the two are equal)
        let ledger = held::load_whole_ledger(&self.conn, &self.acct).unwrap();
        assert_eq!(frontier.is_some(), ledger.is_some(), "{}", tag());
        if let (Some(got), Some(want)) = (&frontier, &ledger) {
            assert!(got.never_applied.is_empty(), "{}: the frontier lets {:?} be erased", tag(), got.never_applied);
            let without = |l: &Ledger| Ledger {
                never_applied: Default::default(),
                evidence: Evidence { judged: Default::default(), before: Default::default(), ..l.evidence.clone() },
                ..l.clone()
            };
            assert_eq!(without(got), without(want), "{}: the frontier against the whole log", tag());
        }
        let on = ops.iter().any(core_held::is_turn_on);
        // the fold every shortcut stands in for. After a purge the pinned evidence knows more than the
        // log does, so there the whole log under that evidence is the reference.
        let full: Option<Ledger> = if self.purged {
            ledger.clone()
        } else {
            on.then(|| {
                let fence = held::erase_fence_seq(&self.conn).unwrap();
                let nothing = Evidence { erase_fence_seq: fence, ..Default::default() };
                core_held::fold_with_unproven(&self.acct, &ops, &nothing, &unproven)
            })
        };
        assert_eq!(ledger.is_some(), full.is_some(), "{}", tag());
        if let (Some(got), Some(want)) = (&ledger, &full) {
            assert!(!got.quarantined, "{}: quarantined", tag());
            assert_eq!(got.t_held, want.t_held, "{}", tag());
            assert_eq!(got.items, want.items, "{}: items", tag());
            assert_eq!(got.outcomes, want.outcomes, "{}: outcomes", tag());
            assert_eq!(got.mask, want.mask, "{}: mask", tag());
            assert_eq!(got.pub_without_unproven, want.pub_without_unproven, "{}: publication (a)", tag());
            assert_eq!(got.pub_with_unproven, want.pub_with_unproven, "{}: publication (b)", tag());
            assert_eq!(got.remap_out, want.remap_out, "{}: remaps", tag());
            assert_eq!(got.excluded_reversals, want.excluded_reversals, "{}: reversals", tag());
            assert_eq!(got.reversed_overrides, want.reversed_overrides, "{}: overrides", tag());
            assert_eq!(got.never_applied, want.never_applied, "{}: erasable", tag());
            assert_eq!(got.evidence.applied, want.evidence.applied, "{}: ever applied", tag());
            assert_eq!(got.evidence.ever_won, want.evidence.ever_won, "{}: ever won", tag());
        }
        let mask = full.as_ref().map(|l| l.mask.clone()).unwrap_or_default();
        let folded = front_history::fold_masked(&self.acct, &ops, &mask);
        // the own front, from the cache the guarded append keeps
        if let Some(current) = chorus_server::fronts::current(&self.conn, &self.acct).unwrap() {
            assert_eq!(current.system, folded.system, "{}: own front's setup", tag());
            assert_eq!(current.resolved, folded.resolved, "{}: own front", tag());
        }
        // the publication: the row every write keeps current, a reader that may not write, and a fold
        if let Some(l) = &full {
            let want = core_held::publication_fold(&self.acct, &ops, l);
            self.check_publication(&want, &tag());
        }
        // the legacy timeline and the review cards, which a guarded append keeps too
        let tables = || ["switch", "front_interval"].map(|t| held::table_text_for_test(&self.conn, t).unwrap());
        let (kept, cards) = (tables(), self.cards());
        let undone = db::savepoint(&self.conn, "again", || -> anyhow::Result<()> {
            project::account_front(&self.conn, &format!("account:{}", self.acct))?;
            assert_eq!(kept, tables(), "{}: timeline", tag());
            assert_eq!(cards, self.cards(), "{}: cards", tag());
            anyhow::bail!("only looked")
        });
        assert!(undone.is_err());
        // the lineage every reader applies, from the per-thread cache
        let cached = chorus_server::access::identity::lineage(&self.conn, &self.acct).unwrap();
        let fresh = chorus_server::remap::load(&self.conn, &self.acct).unwrap();
        assert_eq!(*cached, fresh, "{}: cached lineage", tag());
        // who the chats read as present, from the identity cache, against a fresh generation
        let pool = || {
            chorus_server::access::identity::present_pool_current(&self.conn, &self.acct, "", "mentions", BASE + 1)
                .unwrap()
        };
        let warm = pool();
        let generation = db::generation(&self.conn).unwrap();
        db::rotate_generation(&self.conn).unwrap();
        assert_eq!(warm, pool(), "{}: cached pool", tag());
        db::set_meta(&self.conn, "generation", &generation).unwrap();
    }

    /// What followers and spaces get (`held::publication`) is `want`, the dual fold of the whole log:
    /// from the row the writes keep current, on a reader's connection, and folded with no row.
    fn check_publication(&self, want: &core_held::Publication, tag: &str) {
        let row = || held::table_text_for_test(&self.conn, "front_publication_cache").unwrap();
        let current = held::publication_row_is_current_for_test(&self.conn, &self.acct).unwrap();
        assert!(current, "{tag}: no current publication row after the write");
        let read = |query_only: bool| {
            self.conn.pragma_update(None, "query_only", query_only).unwrap();
            let got = notifier::published_for_test(&self.conn, &self.acct);
            self.conn.pragma_update(None, "query_only", false).unwrap();
            got.unwrap().unwrap()
        };
        let kept = row();
        assert_eq!(read(false), *want, "{tag}: publication");
        assert_eq!(read(true), *want, "{tag}: publication, reader");
        assert_eq!(kept, row(), "{tag}: a current row was written again");
        // without a row a reader folds and saves nothing; a writer folds and saves what a rebuild makes
        self.conn.execute("DELETE FROM front_publication_cache", []).unwrap();
        assert_eq!(read(true), *want, "{tag}: publication, reader, no row");
        assert_eq!(row(), "", "{tag}: a reader wrote");
        assert_eq!(read(false), *want, "{tag}: publication, no row");
        assert_eq!(kept, row(), "{tag}: the row a read makes is not the row the writes kept");
    }

    fn check_quarantined(&self, when: &str) {
        let tag = || format!("seed {} {when}", self.seed);
        // the first read finds the damage (an op the server refused may not have)
        let l = held::load_ledger(&self.conn, &self.acct).unwrap().unwrap();
        assert!(l.quarantined, "{}", tag());
        let rows = held::table_text_for_test(&self.conn, "front_publication_cache").unwrap();
        assert_eq!(rows, "", "{}: a quarantined account keeps a publication row", tag());
        let folded = front_history::fold_masked(&self.acct, &self.log().0, &l.mask);
        if let Some(current) = chorus_server::fronts::current(&self.conn, &self.acct).unwrap() {
            assert_eq!(current.resolved, folded.resolved, "{}: own front", tag());
        }
        let published = notifier::published_for_test(&self.conn, &self.acct).unwrap().unwrap();
        assert_eq!(published, Default::default(), "{}", tag());
        let cached = chorus_server::access::identity::lineage(&self.conn, &self.acct).unwrap();
        assert_eq!(*cached, chorus_server::remap::load(&self.conn, &self.acct).unwrap(), "{}: lineage", tag());
        notifier::process_due(&self.conn, BASE + 200 * 86_400_000).unwrap();
        for sql in [
            "SELECT coalesce(max(entries), '') FROM follower_front_view",
            "SELECT coalesce(max(entries), '') FROM space_front_view",
        ] {
            let shown: String = self.conn.query_row(sql, [], |r| r.get(0)).unwrap();
            assert!(!shown.contains("subject_id"), "{}: still shown: {shown}", tag());
        }
    }

    /// Everything due is delivered: what bob and the space are left with is safe to publish now.
    fn check_shown(&self, now: i64, when: &str) {
        let tag = || format!("seed {} {when}", self.seed);
        notifier::process_due(&self.conn, now).unwrap();
        space_fronts::process_due(&self.conn, now).unwrap();
        let Some(published) = notifier::published_for_test(&self.conn, &self.acct).unwrap() else { return };
        let safe = |front: &str| -> BTreeSet<(String, String)> {
            let id = if front.is_empty() { &self.acct } else { front };
            published
                .fronts
                .get(id)
                .map(|f| f.notifications.iter().map(|p| (p.subject_id.clone(), p.layer_id.clone())).collect())
                .unwrap_or_default()
        };
        let subjects = |entries: &str| -> BTreeSet<(String, String)> {
            let v: Value = serde_json::from_str(entries).unwrap();
            v.as_array()
                .unwrap()
                .iter()
                .filter_map(|e| Some((e["subject_id"].as_str()?.into(), e["level"].as_str()?.into())))
                .collect()
        };
        let mut st = self
            .conn
            .prepare("SELECT front_id, entries, coalesce(front_name, '') FROM follower_front_view WHERE target_account_id=?1")
            .unwrap();
        let rows: Vec<(String, String, String)> = st
            .query_map([&self.acct], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for (front, entries, _) in &rows {
            let (shown, safe) = (subjects(entries), safe(front));
            assert!(shown.is_subset(&safe), "{}: follower sees {shown:?} on '{front}', safe {safe:?}", tag());
        }
        let space: Option<String> = self
            .conn
            .query_row("SELECT max(entries) FROM space_front_view WHERE space_id=?1", [&self.space], |r| r.get(0))
            .unwrap();
        if let Some(entries) = &space {
            let (shown, safe) = (subjects(entries), safe(""));
            assert!(shown.is_subset(&safe), "{}: the space sees {shown:?}, safe {safe:?}", tag());
        }
        let told: Vec<String> = self
            .conn
            .prepare("SELECT payload FROM notification WHERE recipient_account_id=?1")
            .unwrap()
            .query_map([&self.bob], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for (secret, _) in &self.secrets {
            let quoted = |t: &str| t.contains(&format!("{secret}\"")) || t.contains(&format!("{secret}:"));
            assert!(told.iter().all(|t| !quoted(t)), "{}: {secret} was told: {told:?}", tag());
            assert!(rows.iter().all(|(_, _, n)| n != secret), "{}: {secret} is shown", tag());
        }
    }

    /// What a backup checks: a copy, rebuilt, against the live server. The history goes on in the copy.
    fn check_rebuild(&mut self, when: &str) {
        let mut copy = Connection::open_in_memory().unwrap();
        // as the server's connections have it: no file in a directory another history's scrub chose
        copy.execute_batch("PRAGMA temp_store = MEMORY").unwrap();
        rusqlite::backup::Backup::new(&self.conn, &mut copy).unwrap().step(-1).unwrap();
        project::rebuild(&mut copy).unwrap();
        let refused = |e| panic!("seed {} {when}: {e}", self.seed);
        held::verify_for_backup(&self.conn, &copy).unwrap_or_else(refused);
        let live = self.derived();
        self.conn = copy;
        for ((table, live), (_, rebuilt)) in live.iter().zip(self.derived().iter()) {
            let only =
                |a: &str, b: &str| a.lines().filter(|x| !b.lines().any(|y| y == *x)).collect::<Vec<_>>().join("; ");
            let (left, made) = (only(live, rebuilt), only(rebuilt, live));
            assert!(live == rebuilt, "seed {} {when}: {table}: live [{left}] rebuilt [{made}]", self.seed);
        }
    }

    /// What followers and spaces do not get, and which remaps and reversals nobody reads through.
    fn kept_back(&self) -> BTreeSet<String> {
        let l = held::load_ledger(&self.conn, &self.acct).unwrap().unwrap();
        let mut ops = self.log().0;
        ops.retain(|o| !chorus_core::op::is_purged(&o.payload) && o.kind != "front.review_resolve");
        let hidden = |o: &Op| match o.kind.as_str() {
            "remap.create" => l.mask.out.contains(&o.id),
            "remap.reverse" => l.excluded_reversals.contains(&o.id),
            _ => [&l.pub_without_unproven, &l.pub_with_unproven].iter().any(|m| {
                m.out.contains(&o.id) || (o.kind == "front.change" && o.v == 2 && !m.selected.contains(&o.id))
            }),
        };
        ops.iter().filter(|o| hidden(o)).map(|o| o.id.clone()).collect()
    }

    /// Damage the ledger, signed or not, and repair it: whatever was held stays held, by the old ledger
    /// and by the damaged one, and the server can be backed up again.
    fn check_repair(&mut self, r: &mut Rng, seen: &mut BTreeMap<String, usize>) {
        let mut hidden = self.kept_back();
        let signed = r.one_in(2);
        let sql = match r.below(4) {
            0 => "DELETE FROM front_held WHERE item_id = (SELECT min(item_id) FROM front_held)".to_string(),
            1 => "DELETE FROM front_held".into(),
            2 => "DELETE FROM identity_ledger_win".into(),
            _ if self.fronts.is_empty() => return,
            _ => {
                let (id, front, legacy) = r.pick(&self.fronts).clone();
                let kind = if legacy { "front.switch" } else { "front.change" };
                format!(
                    "INSERT OR IGNORE INTO front_held(account_id,item_id,op_id,kind,front_id,reason,decided_by)
                     SELECT '{}','held:{id}#lineage',id,kind,'{front}','lineage',id FROM op
                     WHERE id='{id}' AND kind='{kind}' AND payload NOT LIKE '%purged%'
                       AND seq > (SELECT t_held FROM identity_ledger_checkpoint)",
                    self.acct
                )
            }
        };
        self.conn.execute(&sql, []).unwrap();
        if signed {
            let hash = held::compute_integrity_hash_for_test(&self.conn, &self.acct).unwrap();
            self.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = ?1", [hash]).unwrap();
            hidden.extend(self.kept_back());
        } else if r.one_in(2) {
            self.conn.execute("DELETE FROM identity_ledger_checkpoint", []).unwrap();
        } else {
            self.conn.execute("UPDATE identity_ledger_checkpoint SET rules = 3, integrity_hash = 'x'", []).unwrap();
        }
        held::validate_account(&self.conn, &self.acct).unwrap();
        let mut report = held::repair_account(&self.conn, &self.acct).unwrap();
        if report.still_quarantined.is_some() {
            *seen.entry(if signed { "repair refused, signed" } else { "repair refused" }.into()).or_default() += 1;
            self.check_quarantined(&format!("refused after {sql}, {report:?}"));
            // trying again may hold more and succeed, but never let out what the first one refused to
            report = held::repair_account(&self.conn, &self.acct).unwrap();
        }
        if self.verbose {
            println!("  repair (signed {signed}) {sql}: {report:?}");
        }
        let when = format!("repaired after {sql}, {report:?}");
        if report.still_quarantined.is_some() {
            return self.check_quarantined(&when);
        }
        if !report.repaired {
            // the damage changed nothing a check can see; a later rebuild settles it
            return;
        }
        *seen.entry(if signed { "repaired, signed" } else { "repaired" }.into()).or_default() += 1;
        let out: Vec<_> = hidden.difference(&self.kept_back()).cloned().collect();
        assert!(out.is_empty(), "seed {} {when}: let out {out:?}", self.seed);
        self.check(&when);
        self.check_rebuild(&when);
        self.check(&when);
        assert!(!held::repair_account(&self.conn, &self.acct).unwrap().repaired, "seed {} {when}: again", self.seed);
        self.check_shown(BASE + 100 * 86_400_000, &when);
    }

    /// The account's export, imported into an empty server: one fold at the end stands in for all the
    /// ops' own steps, and everything in it is unproven.
    fn check_import(&mut self, now: i64) {
        chorus_server::export_job::build(&self.cfg, &self.conn, "job1", &self.acct, now, &mut |_| true).unwrap();
        let zip = chorus_server::export_job::dir(&self.cfg).join("job1.zip");
        let mut other = db::open_memory().unwrap();
        db::migrate(&mut other).unwrap();
        db::rotate_generation(&other).unwrap();
        let mut cfg = self.cfg.clone();
        cfg.server.data_dir = self.cfg.server.data_dir.join("imported");
        std::fs::create_dir_all(&cfg.server.data_dir).unwrap();
        chorus_server::import::import_account(&cfg, &mut other, &zip, &Default::default(), now).unwrap();
        std::mem::swap(&mut self.conn, &mut other);
        let purged = std::mem::replace(&mut self.purged, false);
        self.check("imported");
        self.check_rebuild("imported");
        self.check("imported, rebuilt");
        self.purged = purged;
        self.conn = other;
    }

    fn purge_one(&mut self, r: &mut Rng) -> Vec<String> {
        let ids: Vec<String> = self
            .conn
            .prepare(
                "SELECT id FROM op WHERE (kind LIKE 'front.%' OR kind LIKE 'remap.%') AND payload NOT LIKE '%purged%'",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        if ids.is_empty() {
            return Vec::new();
        }
        let victim = r.pick(&ids).clone();
        if self.verbose {
            println!("  purge {victim}");
        }
        let ids = purge::run(&self.cfg, &mut self.conn, &purge::Target::Op(victim), "held-replay").unwrap();
        self.purged = true;
        ids
    }

    /// "Delete forever" of a change the ledger says never applied, as a device asks for it (§8.7); `None` when
    /// there is none to delete, or the ledger's answer is not all there is to ask (its remap's edits are made).
    fn erase_one(&mut self, r: &mut Rng, s: &Session, n: u64, now: i64) -> Option<String> {
        let l = held::load_whole_ledger(&self.conn, &self.acct).unwrap()?;
        let may: Vec<&String> = l.never_applied.iter().collect();
        if may.is_empty() {
            return None;
        }
        let victim = (*r.pick(&may)).clone();
        let items: Vec<&str> = l.items.iter().filter(|i| i.op_id == victim).map(|i| i.item_id.as_str()).collect();
        assert_eq!(items.len(), 1, "seed {}: no op waits for two reasons and never applied", self.seed);
        let before = self.log().0;
        let mut erase = resolve_op(s, n, items[0], "erase");
        erase.id = uid(9700 + n);
        erase.hlc = Hlc::new(now as u64, 9, 1);
        self.store(s, erase.clone(), now, false)?;
        let after = self.log().0;
        assert_eq!(after.len(), before.len() + 1, "seed {}", self.seed);
        for o in &before {
            let is = after.iter().find(|a| a.id == o.id).unwrap();
            let want = if o.id == victim { &chorus_core::op::held_erased_payload() } else { &o.payload };
            assert_eq!(&is.payload, want, "seed {}: {} after {victim} was deleted", self.seed, o.id);
        }
        purge::finish_held_erases(&self.cfg, &self.conn).unwrap();
        Some(victim)
    }

    /// Feed the device; remember what the server stored from its pushes.
    fn feed(&mut self, device: &mut Device, fed: &mut Rng, now: i64, tag: &str) {
        let held_active = held::has_checkpoint(&self.conn, &self.acct).unwrap();
        for (o, restore) in device.feed(&self.conn, now, &mut |n| fed.below(n), tag) {
            self.remember(&o, restore && held_active);
        }
    }
}

fn history(seed: u64, verbose: bool) -> BTreeMap<String, usize> {
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut run = Run::new(seed, verbose);
    std::fs::create_dir_all(&run.cfg.server.data_dir).unwrap();
    let on_at = r.below(8);
    let in_window = r.one_in(4); // a restore whose window is open: ops keep their stamp (`preserved`)
    if in_window {
        chorus_server::reconcile::start(&run.conn, BASE).unwrap();
    }
    // some servers were restored themselves: nothing from before that may be erased (D-262)
    let fence_at = if r.one_in(4) { r.below(STEPS) } else { STEPS };
    // a quarter of the histories never see a restore, so their frontiers stay small
    let restores = !r.one_in(4);
    run.legacy_only = r.one_in(8);
    // a restore brings back a run of ops, sometimes a long one
    let mut restoring = 0;
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    if run.legacy_only {
        *seen.entry("legacy only".into()).or_default() += 1;
    }
    // an op something already named, on its way
    let mut on_its_way: Option<(Session, Op)> = None;
    // one of the account's own devices (I2a2a step 4), fed from a generator of its own so the
    // histories stay what they were
    let mut device = Device::new(&run.conn, &run.s1, "held-device");
    let mut fed = Rng(seed.rotate_left(17) ^ 0xD1CE_D1CE);
    for i in 0..STEPS {
        let now = BASE + (i as i64) * 60_000;
        if i == fence_at {
            let top = run.conn.query_row("SELECT max(seq) FROM op", [], |r| r.get(0)).unwrap();
            held::advance_erase_fence(&run.conn, top).unwrap();
            *seen.entry("erase fence".into()).or_default() += 1;
        }
        let mut s = if r.one_in(2) { run.s1.clone() } else { run.s2.clone() };
        if restores && restoring == 0 && r.one_in(10) {
            restoring = 6;
        }
        let restore = restores && (restoring > 0 || r.one_in(3));
        restoring -= i32::from(restoring > 0);
        let n = 100 + i;
        let mut op = if i == on_at { holds_on_op(&s, n) } else { run.draw(&mut r, &s, n, now) };
        op.hlc = Hlc::new((BASE + (i as i64 - r.below(4) as i64 * 3) * 1000) as u64, r.below(2) as u16, 1);
        op.id = new_id(1_795_000_000_000 + n, [r.below(250) as u8 + 1; 10]);
        // a device behind the others: its remap was made without knowing their switches
        op.seen_seq = if r.one_in(if op.kind == "remap.create" { 2 } else { 4 }) { 0 } else { i64::from(u16::MAX) };
        if i != on_at && on_its_way.is_some() && r.one_in(3) {
            (s, op) = on_its_way.take().unwrap();
        } else if i != on_at && r.one_in(4) && (op.kind.starts_with("front.") || op.kind.starts_with("remap.")) {
            let mut early = run.early(&mut r, &s, n, &op);
            early.id = uid(9000 + i);
            let restored = restores && r.one_in(4);
            if let Some(early) = run.store(&s, early, now, restored) {
                run.remember(&early, false);
                *seen.entry("named before it arrived".into()).or_default() += 1;
            }
            run.check(&format!("step {i}, named before it arrived"));
            if on_its_way.is_none() && r.one_in(2) {
                on_its_way = Some((s, op));
                continue;
            }
        }
        // an op that names one the ledger does not hold, drawn apart so the rest of the history stays
        let mut aside = Rng(seed.rotate_left(29) ^ (i + 1).wrapping_mul(0x9e37_79b9));
        if aside.one_in(10) {
            let mut named = run.foreign_named(&mut aside, &s, n);
            named.id = uid(9500 + i);
            if let Some(named) = run.store(&s, named, now, false) {
                run.remember(&named, false);
                *seen.entry("names an op outside the ledger".into()).or_default() += 1;
            }
            run.check(&format!("step {i}, names an op outside the ledger"));
        }
        // a unit refused at its last op: everything it did is undone
        if r.one_in(8) {
            let before = run.derived();
            let gone = db::savepoint(&run.conn, "unit", || -> anyhow::Result<()> {
                let mut first = op.clone();
                first.id = uid(5000 + i);
                run.store(&s, first, now, false);
                let mut second = run.draw(&mut Rng(seed ^ (i + 1)), &s, n, now);
                second.id = uid(5100 + i);
                run.store(&s, second, now, false);
                anyhow::bail!("refused")
            });
            assert!(gone.is_err());
            assert_eq!(run.derived(), before, "seed {seed} step {i}: a refused unit left something behind");
            *seen.entry("refused unit".into()).or_default() += 1;
        }
        let held_active = held::has_checkpoint(&run.conn, &run.acct).unwrap();
        if let Some(o) = run.store(&s, op, now, restore) {
            *seen.entry(o.kind.clone()).or_default() += 1;
            let quarantined = restore && held_active;
            run.remember(&o, quarantined);
            if restore {
                *seen.entry("restored".into()).or_default() += 1;
            }
        }
        // delete a held change for good, drawn apart so the rest of the history stays
        let mut gone = Rng(seed.rotate_left(41) ^ (i + 1).wrapping_mul(0xa076_1d64_78bd_642f));
        if gone.one_in(6) {
            let shown = notifier::published_for_test(&run.conn, &run.acct).unwrap();
            if run.erase_one(&mut gone, &s, i, now).is_some() {
                assert_eq!(notifier::published_for_test(&run.conn, &run.acct).unwrap(), shown, "seed {seed} step {i}");
                run.check(&format!("step {i}, deleted for good"));
                run.check_shown(now + 86_400_000, &format!("step {i}, deleted for good"));
                if gone.one_in(2) {
                    run.check_rebuild(&format!("step {i}, deleted for good"));
                }
                *seen.entry("deleted for good".into()).or_default() += 1;
            }
        }
        // place a waiting lineage item through its latest replacement
        if r.one_in(3)
            && let Some(l) = held::load_ledger(&run.conn, &run.acct).unwrap()
            && let Some(item) = l.items.iter().find(|i| i.reason == Reason::Lineage && i.resolution.is_none())
        {
            let m = r.pick(&run.members).clone();
            let entries = json!([{"subject_type": "member", "subject_id": m, "layer_id": "front"}]);
            let p = json!({"action": "switch", "history_only": true, "effective_at": now, "entries": entries,
                "replaces": [item.item_id]});
            let front = item.front_id.clone().unwrap_or_else(|| run.acct.clone());
            let mut rep = run.change(&s, n, 2, &front, p);
            rep.id = uid(6000 + i);
            if let Some(rep) = run.store(&s, rep, now, false) {
                let mut place = resolve_op(&s, n, &item.item_id, "replaced");
                place.id = uid(7000 + i);
                place.payload["by"] = json!([rep.id]);
                run.store(&s, place, now, false);
                *seen.entry("placed".into()).or_default() += 1;
            }
        }
        // a split applied while it was reversed, then brought back: an op that is no front op makes
        // the switches from before it wait
        if r.one_in(3)
            && let Some(l) = held::load_ledger(&run.conn, &run.acct).unwrap()
            && let Some(item) = l.items.iter().find(|i| i.kind == "remap.create" && i.resolution.is_none())
            && let Some(split) = run.log().0.into_iter().find(|o| o.id == item.op_id)
        {
            let remap = split.entity_id.clone().unwrap();
            let reverse = |k: u64, reversed: bool| {
                let mut o = mk_op(&s, n, "remap.reverse", 1, Some(&remap), 0, json!({"reversed": reversed}));
                o.id = uid(8000 + 3 * i + k);
                o.hlc = Hlc::new((BASE + i as i64 * 1000) as u64, 10 + k as u16, 1);
                o
            };
            run.store(&s, reverse(0, true), now, false);
            let mut apply = resolve_op(&s, n, &item.item_id, "apply");
            apply.id = uid(8000 + 3 * i + 1);
            run.store(&s, apply, now, false);
            run.check(&format!("step {i}, applied while reversed"));
            run.store(&s, reverse(2, false), now, false);
            *seen.entry("brought back".into()).or_default() += 1;
        }
        run.check(&format!("step {i}"));
        // the device writes an op of its own, or reconciles with a server that lost ops (sometimes
        // one only it still has)
        if fed.one_in(4) {
            let session = device.session.clone();
            // numbers of its own, so the names it writes are never the history's
            let mut w = run.draw(&mut fed, &session, 300 + i, now);
            w.id = uid(20_000 + i);
            w.hlc = Hlc::new((BASE + i as i64 * 1000) as u64, 7, 7);
            device.write(w, now);
            *seen.entry("device wrote".into()).or_default() += 1;
        }
        // a new device of the account: its first catch-up is the whole history so far
        if fed.one_in(10) {
            for (k, n) in std::mem::take(&mut device.seen) {
                *seen.entry(k).or_default() += n;
            }
            device = Device::new(&run.conn, &run.s1, &format!("held-device-{i}"));
            *seen.entry("new device".into()).or_default() += 1;
        }
        if fed.one_in(8) {
            let lost = (!fed.one_in(4)).then(|| {
                let session = device.session.clone();
                let mut w = run.draw(&mut fed, &session, 400 + i, now);
                w.id = uid(21_000 + i);
                w.hlc = Hlc::new((BASE + i as i64 * 1000) as u64, 8, 7);
                w
            });
            device.reconcile(lost, &format!("seed {seed} step {i}"));
            *seen.entry("device reconciled".into()).or_default() += 1;
        }
        if fed.one_in(2) {
            let tag = format!("seed {seed} step {i}");
            run.feed(&mut device, &mut fed, now, &tag);
            if !device.busy() {
                device.check(&run.conn, &tag);
            }
        }
        if r.one_in(6) {
            run.check_shown(now + 86_400_000, &format!("step {i}"));
        }
        if r.one_in(14) {
            run.check_rebuild(&format!("step {i}"));
            run.check(&format!("step {i}, rebuilt"));
            *seen.entry("rebuilt".into()).or_default() += 1;
        }
        if r.one_in(20) {
            // a purge rewrites rows the device holds: a repair sends their tombstones
            let ids = run.purge_one(&mut r);
            device.purged(ids);
            run.check(&format!("step {i}, purged"));
            run.check_shown(now + 86_400_000, &format!("step {i}, purged"));
            *seen.entry("purged".into()).or_default() += 1;
        }
    }
    let end = BASE + 90 * 86_400_000;
    run.check_shown(end, "at the end");
    if let Some(l) = held::load_ledger(&run.conn, &run.acct).unwrap() {
        *seen.entry("held on".into()).or_default() += 1;
        for item in &l.items {
            let key = match item.reason {
                Reason::Lineage => "lineage item",
                Reason::Restored => "restored item",
                _ => "late item",
            };
            *seen.entry(key.into()).or_default() += 1;
        }
        if l.items.is_empty() {
            *seen.entry("clean ledger".into()).or_default() += 1;
        }
    }
    let tag = format!("seed {seed} at the end");
    run.feed(&mut device, &mut fed, end, &tag);
    for _ in 0..40 {
        if !device.busy() {
            break;
        }
        run.feed(&mut device, &mut fed, end, &tag);
    }
    // what the last pushes stored, and their acks
    run.feed(&mut device, &mut fed, end, &tag);
    device.check(&run.conn, &tag);
    *seen.entry("device checked".into()).or_default() += 1;
    for (k, n) in std::mem::take(&mut device.seen) {
        *seen.entry(k).or_default() += n;
    }
    run.check_rebuild("at the end");
    // before anything is purged, a ledger can also be whole and still not replay
    if r.one_in(2) && held::has_checkpoint(&run.conn, &run.acct).unwrap() {
        run.check_repair(&mut r, &mut seen);
        if held::load_ledger(&run.conn, &run.acct).unwrap().is_some_and(|l| l.quarantined) {
            return seen;
        }
    }
    run.purge_one(&mut r);
    run.check("purged at the end");
    run.check_rebuild("purged at the end");
    run.check_shown(end + 86_400_000, "purged at the end");
    if r.one_in(6) {
        run.check_import(end);
        *seen.entry("imported".into()).or_default() += 1;
    }
    if r.one_in(2) && held::has_checkpoint(&run.conn, &run.acct).unwrap() {
        run.check_repair(&mut r, &mut seen);
    }
    // a ledger that fails its check: the own history stays, whatever still arrives, and nobody is shown
    if held::has_checkpoint(&run.conn, &run.acct).unwrap() {
        run.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
        for i in 0..4 {
            let s = run.s1.clone();
            let now = end + (i as i64) * 60_000;
            let mut op = run.draw(&mut r, &s, 200 + i, now);
            op.hlc = Hlc::new(now as u64, 0, 1);
            run.store(&s, op, now, r.one_in(3));
            run.check_quarantined(&format!("quarantined, op {i}"));
        }
        run.check_rebuild("quarantined");
        run.check_quarantined("quarantined, rebuilt");
    }
    seen
}

#[test]
fn live_answers_match_the_whole_fold_over_random_histories() {
    if let Ok(seed) = std::env::var("HELD_REPLAY_SEED") {
        let _g = held::enable_ident3_for_test();
        println!("{:?}", history(seed.parse().unwrap(), true));
        return;
    }
    let cases: u64 = std::env::var("HELD_REPLAY_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(400);
    let shards = 6u64;
    let runs: Vec<_> = (0..shards)
        .map(|shard| {
            std::thread::spawn(move || {
                let _g = held::enable_ident3_for_test();
                let mut seen: BTreeMap<String, usize> = BTreeMap::new();
                let mut failed = Vec::new();
                for seed in (1..=cases).filter(|s| s % shards == shard) {
                    match std::panic::catch_unwind(|| history(seed, false)) {
                        Ok(more) => more.into_iter().for_each(|(k, n)| *seen.entry(k).or_default() += n),
                        Err(e) => {
                            let text = e.downcast_ref::<String>().cloned().unwrap_or_else(|| "?".into());
                            failed.push(text.lines().next().unwrap_or_default().chars().take(160).collect::<String>());
                        }
                    }
                }
                (seen, failed)
            })
        })
        .collect();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut failed = Vec::new();
    for run in runs {
        let (s, f) = run.join().unwrap();
        s.into_iter().for_each(|(k, n)| *seen.entry(k).or_default() += n);
        failed.extend(f);
    }
    println!("{cases} histories: {seen:?}");
    assert!(failed.is_empty(), "{} of {cases} histories failed:\n{}", failed.len(), failed.join("\n"));
    // the histories reach what they are for
    for need in [
        "restored",
        "refused unit",
        "placed",
        "rebuilt",
        "purged",
        "deleted for good",
        "imported",
        "erase fence",
        "repaired",
        "repaired, signed",
        "brought back",
        "named before it arrived",
        "names an op outside the ledger",
        "legacy only",
        "lineage item",
        "restored item",
        "late item",
        "clean ledger",
        "device checked",
        "device wrote",
        "device reconciled",
        "new device",
        "device took a purge",
        "device kept its copy",
        "device could erase",
    ] {
        assert!(seen.get(need).copied().unwrap_or(0) as u64 >= cases / 20, "too few '{need}': {seen:?}");
    }
}

/// The check above catches a row that answers stale: one left from before a switch, made to look
/// current (its seq, masks and watermark all match), shows the earlier front.
#[test]
fn a_stale_publication_row_is_caught() {
    let _g = held::enable_ident3_for_test();
    let run = Run::new(1, false);
    let s = run.s1.clone();
    run.store(&s, holds_on_op(&s, 100), BASE, false);
    let switch = |n: u64, member: &str| {
        let entries = json!([{"subject_type": "member", "subject_id": member, "layer_id": "front"}]);
        let at = BASE + n as i64 * 1000;
        let mut o =
            run.change(&s, n, 1, &run.acct, json!({"action": "switch", "effective_at": at, "entries": entries}));
        o.hlc = Hlc::new(at as u64, 0, 1);
        run.store(&s, o, at, false).unwrap();
        run.check(&format!("switch {n}"));
    };
    switch(101, &run.members[0]);
    let old: (String, Option<String>) = run
        .conn
        .query_row("SELECT without_unproven, with_unproven FROM front_publication_cache", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    switch(102, &run.members[1]);
    run.conn
        .execute(
            "UPDATE front_publication_cache SET without_unproven = json_set(?1, '$.guard.ledger', last_front_seq),
                with_unproven = json_set(?2, '$.guard.ledger', last_front_seq)",
            rusqlite::params![old.0, old.1],
        )
        .unwrap();
    assert!(held::publication_row_is_current_for_test(&run.conn, &run.acct).unwrap(), "the planted row looks current");
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run.check("planted")));
    let text = caught.expect_err("a stale row passed the check");
    let text = text.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(text.contains(": publication"), "caught for another reason: {text}");
}

/// Without a checkpoint a correction leaves earlier review cards in place, even when
/// neither switch is visible together in the final fold.
#[test]
fn legacy_cards_survive_correction_and_rebuild() {
    let _g = held::enable_ident3_for_test();
    for seed in 1..=12 {
        let mut run = Run::new(seed, false);
        let mut rng = Rng(seed);
        run.legacy_only = true;
        for (n, session, member) in [(100, &run.s1, uid(10)), (101, &run.s2, uid(11))] {
            let p = json!({"entries":[{"subject_type":"member","subject_id":member,"level":"front"}]});
            let op = mk_op(session, n, "front.switch", 1, Some(&run.acct), 0, p);
            run.store(session, op.clone(), op.device_at, false).unwrap();
        }
        let card: String = run.conn.query_row("SELECT id FROM front_review", [], |r| r.get(0)).unwrap();
        let choice = mk_op(
            &run.s1,
            102,
            "front.review_resolve",
            1,
            None,
            0,
            json!({"review_id":card, "resolution":"keep_both"}),
        );
        run.store(&run.s1, choice.clone(), choice.device_at, false).unwrap();
        let undo = mk_op(&run.s1, 103, "front.retract", 1, None, 0, json!({"target_op_id":uid(100)}));
        run.store(&run.s1, undo.clone(), undo.device_at, false).unwrap();
        assert!(run.cards().contains("keep_both"));
        run.check_rebuild("resolved then retracted");
        for n in 104..130 {
            let session = if rng.one_in(2) { &run.s1 } else { &run.s2 };
            let now = 1_795_000_000_000 + n as i64 * 1000;
            let op = run.draw(&mut rng, session, n, now);
            let stored = run.store(session, op, now, false).unwrap();
            run.remember(&stored, false);
        }
        run.check_rebuild("late legacy switches and corrections");
    }
}
