//! `foreign_scope` for members (I-S2, migration 0046): the index answers as the whole log does.

use super::*;
use crate::db;
use chorus_core::hlc::Hlc;
use chorus_core::time::TimeSource;
use serde_json::json;

const NOW: i64 = 1_790_000_000_000;
const MEMBER_KINDS: [&str; 6] =
    ["member.create", "member.set", "member.archive", "member.unarchive", "member.delete", "member.restore"];

type Row = (String, String, Option<String>, String);

fn insert_op_row(c: &Connection, n: i64, scope: &str, kind: &str, entity: Option<&str>, status: &str) {
    c.execute(
        "INSERT INTO op(id, scope, kind, entity_id, payload, hlc, account_id, device_id,
                        occurred_at, device_at, tz_offset_min, received_at, status)
         VALUES (?1, ?2, ?3, ?4, '{}', ?5, 'acct', 'dev', ?6, ?6, 0, ?6, ?7)",
        params![format!("op-{n:08}"), scope, kind, entity, format!("hlc-{n:08}"), n, status],
    )
    .unwrap();
}

fn probe_op(entity: &str, scope: &str) -> Op {
    Op {
        id: chorus_core::id::new_id(NOW as u64, [9; 10]),
        kind: "member.set".into(),
        v: 1,
        scope: scope.into(),
        entity_id: Some(entity.into()),
        hlc: Hlc::new(NOW as u64, 0, 1),
        device_at: NOW,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({}),
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    }
}

fn add_row(rows: &mut Vec<Row>, scope: &str, kind: &str, entity: Option<&str>, status: &str) {
    rows.push((scope.to_string(), kind.to_string(), entity.map(str::to_string), status.to_string()));
}

fn prior_case(
    rows: &mut Vec<Row>,
    probes: &mut Vec<(String, String)>,
    entity: &str,
    sequence: &[(&str, &str, &str)],
    current_scopes: &[&str],
) {
    for (scope, kind, status) in sequence {
        add_row(rows, scope, kind, Some(entity), status);
    }
    for scope in current_scopes {
        probes.push((entity.to_string(), scope.to_string()));
    }
}

fn semantic_fixture() -> (Vec<Row>, Vec<(String, String)>) {
    let mut rows = Vec::new();
    let mut probes = Vec::new();
    for kind in MEMBER_KINDS {
        for status in ["applied", "rejected", "superseded"] {
            let entity = format!("kind:{kind}:{status}");
            add_row(&mut rows, "account:alice", kind, Some(&entity), status);
            for scope in ["account:alice", "account:bob", "space:s"] {
                probes.push((entity.clone(), scope.to_string()));
            }
        }
    }
    for (scope, kind, status) in [
        ("account:z", "member.create", "applied"),
        ("account:a", "member.set", "applied"),
        ("space:s", "member.archive", "applied"),
        ("account:z", "member.unarchive", "rejected"),
        ("account:a", "member.delete", "superseded"),
        ("account:a", "member.restore", "applied"),
        ("account:m", "message.send", "applied"),
        ("account:z", "member.update", "applied"),
    ] {
        add_row(&mut rows, scope, kind, Some("mixed:all"), status);
    }
    for scope in ["account:a", "account:m", "account:z", "space:s", "space:t", "server", "account:unknown"] {
        probes.push(("mixed:all".to_string(), scope.to_string()));
    }
    for kind in [
        "message.send",
        "message.edit",
        "channel.set",
        "space.set",
        "account.set",
        "system.set",
        "group.set",
        "state.set",
        "bucket.set",
        "relationship.set",
        "reltype.set",
        "front.switch",
        "reaction.add",
        "read.mark",
        "member.update",
    ] {
        add_row(&mut rows, "account:bob", kind, Some("only:nonmember"), "applied");
    }
    for scope in ["account:alice", "account:bob", "space:s"] {
        probes.push(("only:nonmember".to_string(), scope.to_string()));
    }
    add_row(&mut rows, "account:bob", "member.set", None, "applied");
    for scope in ["account:alice", "account:bob"] {
        probes.push(("never:seen".to_string(), scope.to_string()));
    }
    prior_case(
        &mut rows,
        &mut probes,
        "order:set_before_create_same_scope",
        &[("account:alice", "member.set", "applied"), ("account:alice", "member.create", "applied")],
        &["account:alice", "account:bob"],
    );
    prior_case(
        &mut rows,
        &mut probes,
        "order:foreign_set_before_local_create",
        &[("account:bob", "member.set", "applied"), ("account:alice", "member.create", "applied")],
        &["account:alice", "account:bob"],
    );
    prior_case(
        &mut rows,
        &mut probes,
        "order:foreign_rejected_set_before_local_create",
        &[("account:bob", "member.set", "rejected"), ("account:alice", "member.create", "applied")],
        &["account:alice", "account:bob"],
    );
    prior_case(
        &mut rows,
        &mut probes,
        "order:foreign_applied_set_before_unwritten_create",
        &[("account:bob", "member.set", "applied")],
        &["account:alice", "account:bob"],
    );
    prior_case(
        &mut rows,
        &mut probes,
        "order:local_set_before_create_plus_foreign_nonmember",
        &[
            ("account:alice", "member.set", "applied"),
            ("account:alice", "member.create", "applied"),
            ("account:bob", "message.edit", "applied"),
        ],
        &["account:alice", "account:bob"],
    );
    prior_case(
        &mut rows,
        &mut probes,
        "order:other_scope_below_and_above_current",
        &[
            ("space:s", "member.set", "applied"),
            ("account:z", "member.set", "applied"),
            ("account:m", "member.create", "applied"),
        ],
        &["account:m", "account:z"],
    );
    (rows, probes)
}

