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

use crate::access::read::Reader;
use crate::{metrics, oplog};

#[allow(dead_code)] // no caller since cache reads dropped at_seq; kept for the other readers
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(Digest, i64)> {
    Ok((Digest { count: r.get::<_, i64>(0)? as u64, xor: r.get(1)? }, r.get(2)?))
}

/// Read a usable row without filling a missing one (also usable on a read-only snapshot).
const FULL: i64 = i64::MIN;

/// Visibility-predicate rule version stamped in `server_meta` (D3 r7 Group F / Astra 11, D-442).
/// Bump whenever sync visibility changes so persisted `scope_digest` rows computed under an older
/// rule are never served and are recomputed cleanly after upgrade:
/// - v1 (implicit / absent): original 1-hop visibility and payload-first message subject.
/// - v2: entity-first `chorus_core::op::message_subject` (Group A) and cycle-safe recursive
///   ancestor visibility/history/perms with no 32-hop cap (Group B).
/// - v3: unified bounded `ancestry.rs` walk enforcing D-442's 32-level nesting cap (depth > 32
///   and NULL `space_id` fail closed).
/// - v4: the rule is v3's, but rows of before may be wrong: an override that took `view` or `history` back
///   left them ([`permission_moves_visibility`]).
/// - v5: a guest's floor is their let-in, unless `history` on that channel lifts it (D-454).
///
/// Rollback note (D3 r7 Opus 8): because the rule stamp lives once in `server_meta` rather than
/// per row, downgrading to an older binary that still leaves `digest_rule_version` untouched and
/// then upgrading back to this binary without clearing `scope_digest` could observe rows written
/// by the older binary; operators rolling back across visibility-rule versions should run a
/// `scope_digest` clear (or `project::rebuild`) before serving traffic.
///
/// E2a's version gate (ENCRYPTION §9.1) changes no cached row's meaning, so it moved no version
/// (option B of E2a's plan): a reader below its account's gate (`crate::access::read::Reader::gated`) never
/// reads, stores, touches or extends a `scope_digest` row — its digest is always folded from the log
/// with the gate's filter — and every row stays a capable reader's. Measured against SPEC §9 in
/// docs/NOTES.md ("A gated device's hello").
pub const RULE_VERSION: &str = "5";
const RULE_VERSION_KEY: &str = "digest_rule_version";

/// How many D-075 cutoffs one pair keeps beside its full row (the full row does not count).
pub const WINDOWS_PER_PAIR: usize = 4;

pub fn cached(conn: &Connection, account: &str, scope: &str) -> anyhow::Result<Option<Digest>> {
    cached_in(conn, account, scope, FULL)
}

fn cached_in(conn: &Connection, account: &str, scope: &str, window: i64) -> anyhow::Result<Option<Digest>> {
    let entry = conn
        .prepare_cached(
            "SELECT op_count, xor FROM scope_digest WHERE scope=?1 AND account_id=?2 AND window_at=?3
             AND at_seq = (SELECT coalesce(max(seq), 0) FROM op WHERE scope = ?1)
             AND (SELECT value FROM server_meta WHERE key = 'digest_rule_version') = ?4",
        )?
        .query_row(params![scope, account, window, RULE_VERSION], |r| {
            Ok(Digest { count: r.get::<_, i64>(0)? as u64, xor: r.get(1)? })
        })
        .optional()?;
    Ok(entry)
}

/// A current row for this pair and cutoff, or `None`: never refolds and never fills. Kept for a
/// caller that must not refold under the writer (the catch-up handoff reads it outside the writer;
/// the fan-out's recheck still needs the truth, see `app/sync.rs`).
pub fn cached_now(
    conn: &Connection,
    account: &str,
    scope: &str,
    window: Option<i64>,
) -> anyhow::Result<Option<Digest>> {
    let cutoff = if scope.starts_with("space:") { window.unwrap_or(FULL) } else { FULL };
    cached_in(conn, account, scope, cutoff)
}

