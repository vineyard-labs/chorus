//! Rebuildable per-(scope, account) digests. The reference implementation stays in visibility.
//!
//! Ordinary appends update every warmed account row in the projection's transaction. Anything
//! that may alter older visibility drops space rows before projecting, so a miss always refolds.
//! A pair keeps its full row plus up to [`WINDOWS_PER_PAIR`] D-075 cutoffs: a device that asks
//! for another one refolds it and stores it beside the rest, and a cutoff beyond the cap evicts
//! the pair's least recently used one. The full row is never evicted by a window row.
//! Space invalidation is deliberately conservative across scopes: attachments can be reused and
//! an offline reference can predate its target in another scope. Plain account/server rows survive.
use std::sync::atomic::Ordering::Relaxed;

use chorus_core::{op::Op, sync::Digest};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{metrics, oplog, visibility};

#[allow(dead_code)] // no caller since cache reads dropped at_seq; kept for the other readers
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(Digest, i64)> {
    Ok((Digest { count: r.get::<_, i64>(0)? as u64, xor: r.get(1)? }, r.get(2)?))
}

/// Read a usable row without filling a missing one (also usable on a read-only snapshot).
const FULL: i64 = i64::MIN;

/// How many D-075 cutoffs one pair keeps beside its full row (the full row does not count).
pub const WINDOWS_PER_PAIR: usize = 4;

pub fn cached(conn: &Connection, account: &str, scope: &str) -> anyhow::Result<Option<Digest>> {
    cached_in(conn, account, scope, FULL)
}

fn cached_in(conn: &Connection, account: &str, scope: &str, window: i64) -> anyhow::Result<Option<Digest>> {
    let entry = conn
        .prepare_cached(
            "SELECT op_count, xor FROM scope_digest WHERE scope=?1 AND account_id=?2 AND window_at=?3
             AND at_seq = (SELECT coalesce(max(seq), 0) FROM op WHERE scope = ?1)",
        )?
        .query_row(params![scope, account, window], |r| {
            Ok(Digest { count: r.get::<_, i64>(0)? as u64, xor: r.get(1)? })
        })
        .optional()?;
    Ok(entry)
}

/// Same wire digest as the reference. Each pair keeps its full row plus up to
/// [`WINDOWS_PER_PAIR`] window cutoffs: a new cutoff is refolded and stored beside the others,
/// and the least recently used one makes room for it. The full row is never evicted.
pub fn digest_in(conn: &Connection, account: &str, scope: &str, window: Option<i64>) -> anyhow::Result<Digest> {
    let cutoff = if scope.starts_with("space:") { window.unwrap_or(FULL) } else { FULL };
    if let Some(digest) = cached_in(conn, account, scope, cutoff)? {
        metrics::get().digests_cached.fetch_add(1, Relaxed);
        // A device just asked for this cutoff: it must outlive the pair's other windows.
        if cutoff != FULL {
            touch(conn, account, scope, cutoff)?;
        }
        return Ok(digest);
    }
    metrics::get().digests_recomputed.fetch_add(1, Relaxed);
    let readonly: bool =
        conn.is_readonly("main")? || conn.pragma_query_value(None, "query_only", |r| r.get::<_, bool>(0))?;
    if readonly {
        return visibility::visible_digest_in(conn, account, scope, window);
    }
    // The first fill may be at hello, outside a batch. Protect its whole refold and insertion
    // with a snapshot, including when the caller already owns an ingest transaction.
    conn.execute_batch("SAVEPOINT fill_scope_digest")?;
    let result = (|| {
        let digest = visibility::visible_digest_in(conn, account, scope, window)?;
        store(conn, account, scope, cutoff, &digest, oplog::max_seq(conn, scope)?)?;
        if cutoff != FULL {
            touch(conn, account, scope, cutoff)?;
            evict(conn, account, scope)?;
        }
        Ok(digest)
    })();
    if result.is_err() {
        conn.execute_batch("ROLLBACK TO fill_scope_digest")?;
    }
    conn.execute_batch("RELEASE fill_scope_digest")?;
    result
}

