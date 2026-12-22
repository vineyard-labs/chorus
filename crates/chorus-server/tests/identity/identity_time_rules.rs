use crate::common;
use chorus_core::{hlc::Hlc, op::Op};
use chorus_server::{ingest, project};
use common::identity::{NOW, World};
use serde_json::{Value, json};

fn candidate(w: &mut World, account: &str, n: u64, kind: &str, payload: Value) -> Op {
    serde_json::from_value(json!({"id":w.id(),"kind":kind,"v":2,"scope":format!("account:{account}"),"entity_id":account,"hlc":Hlc::new(NOW as u64+n,0,77),"device_at":NOW+n as i64,"payload":payload})).unwrap()
}

fn submit(w: &World, account: &str, o: Op) -> chorus_core::sync::AckResult {
    let now = o.device_at;
    let s = ingest::Session {
        account_id: account.into(),
        device_id: "phone".into(),
        caps: vec!["ident4".into()],
        sample: chorus_core::time::ClockSample { server_time: now, mono: None, boot_id: None, offset_ms: 0 },
    };
    ingest::accept(&w.c, &s, o, now, false).unwrap().0
}

#[test]
fn time_rules_projection_and_device_loader_agree_after_rebuild() {
    let mut w = World::new();
    let account = w.account("system", "r2brules");
    let has_column: bool =
        w.c.query_row("SELECT count(*)>0 FROM pragma_table_info('system') WHERE name='time_rules'", [], |r| r.get(0))
            .unwrap();
    assert!(has_column, "migration 0045 adds the structural system schedule");
    w.op(&account, "system.set", &format!("account:{account}"), &account, json!({"timezone":"Asia/Manila"}));
    let o = candidate(
        &mut w,
        &account,
        100_000,
        "system.set",
        json!({"time_rules":{"version":1,"tz":"Asia/Manila","transitions":[[0,480]],"covered_until":NOW+40_000_000_000_i64}}),
    );
    assert!(submit(&w, &account, o).error.is_none());
    let before = chorus_server::access::identity::load(&w.c, &account, NOW + 100_001).unwrap();
    assert_eq!(before.config.time_rules.tz, "Asia/Manila");
    let ops = chorus_server::oplog::applied_after(&w.c, 0, 1000).unwrap();
    let projection = chorus_core::model::project(ops.iter()).canonical();
    let device = chorus_core::identity::device_config(&projection, &account);
    assert_eq!(before.config.time_rules, device.time_rules);
    project::rebuild(&mut w.c).unwrap();
    let after = chorus_server::access::identity::load(&w.c, &account, NOW + 100_001).unwrap();
    assert_eq!(before.config.time_rules, after.config.time_rules);
}

#[test]
fn conditions_reject_foreign_member_group_and_front_ids() {
    let mut w = World::new();
    let a = w.account("system", "r2ba");
    let b = w.account("system", "r2bb");
    let member = w.member(&b, "Other");
    let group = w.group(&b, "Other group", "group");
    let layer = w.id();
    w.op(&b, "front.layer", &format!("account:{b}"), &b, json!({"layer_id":layer,"name":"Quiet","level":4}));
    let front = w.id();
    w.define(&b, &front, json!({"name":"Quiet front"}));
    for (i, condition) in [
        json!({"present":{"who":{"member":member}}}),
        json!({"not":{"present":{"who":{"group":group}}}}),
        json!({"present":{"who":"anyone","front":b}}),
        json!({"present":{"who":"anyone","front":front}}),
        json!({"present":{"who":"anyone","layers":[layer]}}),
    ]
    .into_iter()
    .enumerate()
    {
        let o = candidate(&mut w, &a, 200_000 + i as u64, "relationship.set", json!({"condition":condition}));
        let ack = submit(&w, &a, o);
        assert!(ack.error.is_some(), "foreign condition id is refused, including under not");
    }
}

