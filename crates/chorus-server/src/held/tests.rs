use super::*;
use chorus_core::hlc::Hlc;
use serde_json::{Value, json};

const A: &str = "0192f8c2-0000-7000-8000-0000000000a1";
const B: &str = "0192f8c2-0000-7000-8000-0000000000a3";
const T: u64 = 1_790_000_000_000;

fn op(i: u64, account: &str, kind: &str, v: u32, payload: Value) -> Op {
    serde_json::from_value(json!({"id": chorus_core::id::new_id(T + i * 1000, [i as u8; 10]),
        "scope": format!("account:{account}"), "kind": kind, "v": v, "entity_id": account,
        "hlc": Hlc::new(T + i * 1000, 0, 1), "device_at": T + i * 1000, "occurred_at": T + i * 1000,
        "received_at": T + i * 1000, "account_id": account, "device_id": "0192f8c2-0000-7000-8000-0000000000d1",
        "payload": payload}))
    .unwrap()
}

/// Two accounts, mostly old v1 switches, with the few ops a frontier holds among them.
fn database() -> Connection {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    let kit = json!([{"subject_type": "member", "subject_id": "kit", "layer_id": "front"}]);
    let mut last: BTreeMap<&str, String> = BTreeMap::new();
    for i in 0..2000 {
        let account = if i % 2 == 0 { A } else { B };
        let target = last.get(account).cloned().unwrap_or_default();
        let o = match i % 100 {
            7 => op(i, account, "front.change", 1, json!({"action": "retract", "target_op_id": target})),
            9 => {
                let p = json!({"review_id": format!("held:{target}#lineage"), "resolution": "hold"});
                op(i, account, "front.review_resolve", 2, p)
            }
            11 => op(i, account, "pref.set", 1, json!({"device": "", "key": "identity.holds_on", "value": true})),
            13 => op(i, account, "pref.set", 1, json!({"device": "", "key": "theme", "value": "dark"})),
            _ => op(i, account, "front.change", 1, json!({"action": "switch", "effective_at": T + i, "entries": kit})),
        };
        if o.payload["action"] == "switch" {
            last.insert(account, o.id.clone());
        }
        crate::oplog::insert(&conn, &o, false, false).unwrap();
    }
    conn
}

fn plan(conn: &Connection, sql: &str, args: impl rusqlite::Params) -> String {
    let mut st = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let rows = st.query_map(args, |r| r.get::<_, String>(3)).unwrap();
    rows.map(Result::unwrap).collect::<Vec<_>>().join(" | ")
}

/// Each statement of the frontier seeks its own index, with and without statistics: none of them reads
/// the account's whole history (I2a2a S1, design §4.4).
#[test]
fn the_frontier_reads_its_indexes_with_and_without_analyze() {
    let conn = database();
    let [indexed, holds_on, past, by_id, corrections] = frontier_statements();
    let scope = format!("account:{A}");
    let check = |when: &str| {
        for (sql, want, p) in [
            (&indexed, "INDEX op_held_frontier (scope=?)", plan(&conn, &indexed, [&scope])),
            (&holds_on, "INDEX op_holds_on_scope (scope=?)", plan(&conn, &holds_on, [&scope])),
            (&past, "INDEX op_scope_seq (scope=? AND seq>?)", plan(&conn, &past, params![&scope, 1990])),
            (&by_id, "INDEX sqlite_autoindex_op_1 (id=?)", plan(&conn, &by_id, params!["x", &scope])),
            (&corrections, "INDEX op_front_target (<expr>=?)", plan(&conn, &corrections, params!["x", &scope])),
        ] {
            assert!(p.starts_with("SEARCH op USING") && p.contains(want), "{when}: {sql}\n{p}");
        }
    };
    check("before ANALYZE");
    conn.execute_batch("ANALYZE").unwrap();
    check("after ANALYZE");
}