fn expected_foreign(rows: &[Row], entity: &str, current_scope: &str) -> bool {
    rows.iter().any(|(scope, kind, row_entity, status)| {
        row_entity.as_deref() == Some(entity)
            && scope != current_scope
            && status == "applied"
            && MEMBER_KINDS.contains(&kind.as_str())
    })
}

#[test]
fn member_foreign_scope_semantics_match_the_log_predicate() {
    let (rows, probes) = semantic_fixture();
    let mut c = db::open_memory().unwrap();
    db::migrate(&mut c).unwrap();
    for (n, (scope, kind, entity, status)) in rows.iter().enumerate() {
        insert_op_row(&c, n as i64 + 1, scope, kind, entity.as_deref(), status);
    }
    for (entity, scope) in &probes {
        let want = expected_foreign(&rows, entity, scope);
        let expected = want.then(|| {
            let whose = if scope.starts_with("space:") { "is in another space" } else { "belongs to another account" };
            format!("that member {whose}")
        });
        for replay in [false, true] {
            let got = foreign_scope(&c, "acct", &probe_op(entity, scope), replay).unwrap();
            assert_eq!(got, expected, "entity={entity} scope={scope} replay={replay}");
        }
    }
}

#[test]
fn member_foreign_scope_sees_either_side_of_long_same_scope_history() {
    let mut c = db::open_memory().unwrap();
    db::migrate(&mut c).unwrap();
    let mut n = 0i64;
    for i in 0..300 {
        n += 1;
        let kind = if i == 0 { "member.create" } else { "member.set" };
        insert_op_row(&c, n, "account:m", kind, Some("history:local"), "applied");
        insert_op_row(&c, n + 1000, "account:m", kind, Some("history:below"), "applied");
        insert_op_row(&c, n + 2000, "account:m", kind, Some("history:above"), "applied");
    }
    insert_op_row(&c, 5000, "account:a", "member.set", Some("history:below"), "applied");
    insert_op_row(&c, 5001, "space:z", "member.set", Some("history:above"), "applied");
    assert_eq!(foreign_scope(&c, "acct", &probe_op("history:local", "account:m"), false).unwrap(), None);
    assert_eq!(
        foreign_scope(&c, "acct", &probe_op("history:below", "account:m"), false).unwrap().as_deref(),
        Some("that member belongs to another account")
    );
    assert_eq!(
        foreign_scope(&c, "acct", &probe_op("history:above", "account:m"), false).unwrap().as_deref(),
        Some("that member belongs to another account")
    );
}