/// Seed a snapshot miss after the caller proves that the visibility version is unchanged and
/// folds the complete new tail. Existing rows are left alone; digest_in records use/LRU.
pub(crate) fn seed_snapshot(
    conn: &Connection,
    account: &str,
    scope: &str,
    window: Option<i64>,
    digest: &Digest,
    at: i64,
) -> anyhow::Result<()> {
    let cutoff = if scope.starts_with("space:") { window.unwrap_or(FULL) } else { FULL };
    if cached_in(conn, account, scope, cutoff)?.is_none() {
        store(conn, account, scope, cutoff, digest, at)?;
        if cutoff != FULL {
            touch(conn, account, scope, cutoff)?;
            evict(conn, account, scope)?;
        }
    }
    Ok(())
}

/// Mark one window row as used now. Recency is a per-pair counter (`used_at` = the pair's largest
/// value plus one), so no clock or global state decides which cutoff goes; a read-only snapshot
/// cannot record the use and simply leaves the order alone. The full row never needs one.
fn touch(conn: &Connection, account: &str, scope: &str, window: i64) -> anyhow::Result<()> {
    if conn.is_readonly("main")? || conn.pragma_query_value(None, "query_only", |r| r.get::<_, bool>(0))? {
        return Ok(());
    }
    conn.execute(
        "UPDATE scope_digest
            SET used_at = (SELECT coalesce(max(used_at), 0) + 1 FROM scope_digest
                            WHERE scope = ?1 AND account_id = ?2)
          WHERE scope = ?1 AND account_id = ?2 AND window_at = ?3",
        params![scope, account, window],
    )?;
    Ok(())
}

/// Keep the pair's full row and its [`WINDOWS_PER_PAIR`] most recently used cutoffs.
fn evict(conn: &Connection, account: &str, scope: &str) -> anyhow::Result<()> {
    let n = conn.execute(
        "DELETE FROM scope_digest
          WHERE scope = ?1 AND account_id = ?2 AND window_at <> ?3
            AND window_at NOT IN (SELECT window_at FROM scope_digest
                                   WHERE scope = ?1 AND account_id = ?2 AND window_at <> ?3
                                   ORDER BY used_at DESC, window_at DESC LIMIT ?4)",
        params![scope, account, FULL, i64::try_from(WINDOWS_PER_PAIR)?],
    )?;
    metrics::get().digests_dropped.fetch_add(n as u64, Relaxed);
    Ok(())
}

fn store(conn: &Connection, account: &str, scope: &str, window: i64, digest: &Digest, seq: i64) -> anyhow::Result<()> {
    conn.prepare_cached("INSERT INTO scope_digest(scope,account_id,window_at,op_count,xor,at_seq) VALUES (?1,?2,?3,?4,?5,?6)
        ON CONFLICT(scope,account_id,window_at) DO UPDATE SET op_count=excluded.op_count,xor=excluded.xor,at_seq=excluded.at_seq")?
        .execute(params![scope, account, window, i64::try_from(digest.count)?, digest.xor, seq])?;
    Ok(())
}

pub fn clear(conn: &Connection) -> anyhow::Result<()> {
    change_visibility_version(conn)?;
    let n = conn.execute("DELETE FROM scope_digest", [])?;
    metrics::get().digests_dropped.fetch_add(n as u64, Relaxed);
    Ok(())
}

/// A transactionally updated witness for snapshot catch-up. Ordinary appends do not move it.
/// Missing on older databases means zero; no log or projection migration is needed.
pub(crate) fn visibility_version(conn: &Connection) -> anyhow::Result<String> {
    Ok(crate::db::meta(conn, "digest_visibility_version")?.unwrap_or_else(|| "0".into()))
}

fn change_visibility_version(conn: &Connection) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO server_meta(key,value) VALUES ('digest_visibility_version','1')
        ON CONFLICT(key) DO UPDATE SET value=CAST(CAST(server_meta.value AS INTEGER)+1 AS TEXT)",
        [],
    )?;
    Ok(())
}