/// Same wire digest as the reference. Each pair keeps its full row plus up to
/// [`WINDOWS_PER_PAIR`] window cutoffs: a new cutoff is refolded and stored beside the others,
/// and the least recently used one makes room for it. The full row is never evicted.
pub fn digest_in(conn: &Connection, account: &str, scope: &str, window: Option<i64>) -> anyhow::Result<Digest> {
    digest_for(conn, Reader::capable(account), scope, window)
}

/// [`digest_in`] for this device's reader: a gated one (E2a) is folded from the log every time,
/// never cached (option B, [`RULE_VERSION`]).
pub fn digest_for(conn: &Connection, reader: Reader<'_>, scope: &str, window: Option<i64>) -> anyhow::Result<Digest> {
    if reader.gated {
        metrics::get().digests_recomputed.fetch_add(1, Relaxed);
        return crate::access::read::visible_digest_for(conn, reader, scope, window);
    }
    let account = reader.account;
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
        return crate::access::read::visible_digest_for(conn, reader, scope, window);
    }
    // The first fill may be at hello, outside a batch. Protect its whole refold and insertion
    // with a snapshot, including when the caller already owns an ingest transaction. Outside one,
    // `db::savepoint` takes the write lock before the refold reads (D-519).
    crate::db::savepoint(conn, "fill_scope_digest", || {
        let digest = crate::access::read::visible_digest_for(conn, reader, scope, window)?;
        store(conn, account, scope, cutoff, &digest, oplog::max_seq(conn, scope)?)?;
        if cutoff != FULL {
            touch(conn, account, scope, cutoff)?;
            evict(conn, account, scope)?;
        }
        Ok(digest)
    })
}

/// The digest at the scope's current end, with that end, for a caller that must not refold under
/// the writer (the catch-up handoff). A current row is returned as it is; a cold one is refolded in
/// `oplog`-sized pages. Both read the end and the digest from the same snapshot, so the pair is
/// consistent; the caller stores it with [`remember`] once it has proven the end is still current.
pub fn digest_at(conn: &Connection, account: &str, scope: &str, window: Option<i64>) -> anyhow::Result<(i64, Digest)> {
    digest_at_for(conn, Reader::capable(account), scope, window)
}

/// [`digest_at`] for this device's reader (a gated one is never served a row).
pub fn digest_at_for(
    conn: &Connection,
    reader: Reader<'_>,
    scope: &str,
    window: Option<i64>,
) -> anyhow::Result<(i64, Digest)> {
    let cutoff = if scope.starts_with("space:") { window.unwrap_or(FULL) } else { FULL };
    let seq = oplog::max_seq(conn, scope)?;
    let cached = if reader.gated { None } else { cached_in(conn, reader.account, scope, cutoff)? };
    match cached {
        Some(digest) => {
            metrics::get().digests_cached.fetch_add(1, Relaxed);
            Ok((seq, digest))
        }
        None => {
            metrics::get().digests_recomputed.fetch_add(1, Relaxed);
            Ok((seq, crate::access::read::visible_digest_for(conn, reader, scope, window)?))
        }
    }
}

/// Store a digest the caller computed itself at the scope's current end, when no current row is
/// there (the catch-up handoff: a cold digest refolded outside the writer). It never overwrites a
/// current row, so it cannot make a warm cache colder or staler.
pub fn remember(
    conn: &Connection,
    reader: Reader<'_>,
    scope: &str,
    window: Option<i64>,
    digest: Digest,
) -> anyhow::Result<()> {
    // a gated reader's digest is never a row (option B, [`RULE_VERSION`])
    if reader.gated {
        return Ok(());
    }
    let account = reader.account;
    let cutoff = if scope.starts_with("space:") { window.unwrap_or(FULL) } else { FULL };
    if cached_in(conn, account, scope, cutoff)?.is_some() {
        // This device asked for this cutoff: it must outlive the pair's other windows.
        if cutoff != FULL {
            touch(conn, account, scope, cutoff)?;
        }
        return Ok(());
    }
    if conn.is_readonly("main")? || conn.pragma_query_value(None, "query_only", |r| r.get::<_, bool>(0))? {
        return Ok(());
    }
    let seq = oplog::max_seq(conn, scope)?;
    store(conn, account, scope, cutoff, &digest, seq)?;
    if cutoff != FULL {
        touch(conn, account, scope, cutoff)?;
        evict(conn, account, scope)?;
    }
    Ok(())
}