/// F4: a client-chosen named-front id may equal another account's account id. The author's own
/// front wins over the other account's Body, while a front only another account owns stays
/// foreign (matching the access reference evaluator).
#[test]
fn own_front_id_colliding_with_another_account_id_wins_but_foreign_body_stays_refused() {
    let mut w = World::new();
    let a = w.account("system", "r2bowna");
    let b = w.account("system", "r2bownb");
    let row_candidate = |w: &mut World, account: &str, n: u64, condition: Value| {
        let entity = w.id();
        let mut o = candidate(w, account, n, "relationship.set", json!({"condition":condition}));
        o.entity_id = Some(entity);
        o
    };
    // Before A defines its own front, naming B's Body id is another account's named_front.
    let foreign = row_candidate(&mut w, &a, 300_000, json!({"present":{"who":"anyone","front":b}}));
    assert!(submit(&w, &a, foreign).error.is_some(), "another account's Body stays foreign");
    // A defines a named front whose client-chosen UUID equals B's account id.
    w.define(&a, &b, json!({"name":"Borrowed"}));
    let own = row_candidate(&mut w, &a, 300_001, json!({"present":{"who":"anyone","front":b}}));
    assert!(submit(&w, &a, own).error.is_none(), "the author's own named front id wins over another account's Body id");
    // A's own Body id still passes.
    let body = row_candidate(&mut w, &a, 300_002, json!({"present":{"who":"anyone","front":a}}));
    assert!(submit(&w, &a, body).error.is_none());
    // B's own front id equal to A's account id likewise wins for B.
    w.define(&b, &a, json!({"name":"Borrowed by B"}));
    let own_b = row_candidate(&mut w, &b, 300_003, json!({"present":{"who":"anyone","front":a}}));
    assert!(submit(&w, &b, own_b).error.is_none());
    // A front only B owns remains refused for A.
    let only_b = w.id();
    w.define(&b, &only_b, json!({"name":"B only"}));
    let refused = row_candidate(&mut w, &a, 300_004, json!({"present":{"who":"anyone","front":only_b}}));
    assert!(submit(&w, &a, refused).error.is_some(), "another account's named front stays refused");
}

