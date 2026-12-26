//! What an account needs of its devices (`account.needs`, IDENTITY §11.1, D-536, D-558) has one answer, whoever asks:
//! the write itself, a replay of the log, the backfill of a release, an import, a purge and a backup's check. Each row
//! below is an account whose only trace of a capability is one that a projector of its own returns early on.

use chorus_core::access::reference::{Facts, HeldInputs, World};
use chorus_core::identity::held::HOLDS_ON;
use chorus_core::op::{Op, held_erased_payload};
use chorus_server::{accounts, backup, held, oplog, project, purge, reconcile};
use rusqlite::Connection;
use serde_json::{Value, json};

use super::identity_held::{Env, holds_on_op, make_account, mk_op, push, resolve_op, seed_members, uid};

const NOW: i64 = 1_795_000_100_000;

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
        let held = HeldInputs { ident3_enabled: true, ..Default::default() };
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