/// Mark one window row as used now. Recency is a per-pair counter (`used_at` = the pair's largest/// value plus one), so no clock or global state decides which cutoff goes; a read-only snapshot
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

/// Drop any `scope_digest` rows computed under an older visibility rule and stamp [`RULE_VERSION`].
/// Safe and fast to call at startup and before any cache write: a no-op once stamped.
pub fn ensure_rule_version(conn: &Connection) -> anyhow::Result<bool> {
    if crate::db::meta(conn, RULE_VERSION_KEY)?.as_deref() == Some(RULE_VERSION) {
        return Ok(false);
    }
    change_visibility_version(conn)?;
    let n = conn.execute("DELETE FROM scope_digest", [])?;
    metrics::get().digests_dropped.fetch_add(n as u64, Relaxed);
    crate::db::set_meta(conn, RULE_VERSION_KEY, RULE_VERSION)?;
    Ok(true)
}

fn store(conn: &Connection, account: &str, scope: &str, window: i64, digest: &Digest, seq: i64) -> anyhow::Result<()> {
    ensure_rule_version(conn)?;
    conn.prepare_cached("INSERT INTO scope_digest(scope,account_id,window_at,op_count,xor,at_seq) VALUES (?1,?2,?3,?4,?5,?6)
        ON CONFLICT(scope,account_id,window_at) DO UPDATE SET op_count=excluded.op_count,xor=excluded.xor,at_seq=excluded.at_seq")?
        .execute(params![scope, account, window, i64::try_from(digest.count)?, digest.xor, seq])?;
    Ok(())
}

pub fn clear(conn: &Connection) -> anyhow::Result<()> {
    change_visibility_version(conn)?;
    let n = conn.execute("DELETE FROM scope_digest", [])?;
    metrics::get().digests_dropped.fetch_add(n as u64, Relaxed);
    crate::db::set_meta(conn, RULE_VERSION_KEY, RULE_VERSION)?;
    Ok(())
}

/// Forget what was folded of one scope. For a write that changes a stored op of it but not which ops anybody
/// may read there, so a catch-up under way goes on and other scopes keep their rows.
pub(crate) fn drop_scope(conn: &Connection, scope: &str) -> anyhow::Result<()> {
    let n = conn.execute("DELETE FROM scope_digest WHERE scope = ?1", [scope])?;
    metrics::get().digests_dropped.fetch_add(n as u64, Relaxed);
    Ok(())
}

/// A transactionally updated witness for snapshot catch-up. Ordinary appends do not move it.
/// Missing on older databases means zero; includes [`RULE_VERSION`] so upgrades invalidate
/// in-flight snapshot bases as well as persisted rows.
pub(crate) fn visibility_version(conn: &Connection) -> anyhow::Result<String> {
    let v = crate::db::meta(conn, "digest_visibility_version")?.unwrap_or_else(|| "0".into());
    Ok(format!("{RULE_VERSION}:{v}"))
}

fn change_visibility_version(conn: &Connection) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO server_meta(key,value) VALUES ('digest_visibility_version','1')
        ON CONFLICT(key) DO UPDATE SET value=CAST(CAST(server_meta.value AS INTEGER)+1 AS TEXT)",
        [],
    )?;
    Ok(())
}