#[test]
fn member_foreign_scope_plan_uses_partial_covering_index_with_and_without_analyze() {
    let mut c = db::open_memory().unwrap();
    db::migrate(&mut c).unwrap();
    let mut n = 0i64;
    for i in 0..1000 {
        n += 1;
        let kind = if i == 0 { "member.create" } else { "member.set" };
        insert_op_row(&c, n, "account:alice", kind, Some("member:history"), "applied");
        for j in 0..4 {
            n += 1;
            insert_op_row(&c, n, "space:s", "message.send", Some(&format!("message:{i}:{j}")), "applied");
        }
    }
    let sql = foreign_scope_sql("member");
    let plan = |c: &Connection| -> Vec<String> {
        let mut st = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        st.query_map(params!["member:history", "account:alice"], |r| r.get::<_, String>(3))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    eprintln!("bundled SQLite {}", rusqlite::version());
    let assert_plan = |plan: Vec<String>, phase: &str| {
        let joined = plan.join(" | ");
        let covering =
            plan.iter().filter(|step| step.contains("SEARCH op USING COVERING INDEX op_member_scope")).count();
        assert_eq!(covering, 2, "{phase}: both ordered range branches must use the partial covering index: {joined}");
        assert!(joined.contains("(entity_id=? AND scope<?)"), "{phase}: lower range missing: {joined}");
        assert!(joined.contains("(entity_id=? AND scope>?)"), "{phase}: upper range missing: {joined}");
        assert!(!joined.contains("op_entity") && !joined.contains("op_kind"), "{phase}: fallback index used: {joined}");
    };
    assert_plan(plan(&c), "before ANALYZE");
    c.execute_batch("ANALYZE").unwrap();
    let stats: Option<String> = c
        .query_row("SELECT stat FROM sqlite_stat1 WHERE tbl = 'op' AND idx = 'op_member_scope'", [], |r| r.get(0))
        .optional()
        .unwrap();
    assert!(stats.is_some(), "ANALYZE must collect statistics for the member index");
    assert_plan(plan(&c), "after ANALYZE");
}

#[test]
fn member_scope_index_matches_catalogue_and_generated_query() {
    let catalogue: Vec<&str> =
        op::CATALOGUE.iter().filter(|spec| op::home_table(spec) == Some("member")).map(|spec| spec.kind).collect();
    assert_eq!(catalogue, MEMBER_KINDS, "the index must cover exactly the member-writing kinds");
    let list = kinds_writing("member");
    let expected_list = MEMBER_KINDS.iter().map(|kind| format!("'{kind}'")).collect::<Vec<_>>().join(", ");
    assert_eq!(list, expected_list, "member kinds must stay in catalogue order");
    let (_, migration_sql) = db::MIGRATIONS
        .iter()
        .find(|(name, _)| *name == "0046_member_scope")
        .expect("migration 0046_member_scope is registered");
    let normalized = migration_sql.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        normalized
            .contains(&format!("ON op(entity_id, scope, status, kind) WHERE status = 'applied' AND kind IN ({list})")),
        "migration 0046 index predicate or kind list drifted: {normalized}"
    );
    let member_sql = foreign_scope_sql("member");
    assert!(member_sql.contains("scope < ?2") && member_sql.contains("scope > ?2"), "{member_sql}");
    assert!(!member_sql.contains("scope <> ?2"), "{member_sql}");
    assert!(member_sql.contains(&format!("kind IN ({list})")), "{member_sql}");
    for table in ["channel", "message", "space", "account", "system"] {
        let sql = foreign_scope_sql(table);
        assert!(sql.contains("scope <> ?2"), "{table}: non-member query keeps its shape: {sql}");
        assert!(!sql.contains("UNION ALL"), "{table}: ordered ranges are member-only: {sql}");
        assert!(sql.contains(&format!("kind IN ({})", kinds_writing(table))), "{table}: {sql}");
    }
    let mut c = db::open_memory().unwrap();
    db::migrate(&mut c).unwrap();
    let index_count: i64 = c
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND tbl_name = 'op' AND name = 'op_member_scope'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(index_count, 1, "migration 0046 creates the member scope index");
    let cols: Vec<String> = c
        .prepare("SELECT name FROM pragma_index_info('op_member_scope') ORDER BY seqno")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(cols, ["entity_id", "scope", "status", "kind"]);
}