/// Whether `o` may change what earlier ops someone can see: exactly the kinds [`before_project`]
/// acts on, so fan-out can ask the same question (one list of such kinds, not two).
pub(crate) fn visibility_changing(conn: &Connection, o: &Op) -> anyhow::Result<bool> {
    if !o.scope.starts_with("space:") {
        return Ok(false);
    }
    if o.kind.starts_with("space.") || o.kind.starts_with("channel.") {
        return Ok(true);
    }
    if matches!(o.kind.as_str(), "message.send" | "message.forward") {
        // A completely new message without files cannot alter any old lookup. The indexed
        // checks include all scopes, out-of-order reactions/edits, and threads before parents.
        let id = o.entity().unwrap_or("");
        let seq = o.seq.unwrap_or(i64::MAX);
        return Ok(!o.payload.get("attachments").and_then(|v| v.as_array()).is_none_or(|v| v.is_empty())
            || conn
                .prepare_cached(
                    "SELECT
                EXISTS(SELECT 1 FROM op WHERE entity_id=?1 AND seq<?2)
                OR EXISTS(SELECT 1 FROM op WHERE json_extract(payload,'$.message_id')=?1 AND seq<?2)
                OR EXISTS(SELECT 1 FROM op WHERE json_extract(payload,'$.target_id')=?1 AND seq<?2)
                OR EXISTS(SELECT 1 FROM op WHERE json_extract(payload,'$.parent_message_id')=?1 AND seq<?2)
                OR EXISTS(SELECT 1 FROM channel WHERE parent_message_id=?1)",
                )?
                .query_row(params![id, seq], |r| r.get::<_, bool>(0))?);
    }
    Ok(o.kind.starts_with("message.")
        && !matches!(o.kind.as_str(), "message.pin" | "message.unpin" | "message.poll_tally"))
}

/// Called after insertion but BEFORE changing projections, in the same accept savepoint.
pub(crate) fn before_project(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    if !visibility_changing(conn, o)? {
        return Ok(());
    }
    // The invalidation predicate and deleted rows are unchanged. Record its occurrence
    // even when no cache is warm: a read snapshot may be computing the first row now.
    change_visibility_version(conn)?;
    let n = conn.execute("DELETE FROM scope_digest WHERE scope GLOB 'space:*'", [])?;
    metrics::get().digests_dropped.fetch_add(n as u64, Relaxed);
    Ok(())
}

/// After all projections for this op; hidden appends still advance the row's watermark.
pub(crate) fn after_project(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    let rows = conn
        .prepare_cached("SELECT account_id,op_count,xor,at_seq,window_at FROM scope_digest WHERE scope=?1")?
        .query_map([&o.scope], |r| {
            Ok((
                r.get::<_, String>(0)?,
                Digest { count: r.get::<_, i64>(1)? as u64, xor: r.get(2)? },
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if rows.is_empty() {
        return Ok(());
    }
    let Some(seq) = o.seq else {
        let n = conn.execute("DELETE FROM scope_digest WHERE scope=?1", [&o.scope])?;
        metrics::get().digests_dropped.fetch_add(n as u64, Relaxed);
        return Ok(());
    };
    let previous: i64 = conn
        .prepare_cached("SELECT coalesce(max(seq),0) FROM op WHERE scope=?1 AND seq<?2")?
        .query_row(params![o.scope, seq], |r| r.get(0))?;
    for (account, mut digest, at, window) in rows {
        if at != previous {
            let n = conn.execute(
                "DELETE FROM scope_digest WHERE scope=?1 AND account_id=?2 AND window_at=?3",
                params![o.scope, account, window],
            )?;
            metrics::get().digests_dropped.fetch_add(n as u64, Relaxed);
            continue;
        }
        if !chorus_core::sync::outside_window(o, (window != FULL).then_some(window))
            && visibility::op_visible_to(conn, &account, o)?
        {
            digest.add(&o.id);
        }
        store(conn, &account, &o.scope, window, &digest, seq)?;
    }
    Ok(())
}

/// Test/harness invariant: every usable stored row equals a full independent refold. Call from
/// one SQLite snapshot so a live writer cannot move the reference between the two reads.
pub fn verify(conn: &Connection) -> anyhow::Result<usize> {
    let rows = conn
        .prepare("SELECT scope,account_id,op_count,xor,at_seq,window_at FROM scope_digest")?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                Digest { count: r.get::<_, i64>(2)? as u64, xor: r.get(3)? },
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (scope, account, actual, at, window) in &rows {
        anyhow::ensure!(*at == oplog::max_seq(conn, scope)?, "stale digest row for {scope}/{account}");
        let full = visibility::visible_digest_in(conn, account, scope, (*window != FULL).then_some(*window))?;
        anyhow::ensure!(*actual == full, "cached digest differs for {scope}/{account}: {actual:?} != {full:?}");
    }
    Ok(rows.len())
}