/// Whether `o` may change which earlier ops someone can see (and so whether the witness moves and
/// rows are dropped). Three questions used to share one answer, with three different safe
/// defaults; they are separate now:
///
/// - [`scope_changing`]: may the op change which *scopes* an account holds (the fan-out index)?
/// - this one: may it change which earlier ops are *visible* (the witness and the drop)?
///
/// It is narrowed to the kinds that can actually move a predicate input — including through the
/// generic entity fold, which is why `space.set` stays (it refolds the space row, `roles` and all;
/// see NOTES "Order-independent projectors"). The no-effect kinds listed below were proven unable
/// to move any input, and each of them has a rule-table row saying why. Anything unrecognised in a
/// space or channel stays risky until someone proves otherwise.
pub(crate) fn visibility_changing(conn: &Connection, o: &Op) -> rusqlite::Result<bool> {
    if !o.scope.starts_with("space:") {
        // Account and server scopes are not read by a space predicate at all (follows, buckets,
        // blocks, prefs, profiles, read marks and posts change views and notifications).
        return Ok(false);
    }
    match o.kind.as_str() {
        // Predicate inputs, or rows a predicate reads, directly.
        "space.create" | "space.join" | "space.leave" | "space.set_role" | "space.set_roles" | "channel.create"
        | "space.delete" | "space.restore" => Ok(true),
        // A permission override moves a predicate only when it names the one it reads: `view` on a
        // channel, `history` on a space. `send`, `react`, `pin`, `invite` and `manage` are not
        // visibility inputs, so such an op neither moves the witness nor drops a row (D8 audit: the
        // load traffic's "deny pin to everyone" was refolding every member's digest every 5 s).
        "space.set_permission" | "channel.set_permission" => permission_moves_visibility(conn, o),
        // The full space fold: names/settings, but also `roles` (NOTES, projectors).
        "space.set" => Ok(true),
        // Proven unable to move a predicate input, even through its own projector or the fold.
        "space.set_sharing" | "channel.set" | "channel.archive" | "channel.unarchive" | "channel.delete"
        | "channel.restore" | "message.delete" | "message.restore" | "message.poll_close" | "message.pin"
        | "message.unpin" | "message.poll_tally" => Ok(false),
        // The tables these write are not read by any visibility predicate: a reaction, an ack and a
        // checklist tick travel with their message (`access::read` asks about the message, never
        // the new row), a read mark is the account's own and reaches nobody, and an attachment's
        // visibility is the message link that named it (`visible_attachment_sql` joins
        // `item_attachment` to `message`; the attachment row's own columns are not read). One op in
        // ten at 2 M ops is a read mark (D8): bumping the witness for it discarded catch-up
        // segments for nothing.
        "reaction.add" | "reaction.remove" | "read.mark" | "read.set" | "attachment.create" | "attachment.set"
        | "handover.ack" | "checklist.set" => Ok(false),
        "message.send" | "message.forward" => {
            // A completely new message without files cannot alter any old lookup. The indexed
            // checks include all scopes, out-of-order reactions/edits, and threads before parents.
            let id = o.entity().unwrap_or("");
            let seq = o.seq.unwrap_or(i64::MAX);
            Ok(!o.payload.get("attachments").and_then(|v| v.as_array()).is_none_or(|v| v.is_empty())
                || conn
                    .prepare_cached(
                        "SELECT
                    EXISTS(SELECT 1 FROM op WHERE entity_id=?1 AND seq<?2)
                    OR EXISTS(SELECT 1 FROM op WHERE json_extract(payload,'$.message_id')=?1 AND seq<?2)
                    OR EXISTS(SELECT 1 FROM op WHERE json_extract(payload,'$.target_id')=?1 AND seq<?2)
                    OR EXISTS(SELECT 1 FROM op WHERE json_extract(payload,'$.parent_message_id')=?1 AND seq<?2)
                    OR EXISTS(SELECT 1 FROM channel WHERE parent_message_id=?1)",
                    )?
                    .query_row(params![id, seq], |r| r.get::<_, bool>(0))?)
        }
        // An edit moves no input: it can't change a message's link set (`attachments` is fixed at
        // creation, D-227, ENCRYPTION §3.3; `model::REVISE_IMMUTABLE_FIELDS`), and its text is not read.
        "message.edit" => Ok(false),
        // Any kind added later in a space: risky until proven.
        _ => Ok(true),
    }
}

