//! D-488 Phase 1 parity with the real SQLite op log. No server path reads or writes evidence.

use chorus_core::op::Op;
use chorus_core::server_auth::{self, EvidenceV1, FormatError};
use chorus_server::{db, oplog};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::Value;

const FIXTURES: &str = include_str!("../../../../fixtures/server_auth/bytes/v1.json");

#[derive(Deserialize)]
struct Fixture {
    name: String,
    instance_id: String,
    server_auth: Value,
    op_json: String,
}

// Phase 4 owns the production strict row reader. These tests exercise the actual SQL
// TEXT for stamps and payload and reload the other stable fields through the existing reader.
fn reload_strict(conn: &Connection, id: &str) -> anyhow::Result<(Op, Op)> {
    let legacy = oplog::by_id(conn, id)?.unwrap();
    let (payload, hlc, time_source): (String, String, String) =
        conn.query_row("SELECT payload, hlc, time_source FROM op WHERE id = ?1", [id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    let mut strict = legacy.clone();
    (strict.hlc, strict.time_source) = server_auth::parse_stored_clock(&hlc, &time_source)?;
    strict.payload = server_auth::parse_payload(&payload)?;
    Ok((legacy, strict))
}

#[test]
fn canonical_bytes_survive_sqlite_insert_and_reload() -> anyhow::Result<()> {
    let mut conn = Connection::open_in_memory()?;
    db::migrate(&mut conn)?;
    for f in serde_json::from_str::<Vec<Fixture>>(FIXTURES)? {
        let op = server_auth::parse_final_op(&f.op_json)?;
        let evidence = EvidenceV1::parse(&f.server_auth.to_string())?;
        let encode = |op: &Op| {
            server_auth::canonical_bytes(op, &f.instance_id, evidence.suite, evidence.purpose, evidence.key_id())
        };
        let seq = oplog::insert(&conn, &op, true, true)?;
        let (legacy, loaded) = reload_strict(&conn, &op.id)?;
        let expected = encode(&op)?;
        assert_eq!(loaded.seq, Some(seq));
        assert_eq!(encode(&loaded)?, expected, "{}", f.name);
        if f.name == "baseline" {
            assert_eq!(encode(&legacy)?, expected, "legacy payload and clock must match before attestation");
        }

        conn.execute(
            "UPDATE op SET seq = seq + 100, time_suspect = 0, restored = 0, status = 'superseded' WHERE id = ?1",
            [&op.id],
        )?;
        let (_, after) = reload_strict(&conn, &op.id)?;
        assert_eq!(after.seq, Some(seq + 100));
        assert_eq!(encode(&after)?, expected, "{}", f.name);

        conn.execute("UPDATE op SET received_at = received_at - 1 WHERE id = ?1", [&op.id])?;
        let (_, changed) = reload_strict(&conn, &op.id)?;
        assert_ne!(encode(&changed)?, expected, "a signed column must change the authenticated bytes");
    }
    Ok(())
}

#[test]
fn sqlite_valid_json_can_still_be_invalid_evidence_input() -> anyhow::Result<()> {
    let mut conn = Connection::open_in_memory()?;
    db::migrate(&mut conn)?;
    let fixtures: Vec<Fixture> = serde_json::from_str(FIXTURES)?;
    let op = server_auth::parse_final_op(&fixtures[0].op_json)?;
    let seq = oplog::insert(&conn, &op, false, false)?;
    let overflow = r#"{"opaque":18446744073709551616}"#;
    conn.execute("UPDATE op SET payload = ?1, hlc = 'broken' WHERE seq = ?2", params![overflow, seq])?;
    let (payload, hlc, time_source): (String, String, String) =
        conn.query_row("SELECT payload, hlc, time_source FROM op WHERE seq = ?1", [seq], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    assert!(matches!(server_auth::parse_payload(&payload), Err(FormatError::IntegerOutOfRange)));
    assert!(matches!(server_auth::parse_stored_clock(&hlc, &time_source), Err(FormatError::InvalidHlc)));
    Ok(())
}

#[test]
fn strict_reader_does_not_inherit_the_server_graphs_private_token() -> anyhow::Result<()> {
    let mut conn = Connection::open_in_memory()?;
    db::migrate(&mut conn)?;
    let fixtures: Vec<Fixture> = serde_json::from_str(FIXTURES)?;
    let op = server_auth::parse_final_op(&fixtures[1].op_json)?;
    let seq = oplog::insert(&conn, &op, false, false)?;
    let payload = r#"{"$serde_json::private::RawValue":"[7]"}"#;
    conn.execute("UPDATE op SET payload = ?1 WHERE seq = ?2", params![payload, seq])?;
    let (legacy, strict) = reload_strict(&conn, &op.id)?;
    assert_eq!(legacy.payload, serde_json::json!([7]), "the pre-existing server reader's semantics");
    assert_eq!(strict.payload["$serde_json::private::RawValue"], "[7]");
    let stored: String = conn.query_row("SELECT payload FROM op WHERE seq = ?1", [seq], |r| r.get(0))?;
    assert_eq!(stored, payload);
    Ok(())
}