#[test]
fn time_rules_migration_replays_on_a_rewound_schema() {
    let mut c = chorus_server::db::open_memory().unwrap();
    let migrations = chorus_server::db::MIGRATIONS;
    let index = migrations.iter().position(|(name, _)| *name == "0045_time_rules").unwrap();
    for &(name, sql) in &migrations[..index] {
        chorus_server::db::apply_bare(&c, name, sql).unwrap();
    }
    c.execute_batch(migrations[index].1).unwrap();
    chorus_server::db::set_meta(&c, "schema_version", &index.to_string()).unwrap();
    chorus_server::db::set_meta(&c, "last_migration", migrations[index - 1].0).unwrap();
    assert_eq!(chorus_server::db::migrate(&mut c).unwrap(), migrations.len() - index);
    let columns: i64 = c
        .query_row("SELECT count(*) FROM pragma_table_info('system') WHERE name='time_rules'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(columns, 1, "the existing column survives an atomic migration replay");
}

/// Push one op from `account`'s `"phone"` device stating `caps` (the `ingest::accept` path every
/// sync push takes), stamped with the op version a client would use for `payload`.
fn push_as(
    w: &mut World,
    account: &str,
    caps: &[&str],
    kind: &str,
    entity: &str,
    payload: Value,
) -> Result<Op, (String, String)> {
    let at = w.at();
    let n = (at / 1000 % 0xffff) as u32;
    let o = Op {
        id: chorus_core::id::new_id(at as u64, [(n % 251) as u8; 10]),
        kind: kind.into(),
        v: chorus_core::op::patch_version(kind, &payload),
        scope: format!("account:{account}"),
        entity_id: Some(entity.into()),
        hlc: Hlc::new(at as u64, 0, n),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: chorus_core::time::TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    };
    let s = ingest::Session {
        caps: caps.iter().map(|c| (*c).to_string()).collect(),
        account_id: account.into(),
        device_id: "phone".into(),
        sample: chorus_core::time::ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
    };
    let (r, new) = ingest::accept(&w.c, &s, o, at, false).unwrap();
    match (r.error, new) {
        (None, Some(new)) => Ok(new.op),
        (Some(e), _) => Err((e.code, e.message)),
        (None, None) => Err(("duplicate".into(), String::new())),
    }
}

fn peer_end(member: &str) -> Value {
    json!({"role": "peer", "kind": "member", "id": member})
}

/// A non-Contains v2 relation type with `see` on both directions, owned by `account`.
fn allies_type(w: &mut World, account: &str, scope: &str) -> String {
    let ty = w.id();
    w.push(account, "reltype.set", scope, &ty, json!({"name": "Allies", "is_symmetric": true})).unwrap();
    w.push(account, "reltype.set", scope, &ty, json!({"see": "both"})).unwrap();
    ty
}

/// Compare one account's SQL-loaded identity config and resolve against `device_config` and the
/// independent access reference, and check its expected live/inactive relation rows and conditions.
fn check_condition_account(
    w: &World,
    account: &str,
    at: i64,
    live: &[&str],
    inactive: &[&str],
    conditions: &[(&str, Option<Value>)],
    stage: &str,
) {
    use chorus_core::identity::{Config, Moment, device_config, expand::row_views, resolve};
    let loaded = chorus_server::access::identity::load(&w.c, account, at).unwrap();
    let scope = format!("account:{account}");
    let ops = chorus_server::oplog::scope_after(&w.c, &scope, 0, 100_000).unwrap();
    let projection = chorus_core::model::project(ops.iter()).canonical();
    let device = device_config(&projection, account);
    let mut facts = chorus_core::access::reference::Facts::default();
    facts.accounts.insert(
        account.to_string(),
        chorus_core::access::reference::AccountRecord {
            id: account.to_string(),
            kind: "system".into(),
            exists: true,
            ..chorus_core::access::reference::AccountRecord::default()
        },
    );
    let reference = chorus_core::access::reference::World::from_log(&ops, &facts);
    let reference_cfg = reference.identity_configs.get(account).expect("the reference builds this account's config");
    assert_eq!(loaded.config.types, device.types, "{stage}: {account}: SQL loader types match device_config");
    assert_eq!(
        loaded.config.relations, device.relations,
        "{stage}: {account}: SQL loader relations match device_config"
    );
    assert_eq!(
        loaded.config.relations, reference_cfg.relations,
        "{stage}: {account}: SQL loader relations match the reference"
    );
    let condition_of = |cfg: &Config, id: &str| {
        cfg.relations.iter().find(|r| r.id == id).expect("the relation row loads").condition.clone()
    };
    for (id, expected) in conditions {
        assert_eq!(
            condition_of(&loaded.config, id).as_ref(),
            expected.as_ref(),
            "{stage}: {account}: condition decoder on {id}"
        );
    }
    let ids: std::collections::BTreeSet<&str> = loaded.config.relations.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids.len(), live.len() + inactive.len(), "{stage}: {account}: only this account's rows load");
    let (rows, _) = row_views(&loaded.config, at);
    let live_rows: std::collections::BTreeSet<&str> = rows.iter().map(|r| r.id.as_str()).collect();
    let server_res = resolve(&loaded.config, &Moment { at, presence: &loaded.presence, reader: None });
    let device_res = resolve(&device, &Moment { at, presence: &loaded.presence, reader: None });
    let reference_res = resolve(reference_cfg, &Moment { at, presence: &loaded.presence, reader: None });
    assert_eq!(
        server_res.counted.value(),
        device_res.counted.value(),
        "{stage}: {account}: resolve matches device_config"
    );
    assert_eq!(
        server_res.counted.value(),
        reference_res.counted.value(),
        "{stage}: {account}: resolve matches the reference"
    );
    let edge_rows: std::collections::BTreeSet<&str> =
        server_res.counted.value().edges.values().flatten().map(|e| e.relation.as_str()).collect();
    for id in live {
        let id = *id;
        assert!(ids.contains(id), "{stage}: {account}: {id} loads");
        assert!(live_rows.contains(id), "{stage}: {account}: {id} is active");
        assert!(edge_rows.contains(id), "{stage}: {account}: {id} gives an edge");
    }
    for id in inactive {
        let id = *id;
        assert!(ids.contains(id), "{stage}: {account}: {id} loads");
        assert!(!live_rows.contains(id), "{stage}: {account}: {id} is inactive");
        assert!(!edge_rows.contains(id), "{stage}: {account}: {id} gives no edge");
    }
}

