//! What an account needs of its devices (`account.needs`, IDENTITY §11.1, D-536, D-558) has one answer, whoever asks:
//! the write itself, a replay of the log, the backfill of a release, an import, a purge and a backup's check. Each row
//! below is an account whose only trace of a capability is one that a projector of its own returns early on.

use chorus_core::access::reference::{Facts, HeldInputs, World};
use chorus_core::identity;
use chorus_core::identity::held::{HOLDS_ON, Part, item_id};
use chorus_core::op::{Op, held_erased_payload};
use chorus_core::sync::{CAP_IDENT1, CAP_IDENT4M};
use chorus_server::{accounts, backup, held, oplog, project, purge, reconcile};
use rusqlite::Connection;
use serde_json::{Value, json};

use super::identity_held::{
    Env, holds_on_op, make_account, mk_op, push, resolve_op, seed_members, split_op, switch_op, uid,
};

const NOW: i64 = 1_795_000_100_000;

/// What the next release turns on (S1a, I3m).
const NEXT: &[&str] = &[CAP_IDENT1, CAP_IDENT4M];

/// How a row's ops get in.
enum In {
    /// A device pushes them.
    Pushed,
    /// A device gives them back after a restore, from before the server's copy.
    Restored,
    /// The server's own, or the leftover of one: straight into the log and the projections.
    Stored,
    /// Pushed, and then the operator purges the last.
    Purged,
    /// Stored, and then deleted for good by its owner.
    Erased,
}
use In::*;

struct Row {
    what: &'static str,
    how: In,
    ops: Vec<Op>,
    needs: &'static [&'static str],
}

fn rows(s: &chorus_server::ingest::Session, kit: &str) -> Vec<Row> {
    let pref = |n, key: &str, value: Value| {
        mk_op(s, n, "pref.set", 1, None, 0, json!({"device": "", "key": key, "value": value}))
    };
    let entries = json!([{"subject_type": "member", "subject_id": kit, "layer_id": "front"}]);
    let placed = json!({"action": "switch", "history_only": true, "effective_at": NOW, "entries": entries,
        "replaces": [format!("held:{}#lineage", uid(90))]});
    let unpacked = json!({"remap_id": uid(91), "part": 0, "last": true, "results": []});
    let row = |what, how, ops, needs| Row { what, how, ops, needs };
    // I3m and S1a, whose capabilities the next release turns on ([`NEXT`])
    let ended = |maintainer: Value| {
        let entries = json!([{"id": "e1", "from": [uid(11)], "to": [], "mode": "ended", "past": "keep"}]);
        json!({"effective_at": NOW, "scope": "partial", "entries": entries, "maintainer": maintainer})
    };
    let account = s.account_id.as_str();
    let link = json!({"form": "v2", "type_id": identity::contains_type_id(account), "ends": [
        {"role": "from", "kind": "member", "id": kit}, {"role": "to", "kind": "group", "id": uid(92)}]});
    let link_id = identity::legacy_contains_id(account, kit);
    let with = |more: Value| {
        let mut p = link.clone();
        p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        p
    };
    let layers = |n, value| pref(n, "identity.fronting_layers", value);
    let ident3 = &["ident3"][..];
    vec![
        row("a turn-on", Pushed, vec![holds_on_op(s, 40)], ident3),
        row(
            "a turn-on that a later \"off\" beat already",
            Pushed,
            vec![pref(41, HOLDS_ON, json!(false)), holds_on_op(s, 40)],
            ident3,
        ),
        row("a turn-on that only its tombstone is left of", Purged, vec![holds_on_op(s, 40)], ident3),
        row(
            "a decision without its turn-on",
            Restored,
            vec![resolve_op(s, 40, &format!("held:{}#lineage", uid(90)), "discard")],
            ident3,
        ),
        row(
            "a placement without its turn-on",
            Restored,
            vec![mk_op(s, 40, "front.change", 2, Some(&s.account_id), 0, placed)],
            ident3,
        ),
        row(
            "the server's record of a plan",
            Stored,
            vec![mk_op(s, 40, "remap.unpacked", 1, None, 0, unpacked)],
            ident3,
        ),
        row(
            "a remap with a plan, deleted for good",
            Erased,
            vec![mk_op(s, 40, "remap.create", 2, Some(&uid(91)), 0, json!({}))],
            &["ident2", "ident3"],
        ),
        row(
            "a chat's exclusion that a later one took back already",
            Pushed,
            vec![pref(41, "chat_exclude:c1", Value::Null), pref(40, "chat_exclude:c1", json!([kit]))],
            &["ident4"],
        ),
        row(
            "a remap with a maintainer",
            Pushed,
            vec![mk_op(s, 40, "remap.create", 1, Some(&uid(91)), 0, ended(json!(kit)))],
            &["ident2", "ident4m"],
        ),
        row(
            "a remap that says nobody maintains",
            Pushed,
            vec![mk_op(s, 40, "remap.create", 1, Some(&uid(91)), 0, ended(Value::Null))],
            &["ident2"],
        ),
        row(
            "a subsystem's switch",
            Pushed,
            vec![mk_op(s, 40, "relationship.set", 2, Some(&link_id), 0, with(json!({"see": "both"})))],
            &["ident1"],
        ),
        row(
            "a subsystem's switch, as the pref's copy",
            Pushed,
            vec![mk_op(
                s,
                40,
                "relationship.set",
                2,
                Some(&link_id),
                0,
                with(json!({"see": "both", "migration_source": uid(39)})),
            )],
            &["ident1"],
        ),
        row(
            "a subsystem's switch that follows the type again",
            Pushed,
            vec![mk_op(s, 40, "relationship.set", 3, Some(&link_id), 0, with(json!({"see": "inherit"})))],
            &["ident1", "ident4"],
        ),
        row(
            "a pref's copy with no switch",
            Pushed,
            vec![mk_op(s, 40, "relationship.set", 2, Some(&link_id), 0, with(json!({"migration_source": uid(39)})))],
            &[],
        ),
        row(
            "layers narrower than fronting and co-conscious, taken back already",
            Pushed,
            vec![layers(41, Value::Null), layers(40, json!(["front"]))],
            &["ident1"],
        ),
        row("held review off, set by hand", Pushed, vec![pref(40, HOLDS_ON, json!(false))], &[]),
        row("another preference's tombstone", Purged, vec![pref(40, "theme", json!("dark"))], &[]),
        row(
            "a tombstone from before they kept the preference's name",
            Stored,
            vec![mk_op(s, 40, "pref.set", 1, None, 0, json!({"purged": true}))],
            &[],
        ),
    ]
}