/// Whether a permission override op names a permission that a visibility predicate reads: `view`
/// on a channel (`can_sql`), `view` or `history` on a space (`can_sql` and the history rule). A
/// guest's `history` on a channel (D-454) counts only in a rule that also allows `view`, so `view`
/// finds it. Every other permission - `send`, `react`, `thread`, `pin`, `manage`, `attach`,
/// `poll`, `aside`, `invite` - is not read by `access::read` or `access::rights`'s predicates, so
/// an override naming only those moves nothing.
///
/// An override replaces the whole rule of its target. One that takes `view` back names it no more (a channel's
/// `view` set to "—" again), so what any op of the same rule in the log names counts as well. That answer is the
/// same before and after the op is projected, and in whatever order the ops of the rule arrive.
fn permission_names_any(conn: &Connection, o: &Op, perms: &[&str]) -> rusqlite::Result<bool> {
    let names = |key: &str| {
        let list = o.payload.get(key).and_then(serde_json::Value::as_array);
        list.is_some_and(|list| list.iter().any(|v| v.as_str().is_some_and(|s| perms.contains(&s))))
    };
    if names("allow") || names("deny") {
        return Ok(true);
    }
    let text = |key: &str| o.payload.get(key).and_then(serde_json::Value::as_str).unwrap_or_default();
    let mut stmt = conn.prepare_cached(
        "SELECT EXISTS(
             SELECT 1 FROM op
              WHERE entity_id = ?1 AND kind = ?2
                AND json_extract(payload, '$.target_type') = ?3 AND json_extract(payload, '$.target_id') = ?4
                AND (EXISTS(SELECT 1 FROM json_each(op.payload, '$.allow') WHERE value = ?5)
                  OR EXISTS(SELECT 1 FROM json_each(op.payload, '$.deny') WHERE value = ?5)))",
    )?;
    for &perm in perms {
        if stmt
            .query_row(params![o.entity().unwrap_or(""), o.kind, text("target_type"), text("target_id"), perm], |r| {
                r.get(0)
            })?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn permission_moves_visibility(conn: &Connection, o: &Op) -> rusqlite::Result<bool> {
    let perms: &[&str] = match o.kind.as_str() {
        "channel.set_permission" => &["view"],
        "space.set_permission" => &["view", "history"],
        _ => return Ok(true),
    };
    permission_names_any(conn, o, perms)
}

/// Which peers need a `caught` digest recheck for an op of a batch:
/// - `All`: every unpaused peer holding the scope (membership, roles, `view` on a channel, `history` on a space).
/// - `AccessOnly`: only `access1`-capable peers (`view`-only `space.set_permission`, preserving legacy wire output).
/// - `None`: no recheck.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Recheck {
    None,
    AccessOnly,
    All,
}

/// Whether an op of a batch means the devices holding its scope must check their digest again:
/// membership, a role definition or assignment, or a permission override whose rule names `view` or
/// `history`, or did. Legacy (non-`access1`) peers keep the pre-D-453 wire sequence for `view`-only
/// `space.set_permission`.
pub(crate) fn rechecking(conn: &Connection, o: &Op) -> rusqlite::Result<Recheck> {
    Ok(match o.kind.as_str() {
        "space.join" | "space.leave" | "space.set_role" | "space.set_roles" => Recheck::All,
        "channel.set_permission" => {
            if permission_names_any(conn, o, &["view"])? {
                Recheck::All
            } else {
                Recheck::None
            }
        }
        "space.set_permission" => {
            if permission_names_any(conn, o, &["history"])? {
                Recheck::All
            } else if permission_names_any(conn, o, &["view"])? {
                Recheck::AccessOnly
            } else {
                Recheck::None
            }
        }
        _ => Recheck::None,
    })
}

/// Whether `o` may change which scopes an account holds, so the fan-out index must recompute it.
/// Narrower than [`visibility_changing`] on purpose: only membership, a guest's channel override
/// and the `channel.create` that can complete one add or remove a `scope_access` row
/// (`space.create` adds the owner's), and a permission or edit op is not worth a `scopes_of` query
/// per connected account.
pub(crate) fn scope_changing(o: &Op) -> bool {
    // A channel create can complete an account override that named the channel before it existed
    // (an offline device's order): the override granted nothing while the channel was unknown
    // (`access::scope::refresh` joins `channel_permission` to `channel`), so a connected guest's
    // scope list has to be recomputed once the channel arrives.
    o.scope.starts_with("space:")
        && (o.kind.starts_with("space.") || matches!(o.kind.as_str(), "channel.set_permission" | "channel.create"))
}