/// What goes out with every switch, and what a backup asks of each account, reads the purged ops alone: both
/// seek `op_purged_ledger` (0051), with and without statistics, and find what a read of every op finds.
#[test]
fn purged_ops_are_found_by_their_index() {
    let conn = database();
    let scope = format!("account:{A}");
    let ops: Vec<(String, String)> = conn
        .prepare("SELECT id, kind FROM op WHERE scope = ?1 AND seq % 97 = 0")
        .unwrap()
        .query_map([&scope], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for (n, (id, _)) in ops.iter().enumerate() {
        let marked = if n % 2 == 0 { json!({"purged": true}) } else { chorus_core::op::held_erased_payload() };
        conn.execute("UPDATE op SET payload = ?2 WHERE id = ?1", params![id, marked.to_string()]).unwrap();
    }
    let want: BTreeSet<&str> = ops.iter().map(|(id, _)| id.as_str()).collect();
    assert!(want.len() > 5 && ops.iter().all(|(_, k)| k.starts_with("front.")), "{ops:?}");
    let [listed, any] = purged_statements();
    let check = |when: &str| {
        for (sql, p) in [
            (&listed, plan(&conn, &listed, params![&scope, 5000])),
            (&any, plan(&conn, &any, params![&scope, None::<String>])),
        ] {
            assert!(p.contains("SEARCH op USING INDEX op_purged_ledger (scope=?"), "{when}: {sql}\n{p}");
        }
        let (erased, purged) = evidence::purged_ops(&conn, A, 5000).unwrap();
        assert!(erased.len() > 2 && purged.len() > 2);
        assert_eq!(erased.iter().chain(&purged).map(String::as_str).collect::<BTreeSet<_>>(), want, "{when}");
        assert!(account_has_purged_held_op(&conn, A, None).unwrap());
        assert!(!account_has_purged_held_op(&conn, B, None).unwrap());
    };
    check("before ANALYZE");
    conn.execute_batch("ANALYZE").unwrap();
    check("after ANALYZE");
}

/// Evidence that names an op the whole log does not hold (another kind, another account, not applied)
/// brings nothing into the frontier (S1 review, L2).
#[test]
fn the_frontier_takes_by_id_only_what_the_whole_log_holds() {
    let conn = database();
    let other_kind = op(5000, A, "member.update", 1, json!({"name": "Kit"}));
    let other_account = op(5001, B, "front.change", 1, json!({"action": "retract", "target_op_id": ""}));
    let not_applied = op(5002, A, "front.change", 1, json!({"action": "retract", "target_op_id": ""}));
    for o in [&other_kind, &other_account, &not_applied] {
        crate::oplog::insert(&conn, o, false, false).unwrap();
    }
    conn.execute("UPDATE op SET status = 'rejected' WHERE id = ?1", [&not_applied.id]).unwrap();
    let (all, _) = load_whole_log(&conn, A, None).unwrap();
    let mut ev = Evidence { through_seq: all.last().and_then(|o| o.seq), ..Default::default() };
    ev.applied.extend([other_kind.id.clone(), other_account.id.clone(), not_applied.id.clone()]);
    let (frontier, _) = load_frontier(&conn, A, &ev).unwrap();
    for o in [&other_kind, &other_account, &not_applied] {
        assert!(!all.iter().any(|f| f.id == o.id), "the whole log holds {}", o.kind);
        assert!(!frontier.iter().any(|f| f.id == o.id), "the frontier took {} by id", o.kind);
    }
}

/// The frontier holds every op the rules name and no old switch beyond them.
#[test]
fn the_frontier_holds_what_its_rules_name() {
    let conn = database();
    let (all, _) = load_whole_log(&conn, A, None).unwrap();
    let ev = Evidence { through_seq: all.last().and_then(|o| o.seq), ..Default::default() };
    let (frontier, _) = load_frontier(&conn, A, &ev).unwrap();
    let kinds = |ops: &[Op]| ops.iter().filter(|o| o.kind == "front.review_resolve").count();
    // every resolution, its target, and the target's correction
    assert_eq!(kinds(&frontier), kinds(&all));
    for r in frontier.iter().filter(|o| o.kind == "front.review_resolve") {
        let target = core_held::frontier_names(r);
        assert!(frontier.iter().any(|o| target.contains(&o.id)), "{target:?}");
        assert!(frontier.iter().any(|o| o.payload["target_op_id"] == json!(target[0])));
    }
    assert!(frontier.iter().all(|o| o.scope == format!("account:{A}")));
    assert!(frontier.len() * 10 < all.len(), "{} of {}", frontier.len(), all.len());
    // with nothing judged yet, every op is past the watermark
    let (everything, _) = load_frontier(&conn, A, &Evidence::default()).unwrap();
    assert_eq!(everything.iter().map(|o| &o.id).collect::<Vec<_>>(), all.iter().map(|o| &o.id).collect::<Vec<_>>());
}
