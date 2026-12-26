//! The op log table (docs/DATA_MODEL.md §2).

use chorus_core::op::Op;
use chorus_core::sync::Digest;
use chorus_core::time::TimeSource;
use rusqlite::{Connection, OptionalExtension, Row, params};

const COLS: &str = "seq, id, scope, kind, entity_id, payload, v, hlc, account_id, device_id, member_id, \
    occurred_at, device_at, tz_offset_min, mono, boot_id, time_source, seen_seq, received_at";

/// `server_meta` key holding the number of applied ops. It is maintained on every insert instead of
/// being counted per request: `SELECT count(*) FROM op WHERE status='applied'` scans the whole log
/// (14.7 s cold and 1.07 s warm at 2 M ops) and `/metrics` and `/admin/health` ran it per scrape.
pub const APPLIED_COUNT: &str = "op_applied_count";

/// Bring the maintained count in step with one inserted op, in the caller's transaction: a batch
/// that rolls back rolls the count back with it.
fn bump_applied(conn: &Connection, by: i64) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "INSERT INTO server_meta(key,value) VALUES(?1, CAST(?2 AS TEXT))
         ON CONFLICT(key) DO UPDATE SET value = CAST(CAST(server_meta.value AS INTEGER) + ?2 AS TEXT)",
    )?
    .execute(params![APPLIED_COUNT, by])?;
    Ok(())
}

/// The maintained number of applied ops. If the key is missing (a database written before this
/// existed, or a test fixture) it is counted once and stored when this connection may write.
pub fn applied_count(conn: &Connection) -> anyhow::Result<i64> {
    if let Some(value) = crate::db::meta(conn, APPLIED_COUNT)? {
        return Ok(value.parse().unwrap_or(0));
    }
    let count: i64 = conn.query_row("SELECT count(*) FROM op WHERE status='applied'", [], |r| r.get(0))?;
    let readonly = conn.is_readonly("main")? || conn.pragma_query_value(None, "query_only", |r| r.get::<_, bool>(0))?;
    if !readonly {
        crate::db::set_meta(conn, APPLIED_COUNT, &count.to_string())?;
    }
    Ok(count)
}

/// Fill the count once, at startup, from the real one, so the first `/metrics` after an upgrade does
/// not pay for the scan. It is a no-op once the key exists (it is then maintained by [`insert`]).
pub fn init_applied_count(conn: &Connection) -> anyhow::Result<()> {
    if crate::db::meta(conn, APPLIED_COUNT)?.is_some() {
        return Ok(());
    }
    applied_count(conn)?;
    Ok(())
}

fn from_row(r: &Row) -> rusqlite::Result<Op> {
    let (mut o, payload) = from_row_raw(r)?;
    o.payload = parse_payload(&payload);
    Ok(o)
}

/// An op's payload as stored (checked JSON when it was written).
pub fn parse_payload(payload: &str) -> serde_json::Value {
    serde_json::from_str(payload).unwrap_or_default()
}

/// [`from_row`] with the payload left as text (`Value::Null` in the op), for a caller that parses
/// it elsewhere: a rebuild does that on its worker threads (R26).
fn from_row_raw(r: &Row) -> rusqlite::Result<(Op, String)> {
    let payload: String = r.get(5)?;
    let hlc: String = r.get(7)?;
    let ts: String = r.get(16)?;
    let o = Op {
        seq: Some(r.get(0)?),
        id: r.get(1)?,
        scope: r.get(2)?,
        kind: r.get(3)?,
        entity_id: r.get(4)?,
        payload: serde_json::Value::Null,
        v: r.get(6)?,
        hlc: hlc.parse().unwrap_or_default(),
        account_id: Some(r.get(8)?),
        device_id: Some(r.get(9)?),
        member_id: r.get(10)?,
        occurred_at: Some(r.get(11)?),
        device_at: r.get(12)?,
        tz_offset_min: r.get(13)?,
        mono: r.get(14)?,
        boot_id: r.get(15)?,
        time_source: if ts == "user" { TimeSource::User } else { TimeSource::Auto },
        seen_seq: r.get(17)?,
        received_at: Some(r.get(18)?),
        unit: Vec::new(),
    };
    Ok((o, payload))
}

/// Insert a fully stamped op; returns its new seq.
pub fn insert(conn: &Connection, o: &Op, time_suspect: bool, restored: bool) -> anyhow::Result<i64> {
    insert_with_unproven(conn, o, time_suspect, restored, restored)
}