/// R2b/R2a2 combined regression: a top-level boolean `condition` is stored in SQLite as JSON text
/// and must decode to the same `Value::Bool` the device projection holds, live and after rebuild.
/// Also covers an object condition (`{"all":[true]}`), a `condition: null` clear, and account
/// isolation, comparing the SQL loader + resolve with `device_config` and the reference evaluator.
#[test]
fn condition_sql_loader_matches_device_and_reference_for_bool_object_and_null_clear() {
    let mut w = World::new();
    w.enable_release_caps();
    let a = w.account("system", "conda");
    let b = w.account("system", "condb");
    let scope_a = format!("account:{a}");
    let scope_b = format!("account:{b}");
    let (t1, t2) = (w.member(&a, "A1"), w.member(&a, "A2"));
    let (f1, f2) = (w.member(&a, "Af1"), w.member(&a, "Af2"));
    let (o1, o2) = (w.member(&a, "Ao1"), w.member(&a, "Ao2"));
    let (c1, c2) = (w.member(&a, "Ac1"), w.member(&a, "Ac2"));
    let (bt1, bt2) = (w.member(&b, "B1"), w.member(&b, "B2"));
    let ty_a = allies_type(&mut w, &a, &scope_a);
    let ty_b = allies_type(&mut w, &b, &scope_b);

    let row_true = w.id();
    w.push(
        &a,
        "relationship.set",
        &scope_a,
        &row_true,
        json!({"form": "v2", "type_id": ty_a, "ends": [peer_end(&t1), peer_end(&t2)], "condition": true}),
    )
    .unwrap();
    let row_false = w.id();
    w.push(
        &a,
        "relationship.set",
        &scope_a,
        &row_false,
        json!({"form": "v2", "type_id": ty_a, "ends": [peer_end(&f1), peer_end(&f2)], "condition": false}),
    )
    .unwrap();
    let row_obj = w.id();
    w.push(
        &a,
        "relationship.set",
        &scope_a,
        &row_obj,
        json!({"form": "v2", "type_id": ty_a, "ends": [peer_end(&o1), peer_end(&o2)], "condition": {"all": [true]}}),
    )
    .unwrap();
    let row_cleared = w.id();
    w.push(
        &a,
        "relationship.set",
        &scope_a,
        &row_cleared,
        json!({"form": "v2", "type_id": ty_a, "ends": [peer_end(&c1), peer_end(&c2)], "condition": false}),
    )
    .unwrap();
    w.push(&a, "relationship.set", &scope_a, &row_cleared, json!({"condition": null})).unwrap();
    let row_b_true = w.id();
    w.push(
        &b,
        "relationship.set",
        &scope_b,
        &row_b_true,
        json!({"form": "v2", "type_id": ty_b, "ends": [peer_end(&bt1), peer_end(&bt2)], "condition": true}),
    )
    .unwrap();

    let at = w.at();
    let conditions_a = [
        (row_true.as_str(), Some(Value::Bool(true))),
        (row_false.as_str(), Some(Value::Bool(false))),
        (row_obj.as_str(), Some(json!({"all": [true]}))),
        (row_cleared.as_str(), None),
    ];
    let conditions_b = [(row_b_true.as_str(), Some(Value::Bool(true)))];
    let live_a: &[&str] = &[row_true.as_str(), row_obj.as_str(), row_cleared.as_str()];
    let inactive_a: &[&str] = &[row_false.as_str()];
    let live_b: &[&str] = &[row_b_true.as_str()];
    let inactive_b: &[&str] = &[];
    check_condition_account(&w, &a, at, live_a, inactive_a, &conditions_a, "live");
    check_condition_account(&w, &b, at, live_b, inactive_b, &conditions_b, "live");
    project::rebuild(&mut w.c).unwrap();
    check_condition_account(&w, &a, at, live_a, inactive_a, &conditions_a, "rebuilt");
    check_condition_account(&w, &b, at, live_b, inactive_b, &conditions_b, "rebuilt");
}

/// A malformed stored `condition: 1` (the old SQL encoding of a boolean) must stay JSON number 1,
/// fail `condition::valid`, and leave the relation inactive on both the SQL loader and a device
/// projection: the decoder must never coerce integer 1 into boolean true.
#[test]
fn malformed_condition_number_one_stays_invalid_on_server_and_device() {
    let mut w = World::new();
    w.enable_release_caps();
    let a = w.account("system", "condnum");
    let scope = format!("account:{a}");
    let (m1, m2) = (w.member(&a, "M1"), w.member(&a, "M2"));
    let ty = allies_type(&mut w, &a, &scope);
    let row = w.id();
    w.push(
        &a,
        "relationship.set",
        &scope,
        &row,
        json!({"form": "v2", "type_id": ty, "ends": [peer_end(&m1), peer_end(&m2)]}),
    )
    .unwrap();
    let at = w.at();
    w.c.execute("UPDATE relationship SET condition = '1' WHERE id = ?1", [row.as_str()]).unwrap();
    let loaded = chorus_server::access::identity::load(&w.c, &a, at).unwrap();
    let stored = loaded.config.relations.iter().find(|r| r.id == row).expect("the row loads");
    assert_eq!(stored.condition, Some(json!(1)), "numeric 1 stays a JSON number, not a boolean");
    assert!(!chorus_core::identity::condition::valid(&json!(1)));
    let (rows, _) = chorus_core::identity::expand::row_views(&loaded.config, at);
    assert!(!rows.iter().any(|r| r.id == row), "numeric 1 is invalid: the row stays inactive on the server");
    let ops = chorus_server::oplog::scope_after(&w.c, &scope, 0, 100_000).unwrap();
    let mut projection = chorus_core::model::project(ops.iter()).canonical();
    projection["rows"]["relationship"][row.as_str()]["fields"]["condition"] = json!(1);
    let device = chorus_core::identity::device_config(&projection, &a);
    let drow = device.relations.iter().find(|r| r.id == row).expect("the row loads on the device");
    assert_eq!(drow.condition, Some(json!(1)));
    let (drows, _) = chorus_core::identity::expand::row_views(&device, at);
    assert!(!drows.iter().any(|r| r.id == row), "numeric 1 is invalid: the row stays inactive on the device");
}