/// Called after insertion but BEFORE changing projections, in the same accept savepoint.
pub(crate) fn before_project(conn: &Connection, o: &Op) -> anyhow::Result<bool> {
    if !visibility_changing(conn, o)? {
        return Ok(false);
    }
    // The witness is deliberately NOT narrowed: a snapshot's digest could be invalidated by any
    // of these ops, and discarding a draft is always safe. Only the rows are narrowed.
    change_visibility_version(conn)?;
    let n = invalidate(conn, o)?;
    metrics::get().digests_dropped.fetch_add(n as u64, Relaxed);
    Ok(true)
}

/// The rows one visibility-changing op can actually affect, and nothing else. A dropped row is
/// always safe; a surviving one must still be right, so every rule below is justified from
/// `access::read` and `access::rights` (once `visibility.rs` and `perms.rs`) in NOTES' table "Rule-deletion check (G3b)".
///
/// The scopes it reaches are wider than the op's own: an op of *another* scope can name one of
/// this space's messages, channels or files (an order the log allows before the target arrives),
/// and that op's visibility for an account is then decided by this space's permissions. So a drop
/// is "every space scope, for these accounts" — never just the op's own scope — unless the op
/// changes no visibility input at all.
fn invalidate(conn: &Connection, o: &Op) -> anyhow::Result<usize> {
    let kind = o.kind.as_str();
    let space = o.scope.strip_prefix("space:").unwrap_or_default();
    // Every space scope's rows for one account: its answers about this space's items can change,
    // and another scope's ops that name them change with it.
    let for_account = |account: &str| -> rusqlite::Result<usize> {
        conn.execute("DELETE FROM scope_digest WHERE scope GLOB 'space:*' AND account_id=?1", [account])
    };
    // The same for every account whose role or membership rules `access::rights` applies in this space:
    // its present members and its owner (who is not always a member row).
    let for_members = || -> rusqlite::Result<usize> {
        conn.execute(
            "DELETE FROM scope_digest WHERE scope GLOB 'space:*' AND account_id IN (
                 SELECT account_id FROM space_member WHERE space_id=?1 AND is_present
                 UNION SELECT owner_account_id FROM space WHERE id=?1)",
            [space],
        )
    };
    let everywhere =
        || -> rusqlite::Result<usize> { conn.execute("DELETE FROM scope_digest WHERE scope GLOB 'space:*'", []) };
    let target = o.payload.get("target_type").and_then(serde_json::Value::as_str);
    let target_id = o.payload.get("target_id").and_then(serde_json::Value::as_str);
    let named = o.payload.get("account_id").and_then(serde_json::Value::as_str);
    Ok(if matches!(kind, "message.send" | "message.forward") {
        // A message links files whose `attachment.create` op can live in another space, and an op
        // accepted earlier while its target was unknown can name this message from another space
        // (`backfill_for_public_send`, `foreign_space`). Who may see it depends on this space.
        everywhere()?
    } else if kind.starts_with("space.") {
        match kind {
            // Membership: `access::rights::is_member`, `can_sql`'s role join and the history rule's
            // `joined_at` answer for that account only, in this space's items.
            "space.join" | "space.leave" => match named {
                Some(account) => for_account(account)?,
                None => everywhere()?,
            },
            // A role *assignment* changes that account's answers (its base set and role overrides);
            // a role *definition* changes every present member's.
            "space.set_role" => match named {
                Some(account) => for_account(account)?,
                None => for_members()?,
            },
            "space.set_roles" => for_members()?,
            // Only `history` is read here, for the named account or for the members a role-level
            // override applies to (a guest has no role, so `one_sql` never reaches a role rule).
            "space.set_permission" => {
                if !permission_moves_visibility(conn, o)? {
                    0
                } else {
                    match (target, target_id) {
                        (Some("account"), Some(account)) => for_account(account)?,
                        _ => for_members()?,
                    }
                }
            }
            // A rename (and icon, colour, description, settings) runs the full entity fold of the
            // space, which recomputes every space column - including `roles`, a visibility input.
            // The role projectors now agree with that fold in any arrival order, so nothing should
            // move; but a refold is exactly where a future space column that visibility reads
            // would appear, so the members' rows go. A rename is rare, so this costs nothing
            // measurable. (Astra's finding: before the narrowing, this conservative drop is what
            // hid the arrival-order role bug.)
            "space.set" => for_members()?,
            // The sharing policy is a view/notification rule, never a predicate, and its own
            // projector keeps per-field clocks.
            "space.set_sharing" => 0,
            // `space.create` (and anything a later kind adds): the space row itself decides whether
            // this space's items are visible at all, to members, the owner and guests alike.
            _ => everywhere()?,
        }
    } else if kind.starts_with("channel.") {
        match kind {
            // A new channel becomes visible to the space's members and owner, and a repeat create
            // can move an id an old or forged log already had elsewhere (the server refuses that
            // now, but a log that predates the check can be replayed): be wide rather than guess.
            "channel.create" => everywhere()?,
            // A channel override moves a predicate only when it names `view`; the other channel
            // permissions are not read by `can_sql`.
            "channel.set_permission" => {
                if !permission_moves_visibility(conn, o)? {
                    0
                } else {
                    match (target, target_id) {
                        (Some("account"), Some(account)) => for_account(account)?,
                        _ => for_members()?,
                    }
                }
            }
            // Proved to change no visibility input (NOTES' rule table); listed one by one so a
            // kind added later falls through to `everywhere` until someone proves it safe.
            // `channel.set` cannot change `space_id`/`kind`/`parent_message_id`/`special`
            // (create-only, refused by `op::validate`), and no predicate reads `archived_at` or
            // `deleted_at`, so renames, settings, archive, unarchive and delete/restore change
            // nothing.
            "channel.set" | "channel.archive" | "channel.unarchive" | "channel.delete" | "channel.restore" => 0,
            _ => everywhere()?,
        }
    } else if kind.starts_with("message.") {
        match kind {
            // A message links files whose `attachment.create` op can live in another space, and an
            // op accepted earlier while its target was unknown can name this message from another
            // space (`backfill_for_public_send`, `foreign_space`).
            "message.send" | "message.forward" => everywhere()?,
            // Proved to change no visibility input: the structural fields `access::read` reads —
            // `visibility`, `channel_id`, `received_at`, `account_id`, a thread's parent — and the
            // link set (`attachments`, D-227) are create-only, the text is not read, and no
            // predicate reads `deleted_at` or a poll's state. Listed one by one; anything new drops
            // everywhere.
            "message.edit" | "message.delete" | "message.restore" | "message.poll_close" | "message.pin"
            | "message.unpin" | "message.poll_tally" => 0,
            _ => everywhere()?,
        }
    } else {
        // A space-scoped kind this file does not know: the proven no-effect kinds returned before
        // `invalidate` was called, so anything reaching here is a kind added later, and that is
        // exactly where a new visibility input would appear. Drop every cached row: returning 0
        // left a stale row behind a witness that had already moved (`poll.*` in a space is the
        // shape of it).
        everywhere()?
    })
}

/// After all projections for this op; hidden appends still advance the row's watermark.
pub(crate) fn after_project(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    if ensure_rule_version(conn)? {
        return Ok(());
    }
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
            && crate::access::read::receives(conn, Reader::capable(&account), o)?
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
        let full = crate::access::read::visible_digest_in(conn, account, scope, (*window != FULL).then_some(*window))?;
        anyhow::ensure!(*actual == full, "cached digest differs for {scope}/{account}: {actual:?} != {full:?}");
    }
    Ok(rows.len())
}