/// Insert a fully stamped op with explicit `restored` (SYNC §7.3 stamp preservation) and
/// `unproven` (I2a2a D-544 provenance) flags; returns its new seq.
pub fn insert_with_unproven(
    conn: &Connection,
    o: &Op,
    time_suspect: bool,
    restored: bool,
    unproven: bool,
) -> anyhow::Result<i64> {
    // A held change's tombstone replaces the row it was (IDENTITY §8.7): nobody brings one, but for a change that
    // the server's own record names, and of that nothing else is stored (`purge::on_record`).
    let tombstone = chorus_core::op::is_held_erased(&o.payload);
    let deleted = crate::purge::deleted_on_record(conn, &o.scope, &o.id)?;
    anyhow::ensure!(!tombstone || deleted, "op {} is a held change's tombstone", o.id);
    anyhow::ensure!(tombstone || !deleted, "op {} was deleted for good", o.id);
    let payload = serde_json::to_string(&o.payload)?;
    let hlc = o.hlc.to_string();
    let ts = if o.time_source == TimeSource::User { "user" } else { "auto" };
    if unproven {
        conn.prepare_cached(
            "INSERT INTO op (id, scope, kind, entity_id, payload, v, hlc, account_id, device_id, member_id,
                occurred_at, device_at, tz_offset_min, mono, boot_id, time_source, time_suspect, seen_seq,
                received_at, restored, unproven)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, 1)",
        )?
        .execute(params![
            o.id,
            o.scope,
            o.kind,
            o.entity_id,
            payload,
            o.v,
            hlc,
            o.account_id,
            o.device_id,
            o.member_id,
            o.occurred_at,
            o.device_at,
            o.tz_offset_min,
            o.mono,
            o.boot_id,
            ts,
            time_suspect,
            o.seen_seq,
            o.received_at,
            restored,
        ])?;
    } else {
        // `op.unproven` defaults to 0 on 0049+; omitting it when false also keeps pre-0049
        // schema migration upgrade tests inserting into `op` working unchanged.
        conn.prepare_cached(
            "INSERT INTO op (id, scope, kind, entity_id, payload, v, hlc, account_id, device_id, member_id,
                occurred_at, device_at, tz_offset_min, mono, boot_id, time_source, time_suspect, seen_seq,
                received_at, restored)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
        )?
        .execute(params![
            o.id,
            o.scope,
            o.kind,
            o.entity_id,
            payload,
            o.v,
            hlc,
            o.account_id,
            o.device_id,
            o.member_id,
            o.occurred_at,
            o.device_at,
            o.tz_offset_min,
            o.mono,
            o.boot_id,
            ts,
            time_suspect,
            o.seen_seq,
            o.received_at,
            restored,
        ])?;
    }
    let seq = conn.last_insert_rowid();
    // A `status` of 'applied' is the column's default; the maintained count moves with the row, in
    // the same transaction.
    bump_applied(conn, 1)?;
    Ok(seq)
}

pub fn by_id(conn: &Connection, id: &str) -> anyhow::Result<Option<Op>> {
    Ok(conn.prepare_cached(&format!("SELECT {COLS} FROM op WHERE id = ?1"))?.query_row([id], from_row).optional()?)
}

/// Ops of a scope after `after`, oldest first.
pub fn scope_after(conn: &Connection, scope: &str, after: i64, limit: usize) -> anyhow::Result<Vec<Op>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT {COLS} FROM op WHERE scope = ?1 AND seq > ?2 AND status = 'applied' ORDER BY seq LIMIT ?3"
    ))?;
    let rows = st.query_map(params![scope, after, limit as i64], from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Bulk-sync page bounded by rows and payload bytes. Permit one oversized op so pagination
/// always advances; do not decode the next payload merely to discover that the page is full.
pub(crate) fn scope_page(
    conn: &Connection,
    scope: &str,
    after: i64,
    limit: usize,
    bytes: usize,
) -> anyhow::Result<Vec<Op>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT {COLS} FROM op WHERE scope=?1 AND seq>?2 AND status='applied' ORDER BY seq LIMIT ?3"
    ))?;
    let mut rows = st.query(params![scope, after, limit as i64])?;
    let mut page = Vec::new();
    let mut used = 0;
    while let Some(row) = rows.next()? {
        let size = row.get_ref(5)?.as_str()?.len().saturating_add(1024);
        if !page.is_empty() && used + size > bytes {
            break;
        }
        page.push(from_row(row)?);
        used += size;
    }
    Ok(page)
}