/// R2a2 live activation (D-536): a v2 `system.set` `time_rules` push on a fresh account whose
/// device does not state `ident4` is accepted, immediately grows `account.needs` with `ident4`,
/// and refuses that same stale device on its next push without reconnecting/restarting. A device
/// stating `ident4` still writes; another account keeps its empty needs and old-device writes; a
/// rebuild re-derives the need and the release backfill never adds a duplicate.
#[test]
fn live_system_set_schedule_requires_ident4_without_restart_and_isolates_accounts() {
    use chorus_core::sync::{CAP_IDENT2, CAP_IDENT4, CAP_SEAL1, UPGRADE_LEVEL_TEXT};
    use chorus_server::accounts::{self, Gate};

    let mut w = World::new();
    let a = w.account("system", "livegatea");
    let b = w.account("system", "livegateb");
    let member_a = w.member(&a, "A");
    let member_b = w.member(&b, "B");
    let old = [CAP_SEAL1, CAP_IDENT2];
    let current = [CAP_SEAL1, CAP_IDENT2, CAP_IDENT4];
    let old_caps: Vec<String> = old.iter().map(|c| (*c).to_string()).collect();
    assert!(accounts::needs(&w.c, &a).unwrap().is_empty());
    assert!(accounts::needs(&w.c, &b).unwrap().is_empty());
    assert_eq!(accounts::gate_of(&w.c, &a, &old_caps).unwrap(), Gate::Met);
    let schedule = json!({"version": 1, "tz": "Asia/Manila", "transitions": [[0, 480]], "covered_until": NOW + 40_000_000_000_i64});
    push_as(&mut w, &a, &old, "system.set", &a, json!({"timezone": "Asia/Manila"}))
        .expect("a fresh account accepts its timezone");
    assert!(accounts::needs(&w.c, &a).unwrap().is_empty(), "a zone alone needs no ident4");
    push_as(&mut w, &a, &old, "system.set", &a, json!({"time_rules": schedule}))
        .expect("a fresh account accepts the v2 schedule");
    assert_eq!(accounts::needs(&w.c, &a).unwrap(), vec![CAP_IDENT4.to_string()]);
    assert_eq!(accounts::gate_of(&w.c, &a, &old_caps).unwrap(), Gate::Level);
    let refused = push_as(&mut w, &a, &old, "member.set", &member_a, json!({"name": "A2"}))
        .expect_err("the stale device is refused on its next push without reconnecting");
    assert_eq!(refused, ("upgrade_required".to_string(), UPGRADE_LEVEL_TEXT.to_string()));
    push_as(&mut w, &a, &current, "member.set", &member_a, json!({"name": "A3"})).expect("the updated device writes");
    assert!(accounts::needs(&w.c, &b).unwrap().is_empty());
    assert_eq!(accounts::gate_of(&w.c, &b, &old_caps).unwrap(), Gate::Met);
    push_as(&mut w, &b, &old, "member.set", &member_b, json!({"name": "B2"}))
        .expect("another account's old device is unaffected");
    let at = w.at();
    let loaded_a = chorus_server::access::identity::load(&w.c, &a, at).unwrap();
    assert_eq!(loaded_a.config.time_rules.tz, "Asia/Manila");
    let loaded_b = chorus_server::access::identity::load(&w.c, &b, at).unwrap();
    assert!(loaded_b.config.time_rules.transitions.is_empty(), "the schedule belongs to account A only");
    project::rebuild(&mut w.c).unwrap();
    assert_eq!(accounts::needs(&w.c, &a).unwrap(), vec![CAP_IDENT4.to_string()]);
    assert!(accounts::needs(&w.c, &b).unwrap().is_empty());
    assert!(accounts::ensure_release_needs(&w.c).unwrap(), "a fresh database records the release's needs");
    assert_eq!(accounts::needs(&w.c, &a).unwrap(), vec![CAP_IDENT4.to_string()]);
    assert!(accounts::needs(&w.c, &b).unwrap().is_empty());
    assert!(!accounts::ensure_release_needs(&w.c).unwrap(), "and the same release is backfilled once");
}