struct Asked<'a> {
    env: &'a Env,
    conn: &'a mut Connection,
    acct: &'a str,
}

impl Asked<'_> {
    fn needs(&self) -> Vec<String> {
        accounts::needs(self.conn, self.acct).unwrap()
    }

    fn forget(&self) {
        self.conn.execute("UPDATE account SET needs = '[]' WHERE id = ?1", [self.acct]).unwrap();
    }

    fn log(&self) -> Vec<Op> {
        oplog::for_scope_kinds(self.conn, &format!("account:{}", self.acct), "").unwrap()
    }
}

type Caller = (&'static str, fn(&mut Asked) -> Vec<String>);

/// Everything that works out what an account needs. The first is the write itself, which is over by now.
const CALLERS: &[Caller] = &[
    ("the write itself", |a| a.needs()),
    ("core, over the log", |a| chorus_core::sync::needs_for(&a.log(), &held::enabled_caps())),
    ("a rebuild in place", |a| {
        a.forget();
        project::rebuild(a.conn).unwrap();
        a.needs()
    }),
    ("the backfill of a release", |a| {
        a.forget();
        accounts::backfill_needs(a.conn, &held::enabled_caps()).unwrap();
        a.needs()
    }),
    ("the backfill's catch-up", |a| {
        a.forget();
        accounts::backfill_needs_since(a.conn, &held::enabled_caps(), 0).unwrap();
        a.needs()
    }),
    ("a purge of something else", |a| {
        let other = a.log().into_iter().find(|o| o.kind == "member.create").unwrap();
        purge::run(&a.env.cfg, a.conn, &purge::Target::Op(other.id), "needs").unwrap();
        a.needs()
    }),
    ("an import", |a| {
        chorus_server::export_job::build(&a.env.cfg, a.conn, "job1", a.acct, NOW, &mut |_| true).unwrap();
        let zip = chorus_server::export_job::dir(&a.env.cfg).join("job1.zip");
        let to = Env::new("needs-import");
        let (_lock, mut conn) = to.open_server();
        chorus_server::import::import_account(&to.cfg, &mut conn, &zip, &Default::default(), NOW).unwrap();
        accounts::needs(&conn, a.acct).unwrap()
    }),
    ("the reference evaluator", |a| {
        let held = HeldInputs { ident3_enabled: true, next_caps: NEXT, ..Default::default() };
        let world = World::from_log_with_evidence(&a.log(), &Facts::default(), &held);
        world.accounts.get(a.acct).map(|r| r.needs.clone()).unwrap_or_default()
    }),
];

fn put(env: &Env, conn: &mut Connection, s: &chorus_server::ingest::Session, row: &Row) {
    for o in &row.ops {
        match row.how {
            Pushed | Purged => drop(push(conn, s, o.clone(), NOW, false)),
            Restored => {
                reconcile::start(conn, NOW).unwrap();
                push(conn, s, o.clone(), NOW, true);
            }
            Stored | Erased => {
                let mut o = o.clone();
                o.account_id = Some(s.account_id.clone());
                (o.occurred_at, o.received_at) = (Some(NOW), Some(NOW));
                o.seq = Some(oplog::insert(conn, &o, false, false).unwrap());
                project::after_insert(conn, &o).unwrap();
            }
        }
    }
    if matches!(row.how, Erased) {
        let marked = held_erased_payload().to_string();
        conn.execute("UPDATE op SET payload = ?1 WHERE id = ?2", [&marked, &row.ops[0].id]).unwrap();
    }
    if matches!(row.how, Purged) {
        purge::run(&env.cfg, conn, &purge::Target::Op(row.ops.last().unwrap().id.clone()), "needs").unwrap();
    }
}

#[test]
fn what_an_account_needs_has_one_answer_everywhere() {
    let _on = held::enable_ident3_for_test();
    let _next = held::enable_next_caps_for_test(NEXT);
    let mut wrong = Vec::new();
    for i in 0.. {
        let env = Env::new("needs");
        let (lock, mut conn) = env.open_server();
        let acct = uid(1);
        let (s, _) = make_account(&conn, &acct, "alice");
        let kit = uid(10);
        seed_members(&conn, &s, &[(&kit, "Kit"), (&uid(11), "Rin")], 20);
        let mut rows = rows(&s, &kit);
        if i >= rows.len() {
            break;
        }
        let row = rows.swap_remove(i);
        put(&env, &mut conn, &s, &row);
        for (who, ask) in CALLERS {
            // (the mark is this server's word: an import leaves it behind, IDENTITY §8.7)
            if matches!(row.how, Erased) && *who == "an import" {
                continue;
            }
            let got = ask(&mut Asked { env: &env, conn: &mut conn, acct: &acct });
            if got != row.needs {
                wrong.push(format!("{}: {who} says {got:?}, not {:?}", row.what, row.needs));
            }
        }
        // the last two read the file: a backup's check compares a rebuild with it, and a swapped rebuild replaces it
        conn.execute("UPDATE account SET needs = ?1", [json!(row.needs).to_string()]).unwrap();
        drop((conn, lock));
        if let Err(e) = backup::create(&env.cfg, None) {
            wrong.push(format!("{}: a backup's check says {e:#}", row.what));
        }
        project::rebuild_swap(&env.cfg.db_path()).unwrap();
        let got = accounts::needs(&Connection::open(env.cfg.db_path()).unwrap(), &acct).unwrap();
        if got != row.needs {
            wrong.push(format!("{}: a swapped rebuild says {got:?}, not {:?}", row.what, row.needs));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// An account with held review on, Kit fronting, and a remap of Kit made without knowing that, which so waits and names
/// Rin as its maintainer. With `another`, a second remap that names one and applies.
struct Waiting {
    env: Env,
    lock: chorus_server::server_lock::ServerLock,
    conn: Connection,
    acct: String,
    s: chorus_server::ingest::Session,
    remap: Op,
}

fn waiting(tag: &str, another: bool) -> Waiting {
    let env = Env::new(tag);
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let (mut s, mut late) = make_account(&conn, &acct, "alice");
    for s in [&mut s, &mut late] {
        s.caps.extend(NEXT.iter().map(|c| c.to_string()));
    }
    let (kit, rin, moss) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s, &[(&kit, "Kit"), (&rin, "Rin"), (&moss, "Moss"), (&uid(13), "Fern")], 20);
    push(&conn, &s, holds_on_op(&s, 30), NOW, false);
    push(&conn, &s, switch_op(&s, 31, &kit, NOW + 1000), NOW + 1000, false);
    let mut remap = split_op(&late, 33, &uid(32), &kit, &moss, &uid(13), 0);
    remap.payload["maintainer"] = json!(rin);
    let remap = push(&conn, &late, remap, NOW + 2000, false);
    if another {
        let mut second = split_op(&s, 35, &uid(34), &moss, &kit, &uid(13), i64::MAX);
        second.payload["maintainer"] = json!(rin);
        push(&conn, &s, second, NOW + 3000, false);
    }
    let ledger = held::load_whole_ledger(&conn, &acct).unwrap().unwrap();
    assert!(ledger.never_applied.contains(&remap.id), "precondition: it waits: {ledger:?}");
    Waiting { env, lock, conn, acct, s, remap }
}

impl Waiting {
    fn needs(&self) -> Vec<String> {
        accounts::needs(&self.conn, &self.acct).unwrap()
    }

    fn erase(&self) {
        let erase = resolve_op(&self.s, 50, &item_id(&self.remap.id, &Part::Whole), "erase");
        push(&self.conn, &self.s, erase, NOW + 10_000, false);
        purge::finish_held_erases(&self.env.cfg, &self.conn).unwrap();
        let payload = oplog::by_id(&self.conn, &self.remap.id).unwrap().unwrap().payload;
        assert_eq!(payload, held_erased_payload());
    }
}

/// Decision F (I3m): a tombstone doesn't say that its remap named a maintainer, so `ident4m` goes with the last one
/// that did, and everybody who works it out from the log says the same as what is stored.
#[test]
fn erasing_a_maintainer_remap_drops_its_need() {
    let _on = held::enable_ident3_for_test();
    let _next = held::enable_next_caps_for_test(NEXT);
    for another in [false, true] {
        let mut w = waiting("needs-maintainer", another);
        assert_eq!(w.needs(), ["ident2", "ident3", "ident4m"]);
        w.erase();
        let want: &[&str] = if another { &["ident2", "ident3", "ident4m"] } else { &["ident2", "ident3"] };
        for (who, ask) in CALLERS {
            let mut got = ask(&mut Asked { env: &w.env, conn: &mut w.conn, acct: &w.acct });
            if *who == "an import" {
                got.push("ident2".into()); // the mark is this server's word: an import leaves the remap behind
                got.sort();
                got.dedup();
            }
            assert_eq!(got, want, "another: {another}, {who}");
        }
        let Waiting { env, lock, conn, acct, .. } = w;
        drop((conn, lock));
        backup::create(&env.cfg, None).unwrap();
        project::rebuild_swap(&env.cfg.db_path()).unwrap();
        assert_eq!(accounts::needs(&Connection::open(env.cfg.db_path()).unwrap(), &acct).unwrap(), want);
    }
}

/// The way back is this build with the two capabilities off. A held remap that is deleted for good meanwhile takes its
/// need along all the same: once they are on again nothing is left that a backup's check would trip over.
#[test]
fn erasing_it_in_the_fallback_leaves_nothing_behind() {
    let _on = held::enable_ident3_for_test();
    let next = held::enable_next_caps_for_test(NEXT);
    let w = waiting("needs-fallback", false);
    accounts::ensure_release_needs(&w.conn).unwrap();
    drop(next);
    assert!(accounts::ensure_release_needs(&w.conn).unwrap(), "another release");
    assert_eq!(w.needs(), ["ident2", "ident3", "ident4m"], "the way back keeps what is recorded");
    w.erase();
    assert_eq!(w.needs(), ["ident2", "ident3"]);
    backup::create(&w.env.cfg, None).unwrap();

    let _next = held::enable_next_caps_for_test(NEXT);
    assert!(accounts::ensure_release_needs(&w.conn).unwrap());
    assert_eq!(w.needs(), ["ident2", "ident3"]);
    backup::create(&w.env.cfg, None).unwrap();
}