/// Applied ops of every scope after `after`, in seq order (for rebuilds).
pub fn applied_after(conn: &Connection, after: i64, limit: usize) -> anyhow::Result<Vec<Op>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT {COLS} FROM op WHERE seq > ?1 AND status = 'applied' ORDER BY seq LIMIT ?2"
    ))?;
    let rows = st.query_map(params![after, limit as i64], from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// [`applied_after`], each payload still text ([`from_row_raw`]).
pub fn applied_after_raw(conn: &Connection, after: i64, limit: usize) -> anyhow::Result<Vec<(Op, String)>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT {COLS} FROM op WHERE seq > ?1 AND status = 'applied' ORDER BY seq LIMIT ?2"
    ))?;
    let rows = st.query_map(params![after, limit as i64], from_row_raw)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Applied ops of every account scope after `after`, in seq order (the release backfill's
/// catch-up window: what an older build wrote while it ran on this database, M2).
pub fn account_ops_after(conn: &Connection, after: i64) -> anyhow::Result<Vec<Op>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT {COLS} FROM op WHERE seq > ?1 AND status = 'applied' AND scope LIKE 'account:%' ORDER BY seq"
    ))?;
    let rows = st.query_map([after], from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn for_entity(conn: &Connection, entity_id: &str) -> anyhow::Result<Vec<Op>> {
    let mut st = conn.prepare_cached(&format!("SELECT {COLS} FROM op WHERE entity_id = ?1 AND status = 'applied'"))?;
    let rows = st.query_map([entity_id], from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// [`for_entity`], only ops of these kinds (e.g. a reaction's adds and removes, not the message's
/// own ops). Kinds are catalogue names, so they're written into the SQL as they are.
pub fn for_entity_of_kinds(conn: &Connection, entity_id: &str, kinds: &[&str]) -> anyhow::Result<Vec<Op>> {
    let list: Vec<String> = kinds.iter().map(|k| format!("'{k}'")).collect();
    let mut st = conn.prepare_cached(&format!(
        "SELECT {COLS} FROM op WHERE entity_id = ?1 AND status = 'applied' AND kind IN ({})",
        list.join(", ")
    ))?;
    let rows = st.query_map([entity_id], from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn for_scope_kinds(conn: &Connection, scope: &str, kind_prefix: &str) -> anyhow::Result<Vec<Op>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT {COLS} FROM op WHERE scope = ?1 AND kind LIKE ?2 AND status = 'applied' ORDER BY seq"
    ))?;
    let rows = st.query_map(params![scope, format!("{kind_prefix}%")], from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Narrow indexed candidates for a review card; a rebuild must see only its replayed prefix.
pub(crate) fn review_choices(conn: &Connection, account: &str, review: &str, upto: i64) -> anyhow::Result<Vec<Op>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT {COLS} FROM op WHERE scope=?1 AND kind='front.review_resolve' AND status='applied'
         AND json_extract(payload,'$.review_id')=?2 AND seq<=?3"
    ))?;
    let rows = st.query_map(params![format!("account:{account}"), review, upto], from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn max_seq(conn: &Connection, scope: &str) -> anyhow::Result<i64> {
    Ok(conn.query_row("SELECT coalesce(max(seq), 0) FROM op WHERE scope = ?1", [scope], |r| r.get(0))?)
}

/// Digest of a scope (SYNC.md §6.4). Computed on demand; cache per scope if it shows up in
/// profiles (it's O(ops in scope)).
pub fn digest(conn: &Connection, scope: &str) -> anyhow::Result<Digest> {
    let started = std::time::Instant::now();
    let digest = digest_of(conn, scope);
    crate::metrics::get().digest_plain.since(started);
    digest
}

fn digest_of(conn: &Connection, scope: &str) -> anyhow::Result<Digest> {
    let mut st = conn.prepare_cached("SELECT id FROM op WHERE scope = ?1 AND status = 'applied'")?;
    let mut d = Digest::default();
    let mut rows = st.query([scope])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        d.add(&id);
    }
    Ok(d)
}

pub fn count(conn: &Connection) -> anyhow::Result<i64> {
    Ok(conn.query_row("SELECT count(*) FROM op", [], |r| r.get(0))?)
}
