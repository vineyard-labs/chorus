//! SQL projections (docs/DATA_MODEL.md §4).
//!
//! Every accepted op re-projects what it touches by running `chorus_core::model` over the ops of
//! that entity (or element set, or account front). The SQL rows are therefore the reference
//! model's output by construction; `tests/projection.rs` checks it on random op sets. Two paths
//! go one op at a time instead, through the same core functions (SPEC §9 ingest budget): a switch
//! that extends the timeline (`front::append`), and read states (`model::read_best`).

use std::collections::{BTreeMap, HashMap};

use chorus_core::front::{self, FrontOp};
use chorus_core::lww::SetElem;
use chorus_core::model;
use chorus_core::op::{self, Action, Known, Op};
use chorus_core::text::{self, Entity};
use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::Value as Sql};
use serde_json::Value;

use crate::oplog;

/// Server projection-rules version stamped in `server_meta` (`projection_version`).
///
/// **Bump this constant whenever projection output changes for the same op log** (new or
/// changed projection columns, `clocks` metadata, derived tables, or FTS indexing), and update the
/// pinned golden digest in `tests::projection_rules_golden_digest_matches_pinned_version`. On
/// startup (or `chorus-server rebuild`), `open_and_migrate` checks the stored version (`0` when
/// absent) and, if it is lower than [`PROJECTION_VERSION`], takes a `pre-migrate-*.db` copy and
/// automatically rebuilds projections via [`rebuild_swap`] before serving so upgraded databases
/// stay in sync with `backup::verify_rebuild`.
///
/// Cost: a bump runs a `VACUUM INTO` copy plus [`rebuild_swap`] (~34.5 s rebuild + ~64 s copy
/// for 500k ops on Windows) on the first server start after upgrading. Restoring a snapshot taken
/// before a bump (`projection_version < PROJECTION_VERSION`) rebuilds the staged copy under
/// current rules instead of comparing against old-rule projections.
///
/// - `0` (absent in `server_meta`): projections built before `projection_version` existed (e.g.
///   rows missing `clocks.created_by_account_id`, or older `front_daily` / `message.poll` / FTS).
/// - `1`: current `project.rs` projection rules.
/// - `2`: replays previously opaque relation v2 patches and indexes their ordered ends (0043).
/// - `3`: D-537 four-state sparse overrides + v3 `"inherit"`, replay-derived relation provenance
///   and separate explicit legacy Contains targets, and `pref.op_id` tie-breaking (0044, R2a1).
/// - `4`: projects system.set v2 schedules and recognizes relationship conditions (R2b, 0045).
/// - `5`: stores every present relationship `condition` value as type-preserving JSON text, so
///   v4 databases whose booleans were stored as numeric text `'1'`/`'0'` rebuild on startup (R2b).
/// - `6`: adds durable held-evidence ledger tables (`0049_identity_held`, I2a2a, D-544; active
///   since release B enabled `CAP_IDENT3`).
pub const PROJECTION_VERSION: u32 = 6;
pub const PROJECTION_VERSION_KEY: &str = "projection_version";
pub const NEEDS_REBUILD_MESSAGE: &str =
    "this database needs a one-time rebuild: start the server once, or stop it and run `chorus-server rebuild`";
/// Pinned `(PROJECTION_VERSION, golden_digest)` checked by
/// `tests::projection_rules_golden_digest_matches_pinned_version` (covers system, member, group,
/// state, space, channel/thread, permissions, message/pin/reaction/read/handover/checklist,
/// polls/votes/tallies/close, posts, lists/buckets, front switches, prefs, and relationships with a
/// boolean condition; server-scoped custom emoji and named fronts are not in the pin fixture).
/// Bump [`PROJECTION_VERSION`] and update this constant together whenever projection rules change
/// for the same op log.
///
/// Re-pinned at version 1 when E2a merged (2026-12-08): the digest moved only because the five key
/// tables (`key_root` … `key_recovery`) joined [`DERIVED`]; hashed without them it is the old pin
/// exactly. No bump: those tables are empty for every log an older build stored (migration
/// `0040_key_root` writes the admission line, so a `key.*` op stored before it never projects), so an
/// upgraded database already equals its rebuild and a bump would only cost every install a rebuild.
///
/// Re-pinned at version 1 again when integration merged into ACCESS-1b (2026-12-08): the digest moved
/// only because `channel` gained 0041's derived `root_channel_id` and `depth`; hashed without those two
/// columns it is the E2a pin exactly (checked by a temporary probe at the merge). No bump: migration
/// `0041_channel_root` fills both columns by the walk in its own transaction (`access::chain::fill_roots`,
/// the same call a rebuild ends with), so an upgraded database already equals its rebuild.
///
/// Re-pinned at version 1 for IDENTITY I3a (2026-12-11), for the same reason as E2a's: `remap`, `remap_entry`
/// and `remap_member` joined [`DERIVED`] empty. No build before migration `0042_identity_remap`
/// wrote a `remap.*` op (no client offers one before I3b/I3c), so no stored log projects into them.
/// Checked at the merge with ACCESS-1b (2026-12-12): hashed without those three tables it is the
/// ACCESS-1b pin (`6cda22f7`) exactly.
/// Without relation_end the combined fixture yields the 0042 pin (725eb9c1) exactly.
/// Version 2 replays previously opaque relation v2 patches and indexes their ordered ends (0043).
/// Version 3 preserves four-state relationship overrides + v3 `"inherit"` (D-537), records
/// replay-derived relation provenance and explicit legacy Contains targets, and stores `pref.op_id`
/// for canonical `(HLC, op_id)` tie-breaking (0044, R2a1).
/// Version 4 projects system.set v2 schedules and recognizes relationship conditions (R2b, 0045).
/// Version 5 JSON-encodes every present relationship condition value (v4 stored booleans as
/// numeric text `'1'`/`'0'` and malformed strings as raw text); it also pins a boolean-conditioned row.
/// Version 6 adds `identity_ledger_checkpoint`, `front_held`, and `identity_ledger_win` to
/// `DERIVED`/`RETAINED` (0049, I2a2a, D-544; empty before held review). Re-pinned at 6 when
/// `front_publication_cache` joined `DERIVED` (I2a2a S2): 0049 was not yet deployed and the table was empty
/// before held review; hashed without it the digest is the old pin (`7d2e43b8`).
/// Re-pinned at 6 again when `channel_permission` gained 0052's `let_in_at`: the migration fills it from the log as a
/// rebuild does (`storage/let_in.rs` compares the two), so no server needs one.
#[cfg(test)]
const PROJECTION_GOLDEN_PIN: (u32, &str) = (6, "8b2a2be5ab345869e06c896cb3866a001673037f4152dde702f687bec98ee2c7");

/// Read the stored projection-rules version from `server_meta` (`0` when absent).
pub fn projection_version(conn: &Connection) -> anyhow::Result<u32> {
    Ok(crate::db::meta(conn, PROJECTION_VERSION_KEY)?.and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(0))
}

/// Record [`PROJECTION_VERSION`] in `server_meta` as the version the stored projections match.
pub fn record_projection_version(conn: &Connection) -> anyhow::Result<()> {
    crate::db::set_meta(conn, PROJECTION_VERSION_KEY, &PROJECTION_VERSION.to_string())
}

/// Re-project everything `o` touches. Runs inside the ingest transaction.
pub fn after_insert(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    after_insert_shifted(conn, o, false)
}

/// [`after_insert`], where `shifted` says that the held ledger treats earlier ops otherwise now
/// (`held::AfterOp`): what was derived from them is derived again after the op's own rows land.
pub fn after_insert_shifted(conn: &Connection, o: &Op, shifted: bool) -> anyhow::Result<()> {
    let rebuilding = REBUILDING.with(|r| r.get());
    let structure = if rebuilding { None } else { crate::access::chain::structure_of(conn, o)? };
    let vis = if rebuilding { false } else { crate::digests::before_project(conn, o)? };
    let notices = if !rebuilding && (vis || crate::access::notices::can_change_guest_scope(conn, o)?) {
        crate::access::notices::Change::start(conn, o, structure.is_some())?
    } else {
        None
    };
    project_insert(conn, o, None)?;
    if !rebuilding {
        if shifted {
            crate::held::refresh_shifted(conn, o)?;
        }
        record_roots(conn, o, structure)?;
        // ACCESS-0 (D-448): bump the identity cache's invalidation counters for this op, in its own
        // transaction, right after its rows land. A rebuild replays the counters from the log
        // instead (they are derived, and the generation token changes at its end).
        crate::access::identity::after_project(conn, o)?;
        crate::digests::after_project(conn, o)?;
        if let Some(change) = notices {
            change.finish(conn, o.seq, o.received_at.unwrap_or_else(crate::now_ms))?;
        }
    }
    Ok(())
}

/// [`after_insert`] for one of many ops the server stores together (`ingest::store_unpacked`): what a
/// front op changes in the account's switch log and fronts waits, and the op that closes them derives it
/// once for all (`after_insert_shifted` with `shifted`). Each correction would refold the whole history.
pub(crate) fn after_insert_fronts_later(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    if !o.kind.starts_with("front.") {
        return after_insert(conn, o);
    }
    crate::digests::before_project(conn, o)?;
    needs_after(conn, o)?;
    crate::access::identity::after_project(conn, o)?;
    crate::digests::after_project(conn, o)
}

/// ACCESS-1b (ACCESS.md §4.6): the recorded root, after the op's rows land. A channel op re-places
/// its channel, a message some thread waits on places that thread's whole subtree. It runs for
/// every stored op, projected or not: a restore replay can deliver a waited-on parent as a purged
/// tombstone, which projects no row but which the walk (and so a rebuild) follows to its channel
/// (Astra stage-A review, finding 1). A rebuild records every root once at its end instead
/// (`access::chain::fill_roots`).
///
/// A restore replay can also store a second op for an entity already placed that moves its
/// structure (a later clock wins): a parent message to another channel, a thread under another
/// parent. Then every root below it may change, so all of them are recorded again (Astra stage-A
/// review, finding 2); that refill is the rare path, a fresh write never moves a structural link.
fn record_roots(conn: &Connection, o: &Op, before: Option<crate::access::chain::Structure>) -> anyhow::Result<()> {
    let Some(id) = o.entity() else { return Ok(()) };
    if let Some(before) = &before
        && crate::access::chain::structure_of(conn, o)?.is_some_and(|after| after != *before)
    {
        crate::access::chain::fill_roots(conn)?;
        return Ok(());
    }
    if o.kind.starts_with("channel.") {
        // a channel op that changes no structural link changes no root (Astra A-7)
        if before.is_none() {
            crate::access::chain::place_channel(conn, id)?;
        }
    } else if matches!(o.kind.as_str(), "message.send" | "message.forward") {
        crate::access::chain::place_waiting_on(conn, id)?;
    }
    Ok(())
}

/// `o` may make its account need more of its devices (IDENTITY §11.1, D-558). Asked here of every op, live and
/// replayed, before its own projector, which may well return early: a preference that loses to a later one, a
/// tombstone, a kind that has no rows. The release's backfill (`accounts::backfill_needs`) counts them all, so a
/// projector that asked for itself would differ from it. `sync::needs_for` owns the answer and the release gate.
///
/// Two kinds are asked where more than the op is known: a key record where it is admitted (`accounts::mark_sealed`),
/// and a relation's patch with the rest of its row ([`entity_from`]).
fn needs_after(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    let Some(account) = account_of(&o.scope) else { return Ok(()) };
    if o.kind.starts_with("key.") || matches!(o.kind.as_str(), "relationship.set" | "reltype.set") {
        return Ok(());
    }
    crate::accounts::sync_needs(conn, account, std::iter::once(o))
}

fn project_insert(conn: &Connection, o: &Op, rebuilt_fronts: Option<&mut HashMap<String, bool>>) -> anyhow::Result<()> {
    needs_after(conn, o)?;
    let Ok(Known::Yes(spec)) = op::validate(o) else {
        if o.kind.starts_with("front.") && !REBUILDING.with(|r| r.get()) {
            crate::fronts::after_op(conn, o)?;
        }
        return Ok(());
    };
    // IDENTITY §3.3 (I3a): a remap's rows are its own shape, not its payload's columns
    // (`remap::project`; its reversal is a `special` arm)
    if o.kind == "remap.create" {
        return crate::remap::project(conn, o);
    }
    match spec.action {
        Action::Front => {
            if let Some(done) = rebuilt_fronts
                && let Some(account) = account_of(&o.scope)
            {
                // One decision per account. Opaque legacy history may need the original prefix replay.
                if !done.contains_key(account) {
                    done.insert(account.to_owned(), rebuild_front(conn, account)?);
                }
                if done[account] {
                    return Ok(());
                }
            }
            front_op(conn, o)
        }
        Action::NamedFront => Ok(()), // current state below; bulk rebuild backfills once at the end
        Action::SetAdd | Action::SetRemove => element_set(conn, spec.table, o),
        Action::Special => special(conn, o),
        Action::Admin => Ok(()),
        Action::Set if FAST_SET.contains(&spec.table) && set_in_place(conn, spec.table, o)? => Ok(()),
        _ => {
            match SINGLE_OP.with(|m| m.borrow().as_ref().map(|multi| !o.entity().is_some_and(|e| multi.contains(e)))) {
                // a rebuild knows this is the entity's only op: project it from the op in hand
                Some(true) => entity_from(conn, spec.table, o.entity().unwrap_or(""), vec![o.clone()]),
                _ => entity(conn, spec.table, o.entity().unwrap_or("")),
            }
        }
    }?;
    if o.kind.starts_with("front.") && !REBUILDING.with(|r| r.get()) {
        crate::fronts::after_op(conn, o)?;
    }
    // A channel can arrive after an account override named it (an offline device's order): the
    // override granted nothing while the channel was unknown (`access::scope::refresh` needs the row), so
    // ask each account it names again now.
    if o.kind == "channel.create" {
        refresh_channel_guests(conn, o.entity().unwrap_or(""))?;
    }
    Ok(())
}

/// Tables whose `.set` has no effect beyond its own fields (no derived rows, links or parents),
/// so it can be applied to the stored row (SPEC §9 ingest budget).
const FAST_SET: &[&str] = &["member", "custom_state", "field_def", "bucket"];

/// Apply a `.set` straight onto the stored row with the model's own LWW rule
/// (`lww::apply_fields` over the row's `clocks`), instead of re-running the model over every op
/// of the entity. False if the row isn't there yet (the full path then waits for its create).
fn set_in_place(conn: &Connection, table: &str, o: &Op) -> anyhow::Result<bool> {
    let Some(id) = o.entity() else { return Ok(false) };
    let stored: Option<String> = conn
        .prepare_cached(&format!("SELECT clocks FROM {table} WHERE id = ?1"))?
        .query_row([id], |r| r.get(0))
        .optional()?;
    let Some(stored) = stored else { return Ok(false) };
    let mut clocks = chorus_core::lww::Clocks::from_json(&serde_json::from_str(&stored)?);
    let payload = o.payload_obj().cloned().unwrap_or_default();
    let won = chorus_core::lww::apply_fields(&mut clocks, o.hlc, &payload);
    let cols = writable(conn, table)?;
    let mut sets = vec!["clocks = ?1".to_string()];
    let mut vals = vec![Sql::Text(clocks.to_json().to_string())];
    for (k, v) in &won {
        if cols.contains(k) && !matches!(k.as_str(), "id" | "clocks" | "account_id" | "created_at") {
            vals.push(to_sql(v));
            sets.push(format!("{k} = ?{}", vals.len()));
        }
    }
    vals.push(Sql::Text(id.to_string()));
    exec(conn, &format!("UPDATE {table} SET {} WHERE id = ?{}", sets.join(", "), vals.len()), params_from_iter(vals))?;
    Ok(true)
}

// ─── entity rows ─────────────────────────────────────────────────────────────

fn columns(conn: &Connection, table: &str) -> anyhow::Result<Vec<String>> {
    let mut st = conn.prepare_cached(&format!("PRAGMA table_info({table})"))?;
    let v = st.query_map([], |r| r.get::<_, String>(1))?.collect::<Result<_, _>>()?;
    Ok(v)
}

thread_local! {
    /// Writable columns per table. Migrations only run before serving, so the schema a
    /// connection sees doesn't change while projecting; cached per thread (SPEC §9 ingest budget).
    static WRITABLE: std::cell::RefCell<HashMap<String, std::rc::Rc<Vec<String>>>> = Default::default();
}

/// Generated (virtual/stored) columns can't be written.
fn writable(conn: &Connection, table: &str) -> anyhow::Result<std::rc::Rc<Vec<String>>> {
    if let Some(v) = WRITABLE.with(|w| w.borrow().get(table).cloned()) {
        return Ok(v);
    }
    let mut st = conn.prepare_cached(&format!("PRAGMA table_xinfo({table})"))?;
    let v: Vec<String> = st
        .query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, i64>(6)?)))?
        .filter_map(|r| r.ok())
        .filter(|(_, hidden)| *hidden == 0)
        .map(|(n, _)| n)
        .collect();
    let v = std::rc::Rc::new(v);
    WRITABLE.with(|w| w.borrow_mut().insert(table.to_string(), v.clone()));
    Ok(v)
}

fn to_sql(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(i64::from(*b)),
        Value::Number(n) => n.as_i64().map(Sql::Integer).unwrap_or_else(|| Sql::Real(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => Sql::Text(s.clone()),
        other => Sql::Text(other.to_string()),
    }
}

/// `execute` through the statement cache: projection SQL is built from a few shapes and runs for
/// every op, so re-preparing it each time is a large part of ingest and rebuild (SPEC §9).
fn exec<P: rusqlite::Params>(conn: &Connection, sql: &str, params: P) -> rusqlite::Result<usize> {
    conn.prepare_cached(sql)?.execute(params)
}

/// `query_row` through the statement cache: these run for every op of their kind.
fn query_cached<T, P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
    f: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    conn.prepare_cached(sql)?.query_row(params, f)
}

fn account_of(scope: &str) -> Option<&str> {
    scope.strip_prefix("account:")
}

/// Re-project one row of `table` from all ops on `id`.
pub fn entity(conn: &Connection, table: &str, id: &str) -> anyhow::Result<()> {
    if id.is_empty() {
        return Ok(());
    }
    // A rebuild reads the whole log, so the first projection of an entity already sees every op
    // it will ever have: projecting it again at each later op wrote the same row again (R26).
    if REBUILDING.with(std::cell::Cell::get) && !PROJECTED.with(|p| p.borrow_mut().insert((table.into(), id.into()))) {
        return Ok(());
    }
    entity_from(conn, table, id, oplog::for_entity(conn, id)?)
}

/// [`entity`] over a given set of the entity's ops (all of them).
fn entity_from(conn: &Connection, table: &str, id: &str, ops: Vec<Op>) -> anyhow::Result<()> {
    let sync_account = matches!(table, "relationship" | "relationship_type")
        .then(|| ops.iter().find_map(|o| account_of(&o.scope).map(str::to_string)))
        .flatten();
    if let Some(p) = prepare(&writable(conn, table)?, table, id, ops.clone())? {
        write(conn, &p)?;
        if let Some(account) = sync_account {
            crate::accounts::sync_needs(conn, &account, ops.iter())?;
        }
    }
    Ok(())
}

/// An entity row computed from its ops, ready to write. Computing it doesn't touch the
/// projections, so a rebuild prepares single-op entities on its reader thread.
struct Prepared {
    table: String,
    id: String,
    fields: serde_json::Map<String, Value>,
    names: Vec<String>,
    values: Vec<Sql>,
    fresh: bool,
    first_scope: Option<String>,
    /// An edited message's or post's versions (`chorus_core::revisions`); empty otherwise.
    revisions: Vec<chorus_core::revisions::Revision>,
    /// A message's authors, segments, mentions and attachments.
    message_rows: Option<MessageRows>,
}

/// The rows a message's fields project to beside its own (DATA_MODEL §4). Computed with the row
/// (on a rebuild's reader thread when it can), written by [`message_extras`] or, for a run of new
/// messages in a rebuild, by [`write_new_messages`].
#[derive(Default)]
struct MessageRows {
    /// (member id, position); a member listed twice keeps its first place (`INSERT OR IGNORE`)
    authors: Vec<(String, i64)>,
    /// (index, UTF-16 offset, UTF-16 length, text)
    segments: Vec<(i64, u32, u32, String)>,
    /// (segment index, member id, position)
    segment_authors: Vec<(i64, String, i64)>,
    /// (target type, target id)
    mentions: Vec<(String, String)>,
    /// (attachment id, position)
    attachments: Vec<(String, i64)>,
}

fn message_rows(f: &serde_json::Map<String, Value>) -> anyhow::Result<MessageRows> {
    let mut out = MessageRows::default();
    let a = f.get("authors");
    for (i, m) in a.and_then(Value::as_array).into_iter().flatten().enumerate() {
        if let Some(m) = m.as_str() {
            out.authors.push((m.to_string(), i as i64));
        }
    }
    let text_s = f.get("text").and_then(Value::as_str).unwrap_or("");
    let default;
    let segs: &[Value] = match f.get("segments").and_then(Value::as_array) {
        Some(s) if !s.is_empty() => s,
        _ => {
            default = [
                serde_json::json!({"offset": 0, "length": text::utf16_len(text_s), "authors": a.cloned().unwrap_or_default()}),
            ];
            &default
        }
    };
    for (i, s) in segs.iter().enumerate() {
        let off = s.get("offset").and_then(Value::as_u64).unwrap_or(0) as u32;
        let len = s.get("length").and_then(Value::as_u64).unwrap_or(0) as u32;
        out.segments.push((i as i64, off, len, text::utf16_slice(text_s, off, len).to_string()));
        for (p, m) in s.get("authors").and_then(Value::as_array).into_iter().flatten().enumerate() {
            if let Some(m) = m.as_str() {
                out.segment_authors.push((i as i64, m.to_string(), p as i64));
            }
        }
    }
    // only mentions matter here: don't read every entity of every message
    let entities = f.get("entities").and_then(Value::as_array);
    if entities.is_some_and(|es| es.iter().any(|e| e.get("type").and_then(Value::as_str) == Some("mention"))) {
        // one entity at a time: a type this server doesn't know (a newer client's) mustn't hide the rest
        let ents = entities.into_iter().flatten().filter_map(|e| serde_json::from_value::<Entity>(e.clone()).ok());
        for e in ents {
            if let text::EntityKind::Mention { target_type, target_id } = e.kind {
                let tt = serde_json::to_value(target_type)?.as_str().unwrap_or("member").to_string();
                out.mentions.push((tt, target_id.unwrap_or_default()));
            }
        }
    }
    for (position, id) in f.get("attachments").and_then(Value::as_array).into_iter().flatten().enumerate() {
        if let Some(id) = id.as_str() {
            out.attachments.push((id.to_string(), position as i64));
        }
    }
    Ok(out)
}

/// Replay-derived creation and explicit-link provenance for one `relationship` row (IDENTITY §3.6,
/// §5.3 step 2). Delegates to `chorus_core::identity::fold_legacy_contains_link` so server SQLite
/// projections and device projections agree verbatim.
pub fn project_relationship_link(ops: &[Op]) -> chorus_core::identity::RelationshipProvenance {
    chorus_core::identity::fold_legacy_contains_link(ops.iter())
}

/// The row `ops` project to; `None` if the entity isn't created yet (fields wait in the log
/// until the create arrives). `cols`: the table's writable columns ([`writable`]).
fn prepare(cols: &[String], table: &str, id: &str, ops: Vec<Op>) -> anyhow::Result<Option<Prepared>> {
    if id.is_empty() {
        return Ok(None);
    }
    let ops: Vec<Op> = ops
        .into_iter()
        .filter(|o| {
            op::spec(&o.kind)
                .is_some_and(|s| s.table == table && s.action != Action::SetAdd && s.action != Action::SetRemove)
        })
        .collect();
    let proj = model::project(ops.iter());
    let Some(row) = proj.row(table, id).filter(|r| r.exists) else {
        return Ok(None);
    };
    prepare_row(cols, table, id, &ops, row).map(Some)
}

/// Encode a projected row for SQLite, retaining the source ops for provenance and revisions.
fn prepare_row(cols: &[String], table: &str, id: &str, ops: &[Op], row: &model::Row) -> anyhow::Result<Prepared> {
    // the create is the entity's only op: nothing derived from it has been written yet
    let fresh = ops.len() == 1;
    // the op that made the row: its create (a set written with an earlier clock must not move
    // `created_at` or the owner), or the earliest op for tables that have no create
    let creates = |o: &&Op| op::creates(o);
    let first = ops
        .iter()
        .filter(creates)
        .min_by_key(|o| (o.hlc, o.id.clone()))
        .or_else(|| ops.iter().min_by_key(|o| (o.hlc, o.id.clone())));
    let mut vals: BTreeMap<String, Value> = row.fields.clone().into_iter().collect();
    vals.insert("id".into(), Value::String(id.into()));
    vals.insert("clocks".into(), row.clocks.to_json());
    if let Some(f) = first {
        vals.insert("created_at".into(), Value::from(f.time()));
        if let Some(a) = account_of(&f.scope).map(str::to_string).or_else(|| f.account_id.clone()) {
            vals.insert("account_id".into(), Value::String(a));
        }
        if table == "system" {
            vals.insert("account_id".into(), Value::String(id.into()));
        }
        if table == "space" {
            vals.insert("owner_account_id".into(), Value::from(f.account_id.clone()));
            // `space.roles` can only be written by `space.set_roles`; carry its winner's clock and
            // op id beside the value the fold chose, so the live projector can compare without
            // reading the log (see `special`, and migration 0028 for the columns).
            if let Some(w) = winner_of(ops, "space.set_roles") {
                vals.insert("roles_hlc".into(), Value::String(w.hlc.to_string()));
                vals.insert("roles_op".into(), Value::String(w.id.clone()));
            }
        }
        if matches!(table, "message" | "post") {
            vals.insert("device_id".into(), Value::from(f.device_id.clone()));
            vals.insert("received_at".into(), Value::from(f.received_at));
            vals.insert("tz_offset_min".into(), Value::from(f.tz_offset_min));
            vals.insert("revision_count".into(), Value::from(row.edits + 1));
        }
        if matches!(table, "message" | "post") {
            // The op/model field is `reply_to`; the SQL column is `reply_to_id` (messages too:
            // until migration 0006 their column stayed empty).
            vals.insert("reply_to_id".into(), row.fields.get("reply_to").cloned().unwrap_or(Value::Null));
        }
        if table == "post" {
            vals.insert("repost_of_id".into(), row.fields.get("repost_of").cloned().unwrap_or(Value::Null));
        }
    }
    // drafts keep when they were last written (the column is NOT NULL)
    if table == "draft"
        && let Some(last) = ops.iter().max_by_key(|o| (o.hlc, o.id.clone()))
    {
        vals.insert("updated_at".into(), Value::from(last.time()));
    }
    if matches!(table, "relationship" | "relationship_type") {
        for (field, column) in [
            ("directional", "is_directional"),
            ("transitive", "is_transitive"),
            ("reciprocal", "is_reciprocal"),
            ("certain", "is_certain"),
            ("supersedes", "supersedes_id"),
        ] {
            if let Some(v) = vals.remove(field) {
                vals.insert(column.into(), v);
            }
        }
        if let Some(Value::Bool(all)) = vals.get("exclusive") {
            vals.insert("exclusive".into(), if *all { Value::from("all") } else { Value::Null });
        }
    }
    if table == "relationship" {
        // `condition` is JSON text of the projected value. Binding it through `to_sql` would turn
        // booleans into SQLite integers 1/0 and strings into raw unquoted text, so the loader
        // would decode a different JSON type (or treat `"null"` as an absent condition). Serialize
        // every present non-null value as JSON; JSON null clears the column to SQL NULL.
        if let Some(value) = vals.get_mut("condition")
            && !value.is_null()
        {
            *value = Value::String(value.to_string());
        }
        let prov = project_relationship_link(ops);
        vals.insert("created_seq".into(), prov.created_seq.map(Value::from).unwrap_or(Value::Null));
        vals.insert(
            "created_hlc".into(),
            prov.created_hlc.map(|h| Value::String(h.to_string())).unwrap_or(Value::Null),
        );
        vals.insert("link_hlc".into(), prov.link_hlc.map(|h| Value::String(h.to_string())).unwrap_or(Value::Null));
        vals.insert("link_op_id".into(), prov.link_op_id.map(Value::String).unwrap_or(Value::Null));
        vals.insert("explicit_ends".into(), prov.explicit_ends.unwrap_or(Value::Null));
        vals.insert("explicit_deleted".into(), Value::Bool(prov.explicit_deleted));
        // D-537: preserve the four-state distinction across SQLite storage and rebuilds.
        // Absent or `"inherit"` stores SQL NULL (`clocks` retains the winning HLC);
        // explicit JSON `null` (defer) stores TEXT `"null"` so it never collapses to inherit.
        for key in chorus_core::identity::EFFECT_KEYS {
            if let Some(v) = vals.get_mut(key) {
                match v {
                    Value::Null => *v = Value::String("null".into()),
                    Value::String(s) if s == "inherit" => *v = Value::Null,
                    _ => {}
                }
            }
        }
    }
    if table == "custom_emoji" {
        vals.insert("created_by".into(), Value::from(first.and_then(|f| f.account_id.clone())));
    }
    let (names, values): (Vec<String>, Vec<Sql>) =
        vals.iter().filter(|(k, _)| cols.contains(k)).map(|(k, v)| (k.clone(), to_sql(v))).unzip();
    // only edited items keep versions (a row per message would double a rebuild's writes)
    let revisions = if matches!(table, "message" | "post") && row.edits > 0 {
        chorus_core::revisions::revisions(ops.iter())
    } else {
        Vec::new()
    };
    let message_rows = if table == "message" { Some(message_rows(&row.fields)?) } else { None };
    Ok(Prepared {
        table: table.to_string(),
        id: id.to_string(),
        fields: row.fields.clone(),
        names,
        values,
        fresh,
        first_scope: first.map(|f| f.scope.clone()),
        revisions,
        message_rows,
    })
}

fn write(conn: &Connection, p: &Prepared) -> anyhow::Result<()> {
    let Prepared { table, id, fields, names, values, fresh, first_scope, revisions, message_rows } = p;
    let (table, id, fresh) = (table.as_str(), id.as_str(), *fresh);
    let renamed;
    let values = if table == "custom_emoji"
        && let Some(v) = emoji_name_in_force(conn, id, names, values)?
    {
        renamed = v;
        &renamed
    } else {
        values
    };
    let old_thread_parent = if table == "channel" { thread_parent(conn, id)? } else { None };
    match table {
        // one row per account, keyed by it
        "system" => upsert(conn, table, &["account_id"], names, values)?,
        // created by the server at enrolment; `account.set` only updates it
        "account" => {
            let sets: Vec<String> = names
                .iter()
                .enumerate()
                .filter(|(_, n)| !matches!(n.as_str(), "id" | "created_at"))
                .map(|(i, n)| format!("{n} = ?{}", i + 1))
                .collect();
            let id_at = names.iter().position(|n| n == "id").map_or(0, |i| i + 1);
            if !sets.is_empty() && id_at > 0 {
                exec(
                    conn,
                    &format!("UPDATE account SET {} WHERE id = ?{id_at}", sets.join(", ")),
                    params_from_iter(values),
                )?;
            }
        }
        _ => upsert(conn, table, &["id"], names, values)?,
    }
    match table {
        "relationship" => {
            exec(conn, "DELETE FROM relation_end WHERE relationship_id=?1", [id])?;
            // IDENTITY §3.6: when explicit link controls exist, index `explicit_ends` so a delayed
            // higher-HLC migration_source write cannot overwrite the explicit target in relation_end.
            // A winning v1 control names its ends in its own fields, not in an older `ends` (Fox L1).
            let prov = chorus_core::identity::RelationshipProvenance::from_fields(fields);
            let ends_val = prov.link_ends(fields.get("ends").filter(|v| v.is_array()));
            for (idx, end) in ends_val.and_then(Value::as_array).into_iter().flatten().enumerate() {
                exec(
                    conn,
                    "INSERT INTO relation_end(relationship_id,idx,role,kind,end_id) VALUES (?1,?2,?3,?4,?5)",
                    params![id, idx as i64, end["role"].as_str(), end["kind"].as_str(), end["id"].as_str()],
                )?;
            }
        }
        "message" => {
            write_revisions(conn, "message", id, revisions)?;
            if let Some(rows) = message_rows {
                message_extras(conn, id, rows, fresh)?;
            }
            refresh_thread_link(conn, id)?;
        }
        "channel" => {
            if let Some(parent) = old_thread_parent {
                refresh_thread_link(conn, &parent)?;
            }
            if let Some(parent) = thread_parent(conn, id)? {
                refresh_thread_link(conn, &parent)?;
            }
        }
        "post" => {
            write_revisions(conn, "post", id, revisions)?;
            authors(conn, "post_author", "post_id", id, fields.get("authors"), fresh)?;
            item_attachments(conn, "post", id, fields.get("attachments"), fresh)?;
            post_search(conn, id, fresh)?;
        }
        "member_group" => group_parents(conn, account_of(first_scope.as_deref().unwrap_or_default()).unwrap_or(""))?,
        _ => {}
    }
    Ok(())
}

thread_local! {
    /// D-485: emoji renamed by [`emoji_name_in_force`] since the last [`take_emoji_renames`]
    /// (never during a rebuild), as (id, name).
    static EMOJI_RENAMES: std::cell::RefCell<Vec<(String, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// D-485 (answers Q60): two live emoji never share a name (`custom_emoji_name`), but the name rule
/// is G8 and live-only (`ACCESS.md` §2.2), so a restore replay may bring back an emoji whose name a
/// live one took meanwhile. The projection stores it under the first free `name_2`, `name_3`, …
/// ([`chorus_core::emoji::suffixed`]): the row the server received first keeps the name, because
/// rows are written in the log's order. Outside a rebuild the rename is reported
/// ([`take_emoji_renames`]) and ingest records it as a server `emoji.set` in the same transaction,
/// so every replica that folds the log (web, Android, an export, a rebuild) has the same name.
/// `None`: the row keeps the name it folded to.
fn emoji_name_in_force(
    conn: &Connection,
    id: &str,
    names: &[String],
    values: &[Sql],
) -> anyhow::Result<Option<Vec<Sql>>> {
    let Some(at) = names.iter().position(|n| n == "name") else { return Ok(None) };
    let Sql::Text(name) = &values[at] else { return Ok(None) };
    let deleted = match names.iter().position(|n| n == "deleted_at") {
        Some(i) => !matches!(values[i], Sql::Null),
        None => conn
            .prepare_cached("SELECT deleted_at IS NOT NULL FROM custom_emoji WHERE id = ?1")?
            .query_row([id], |r| r.get::<_, bool>(0))
            .optional()?
            .unwrap_or(false),
    };
    if deleted {
        return Ok(None); // a retired name is not held (the unique index is over live rows)
    }
    let held: std::collections::HashSet<String> = conn
        .prepare_cached("SELECT name FROM custom_emoji WHERE deleted_at IS NULL AND name IS NOT NULL AND id <> ?1")?
        .query_map([id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if !held.contains(name) {
        return Ok(None);
    }
    let free = chorus_core::emoji::suffixed(name, |n| held.contains(n));
    if !REBUILDING.with(std::cell::Cell::get) {
        EMOJI_RENAMES.with(|r| r.borrow_mut().push((id.to_string(), free.clone())));
    }
    let mut out = values.to_vec();
    out[at] = Sql::Text(free);
    Ok(Some(out))
}

/// D-485: the emoji the projection renamed since the last call ([`emoji_name_in_force`]).
pub(crate) fn take_emoji_renames() -> Vec<(String, String)> {
    EMOJI_RENAMES.with(|r| std::mem::take(&mut *r.borrow_mut()))
}

/// `message_revision` / `post_revision`: every version of an edited item (DATA_MODEL §3,
/// `GET /messages/{id}/revisions`). Unedited items have none; their row is their one version.
fn write_revisions(
    conn: &Connection,
    table: &str,
    id: &str,
    revisions: &[chorus_core::revisions::Revision],
) -> anyhow::Result<()> {
    if revisions.is_empty() {
        return Ok(());
    }
    if table == "post" {
        return crate::post_history::write(conn, id, revisions);
    }
    exec(conn, &format!("DELETE FROM {table}_revision WHERE {table}_id = ?1"), [id])?;
    let text = |r: &chorus_core::revisions::Revision, k: &str| -> Option<String> {
        r.fields.get(k).filter(|v| !v.is_null()).map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
    };
    for r in revisions {
        let entities = r.fields.get("entities").map_or_else(|| "[]".to_string(), Value::to_string);
        let body = text(r, "text").unwrap_or_default();
        if table == "message" {
            conn.prepare_cached(
                "INSERT INTO message_revision (message_id, rev, text, entities, cw, edited_at, hlc, device_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?
            .execute(params![
                id,
                r.rev,
                body,
                entities,
                text(r, "cw"),
                r.at,
                r.hlc.to_string(),
                r.device_id.clone().unwrap_or_default()
            ])?;
        } else {
            conn.prepare_cached(
                "INSERT INTO post_revision (post_id, rev, title, text, entities, edited_at, hlc)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?
            .execute(params![id, r.rev, text(r, "title"), body, entities, r.at, r.hlc.to_string()])?;
        }
    }
    Ok(())
}

/// One hop through the single ancestry module (D-443): the parent message id of a thread channel.
fn thread_parent(conn: &Connection, channel_id: &str) -> anyhow::Result<Option<String>> {
    Ok(crate::access::chain::thread_parent_id(conn, channel_id)?)
}

/// A thread is a channel, and its parent message keeps a reverse pointer for read APIs. Refresh
/// on both channel and message projection so offline ops converge in either arrival order.
/// A rebuild links every thread once at the end instead ([`THREAD_LINK`] over all parents).
fn refresh_thread_link(conn: &Connection, parent_id: &str) -> anyhow::Result<()> {
    if REBUILDING.with(std::cell::Cell::get) {
        return Ok(());
    }
    exec(conn, &format!("{THREAD_LINK} WHERE id = ?1"), [parent_id])?;
    Ok(())
}

const THREAD_LINK: &str = "UPDATE message SET thread_channel_id = (
       SELECT t.id FROM channel t JOIN channel source ON source.id = message.channel_id
       WHERE t.kind = 'thread' AND t.parent_message_id = message.id AND t.space_id = source.space_id
         AND t.deleted_at IS NULL AND t.archived_at IS NULL
       ORDER BY t.created_at, t.id LIMIT 1
     )";

/// (table, columns) → statement text.
type SqlShapes = HashMap<(String, Vec<String>), std::rc::Rc<str>>;

thread_local! {
    /// A connection the next rebuild on this thread reads the op log through (rebuild_swap lends
    /// the locked source file); it is put back afterwards.
    static LOG_READER: std::cell::RefCell<Option<Connection>> = const { std::cell::RefCell::new(None) };
    /// Upsert SQL by table and column list: rows of a table come in a few shapes, and building
    /// the statement text for every row showed up in rebuild profiles (SPEC §9).
    static UPSERT_SQL: std::cell::RefCell<SqlShapes> = Default::default();
    /// [`insert_many`]'s statements by (prefix and suffix, row count).
    static MANY_SQL: std::cell::RefCell<HashMap<(String, usize), std::rc::Rc<str>>> = Default::default();
}

fn upsert(conn: &Connection, table: &str, key: &[&str], names: &[String], values: &[Sql]) -> anyhow::Result<()> {
    let hit =
        UPSERT_SQL.with(|c| c.borrow().iter().find(|((t, n), _)| t == table && n == names).map(|(_, sql)| sql.clone()));
    let sql = match hit {
        Some(sql) => sql,
        None => {
            let sql: std::rc::Rc<str> = upsert_sql(table, key, names).into();
            UPSERT_SQL.with(|c| {
                let mut c = c.borrow_mut();
                if c.len() >= 128 {
                    c.clear(); // an odd mix of optional fields; don't let the cache grow forever
                }
                c.insert((table.to_string(), names.to_vec()), sql.clone());
            });
            sql
        }
    };
    exec(conn, &sql, params_from_iter(values))?;
    Ok(())
}

/// Rows per multi-row statement at most. A run is cut into powers of two, so each statement has
/// a handful of shapes in the cache.
const MANY: usize = 64;

type SqlRow<'a> = Vec<&'a dyn rusqlite::ToSql>;

/// `{prefix} (?, …), (?, …) …{suffix}` over `rows` (each `width` parameters), in order.
fn insert_many(conn: &Connection, prefix: &str, suffix: &str, width: usize, rows: &[SqlRow]) -> anyhow::Result<()> {
    let mut at = 0;
    while at < rows.len() {
        let left = (rows.len() - at).min(MANY);
        let k = 1 << (usize::BITS - 1 - left.leading_zeros()); // the largest power of two ≤ left
        let sql = MANY_SQL.with(|c| {
            c.borrow_mut()
                .entry((format!("{prefix}\u{0}{suffix}"), k))
                .or_insert_with(|| {
                    let row = format!("({})", vec!["?"; width].join(", "));
                    format!("{prefix} {}{suffix}", vec![row; k].join(", ")).into()
                })
                .clone()
        });
        exec(conn, &sql, params_from_iter(rows[at..at + k].iter().flat_map(|r| r.iter())))?;
        at += k;
    }
    Ok(())
}

/// Whether a rebuild may write this prepared row in a run of new messages: a message that is its
/// entity's only op (so nothing was written for it before, and it has no versions).
fn is_new_message(p: &Prepared) -> bool {
    p.table == "message" && p.fresh && p.revisions.is_empty() && p.message_rows.is_some()
}

/// A rebuild's run of new messages ([`is_new_message`]): the rows [`write`] writes one message at
/// a time, in the same order per table, but each table's in multi-row statements (SPEC §9
/// rebuild budget, R26).
fn write_new_messages(conn: &Connection, run: &[&Prepared]) -> anyhow::Result<()> {
    // the message rows, in order (their rowids follow it), grouped by column list: optional
    // fields vary
    let mut i = 0;
    while i < run.len() {
        let names = &run[i].names;
        let j = i + run[i..].iter().take_while(|p| p.names == *names).count();
        let updates: Vec<String> =
            names.iter().filter(|n| n.as_str() != "id").map(|n| format!("{n} = excluded.{n}")).collect();
        let suffix = if updates.is_empty() {
            " ON CONFLICT(id) DO NOTHING".to_string()
        } else {
            format!(" ON CONFLICT(id) DO UPDATE SET {}", updates.join(", "))
        };
        let rows: Vec<SqlRow> =
            run[i..j].iter().map(|p| p.values.iter().map(|v| v as &dyn rusqlite::ToSql).collect()).collect();
        insert_many(conn, &format!("INSERT INTO message ({}) VALUES", names.join(", ")), &suffix, names.len(), &rows)?;
        i = j;
    }
    const MESSAGE: &str = "message";
    let mut authors: Vec<SqlRow> = Vec::new();
    let mut segments: Vec<SqlRow> = Vec::new();
    let mut segment_authors: Vec<SqlRow> = Vec::new();
    let mut mentions: Vec<SqlRow> = Vec::new();
    let mut attachments: Vec<SqlRow> = Vec::new();
    for p in run {
        let Some(r) = &p.message_rows else { continue };
        authors.extend(r.authors.iter().map(|(m, i)| vec![&p.id as &dyn rusqlite::ToSql, m, i]));
        segments.extend(
            r.segments.iter().map(|(i, off, len, text)| vec![&p.id as &dyn rusqlite::ToSql, i, off, len, text]),
        );
        segment_authors
            .extend(r.segment_authors.iter().map(|(i, m, pos)| vec![&p.id as &dyn rusqlite::ToSql, i, m, pos]));
        mentions
            .extend(r.mentions.iter().map(|(tt, target)| vec![&MESSAGE as &dyn rusqlite::ToSql, &p.id, tt, target]));
        attachments.extend(r.attachments.iter().map(|(a, pos)| vec![&MESSAGE as &dyn rusqlite::ToSql, &p.id, a, pos]));
    }
    insert_many(conn, AUTHOR_INSERT, "", 3, &authors)?;
    insert_many(conn, SEGMENT_INSERT, "", 5, &segments)?;
    insert_many(conn, SEGMENT_AUTHOR_INSERT, "", 4, &segment_authors)?;
    insert_many(conn, MENTION_INSERT, "", 4, &mentions)?;
    insert_many(conn, ATTACHMENT_INSERT, "", 4, &attachments)?;
    Ok(())
}

fn upsert_sql(table: &str, key: &[&str], names: &[String]) -> String {
    let placeholders: Vec<String> = (1..=names.len()).map(|i| format!("?{i}")).collect();
    let updates: Vec<String> =
        names.iter().filter(|n| !key.contains(&n.as_str())).map(|n| format!("{n} = excluded.{n}")).collect();
    format!(
        "INSERT INTO {table} ({}) VALUES ({}) ON CONFLICT({}) DO {}",
        names.join(", "),
        placeholders.join(", "),
        key.join(", "),
        if updates.is_empty() { "NOTHING".into() } else { format!("UPDATE SET {}", updates.join(", ")) }
    )
}

/// `fresh`: the entity's only op is its create, so it has no derived rows to clear yet.
fn authors(conn: &Connection, table: &str, key: &str, id: &str, a: Option<&Value>, fresh: bool) -> anyhow::Result<()> {
    if !fresh {
        exec(conn, &format!("DELETE FROM {table} WHERE {key} = ?1"), [id])?;
    }
    for (i, m) in a.and_then(Value::as_array).into_iter().flatten().enumerate() {
        if let Some(m) = m.as_str() {
            exec(
                conn,
                &format!("INSERT OR IGNORE INTO {table} ({key}, member_id, position) VALUES (?1, ?2, ?3)"),
                params![id, m, i as i64],
            )?;
        }
    }
    Ok(())
}

/// Authors, segments (D-045), mentions and the FTS index for a message.
fn item_attachments(
    conn: &Connection,
    owner_type: &str,
    owner_id: &str,
    ids: Option<&Value>,
    fresh: bool,
) -> anyhow::Result<()> {
    if !fresh {
        exec(
            conn,
            "DELETE FROM item_attachment WHERE owner_type = ?1 AND owner_id = ?2",
            params![owner_type, owner_id],
        )?;
    }
    for (position, id) in ids.and_then(Value::as_array).into_iter().flatten().enumerate() {
        if let Some(id) = id.as_str() {
            exec(
                conn,
                "INSERT OR IGNORE INTO item_attachment(owner_type, owner_id, attachment_id, position) VALUES (?1, ?2, ?3, ?4)",
                params![owner_type, owner_id, id, position as i64],
            )?;
        }
    }
    Ok(())
}

const AUTHOR_INSERT: &str = "INSERT OR IGNORE INTO message_author (message_id, member_id, position) VALUES";
const SEGMENT_INSERT: &str = "INSERT INTO message_segment (message_id, idx, offset_u16, length_u16, text) VALUES";
const SEGMENT_AUTHOR_INSERT: &str =
    "INSERT OR IGNORE INTO message_segment_author (message_id, idx, member_id, position) VALUES";
const MENTION_INSERT: &str = "INSERT OR IGNORE INTO mention (source_type, source_id, target_type, target_id) VALUES";
const ATTACHMENT_INSERT: &str =
    "INSERT OR IGNORE INTO item_attachment (owner_type, owner_id, attachment_id, position) VALUES";

fn message_extras(conn: &Connection, id: &str, rows: &MessageRows, fresh: bool) -> anyhow::Result<()> {
    if !fresh {
        exec(conn, "DELETE FROM message_author WHERE message_id = ?1", [id])?;
        exec(conn, "DELETE FROM message_segment WHERE message_id = ?1", [id])?;
        exec(conn, "DELETE FROM message_segment_author WHERE message_id = ?1", [id])?;
        exec(conn, "DELETE FROM mention WHERE source_type = 'message' AND source_id = ?1", [id])?;
        exec(conn, "DELETE FROM item_attachment WHERE owner_type = 'message' AND owner_id = ?1", [id])?;
    }
    for (m, i) in &rows.authors {
        exec(conn, &format!("{AUTHOR_INSERT} (?1, ?2, ?3)"), params![id, m, i])?;
    }
    for (i, off, len, text) in &rows.segments {
        exec(conn, &format!("{SEGMENT_INSERT} (?1, ?2, ?3, ?4, ?5)"), params![id, i, off, len, text])?;
    }
    for (i, m, p) in &rows.segment_authors {
        exec(conn, &format!("{SEGMENT_AUTHOR_INSERT} (?1, ?2, ?3, ?4)"), params![id, i, m, p])?;
    }
    for (tt, target) in &rows.mentions {
        exec(conn, &format!("{MENTION_INSERT} ('message', ?1, ?2, ?3)"), params![id, tt, target])?;
    }
    for (a, p) in &rows.attachments {
        exec(conn, &format!("{ATTACHMENT_INSERT} ('message', ?1, ?2, ?3)"), params![id, a, p])?;
    }
    // FTS keeps its own copy keyed by the message rowid; replace it (deleted messages drop out).
    // A rebuild fills the index in one pass at the end instead.
    if REBUILDING.with(std::cell::Cell::get) {
        return Ok(());
    }
    let rowid: Option<i64> =
        conn.prepare_cached("SELECT rowid FROM message WHERE id = ?1")?.query_row([id], |r| r.get(0)).optional()?;
    if let Some(rowid) = rowid {
        if !fresh {
            exec(conn, "DELETE FROM message_fts WHERE rowid = ?1", [rowid])?;
        }
        exec(
            conn,
            "INSERT INTO message_fts(rowid, text, cw) SELECT rowid, text, coalesce(cw, '') FROM message WHERE rowid = ?1 AND deleted_at IS NULL",
            [rowid],
        )?;
    }
    Ok(())
}

/// A post's row in `post_fts` (title, text and tags), what `GET /search/posts` matches. Like
/// `message_fts` it keeps its own copy keyed by the post's rowid; deleted posts drop out.
/// A rebuild fills it in one pass at the end instead.
const POST_FTS_FILL: &str = "INSERT INTO post_fts(rowid, title, text, tags)
     SELECT rowid, coalesce(title, ''), text,
            coalesce((SELECT group_concat(value, ' ') FROM json_each(CASE WHEN json_valid(tags) THEN tags ELSE '[]' END)), '')
     FROM post WHERE deleted_at IS NULL";

fn post_search(conn: &Connection, id: &str, fresh: bool) -> anyhow::Result<()> {
    if REBUILDING.with(std::cell::Cell::get) {
        return Ok(());
    }
    let rowid: Option<i64> =
        conn.prepare_cached("SELECT rowid FROM post WHERE id = ?1")?.query_row([id], |r| r.get(0)).optional()?;
    if let Some(rowid) = rowid {
        if !fresh {
            exec(conn, "DELETE FROM post_fts WHERE rowid = ?1", [rowid])?;
        }
        exec(conn, &format!("{POST_FTS_FILL} AND rowid = ?1"), [rowid])?;
    }
    Ok(())
}

/// Effective parents with the cycle guard (SYNC.md §5.3): in every cycle, the edge whose
/// `parent_id` clock is highest is ignored.
fn group_parents(conn: &Connection, account: &str) -> anyhow::Result<()> {
    let mut st = conn.prepare("SELECT id, parent_id, clocks FROM member_group WHERE account_id = ?1")?;
    let rows: Vec<(String, Option<String>, String)> =
        st.query_map([account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
    let mut parent: HashMap<String, (String, String)> = HashMap::new(); // id → (parent, clock)
    for (id, p, clocks) in &rows {
        if let Some(p) = p.clone().filter(|p| !p.is_empty()) {
            let c = serde_json::from_str::<Value>(clocks)
                .ok()
                .and_then(|v| v.get("parent_id").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_default();
            parent.insert(id.clone(), (p, c));
        }
    }
    let mut effective: HashMap<String, Option<String>> =
        rows.iter().map(|(id, p, _)| (id.clone(), p.clone())).collect();
    // repeatedly find a cycle and cut its newest edge
    loop {
        let mut cut: Option<String> = None;
        'outer: for start in parent.keys() {
            let mut seen = vec![start.clone()];
            let mut cur = start.clone();
            while let Some((p, _)) = parent.get(&cur) {
                if let Some(pos) = seen.iter().position(|s| s == p) {
                    let cycle = &seen[pos..];
                    cut = cycle.iter().max_by(|a, b| parent[*a].1.cmp(&parent[*b].1).then(a.cmp(b))).cloned();
                    break 'outer;
                }
                seen.push(p.clone());
                cur = p.clone();
            }
        }
        match cut {
            Some(id) => {
                parent.remove(&id);
                effective.insert(id, None);
            }
            None => break,
        }
    }
    for (id, p) in effective {
        exec(conn, "UPDATE member_group SET effective_parent_id = ?2 WHERE id = ?1", params![id, p])?;
    }
    Ok(())
}

// ─── element sets ────────────────────────────────────────────────────────────

/// (table, key columns from entity/payload, clock columns)
/// Key columns with their source (`"@"` = entity id, else a payload field), and the add/remove
/// clock columns.
type SetShape = (&'static [(&'static str, &'static str)], (&'static str, &'static str));

fn set_shape(table: &str) -> Option<SetShape> {
    // (column, source): source "@" = entity id, otherwise a payload field
    Some(match table {
        "group_membership" => (&[("group_id", "@"), ("member_id", "member_id")], ("added_hlc", "removed_hlc")),
        "space_member" => (&[("space_id", "@"), ("account_id", "account_id")], ("joined_hlc", "left_hlc")),
        "reaction" => (
            &[
                ("target_type", "target_type"),
                ("target_id", "target_id"),
                ("emoji", "emoji"),
                ("member_id", "member_id"),
            ],
            ("added_hlc", "removed_hlc"),
        ),
        "highlight" => {
            (&[("profile_member_id", "profile_member_id"), ("post_id", "post_id")], ("added_hlc", "removed_hlc"))
        }
        "member_list_item" => (&[("list_id", "@"), ("member_id", "member_id")], ("added_hlc", "removed_hlc")),
        "bucket_assignment" => {
            (&[("bucket_id", "@"), ("follower_account_id", "follower_account_id")], ("added_hlc", "removed_hlc"))
        }
        _ => return None,
    })
}

fn element_set(conn: &Connection, table: &str, o: &Op) -> anyhow::Result<()> {
    let Some((keys, (add_col, rem_col))) = set_shape(table) else { return Ok(()) };
    let key_of = |x: &Op| -> Vec<String> {
        keys.iter()
            .map(|(_, src)| {
                if *src == "@" {
                    x.entity().unwrap_or("").to_string()
                } else {
                    x.payload.get(*src).and_then(Value::as_str).unwrap_or("").to_string()
                }
            })
            .collect()
    };
    let want = key_of(o);
    // All adds and removes of the same element: same entity, same table, same key. Only those:
    // `space.set_role` shares the table, and counting it as a remove made a rebuild drop every
    // member whose role had been changed.
    let kinds: Vec<&str> = op::CATALOGUE
        .iter()
        .filter(|s| s.table == table && matches!(s.action, Action::SetAdd | Action::SetRemove))
        .map(|s| s.kind)
        .collect();
    let ops: Vec<Op> = oplog::for_entity_of_kinds(conn, o.entity().unwrap_or(""), &kinds)?
        .into_iter()
        .filter(|x| key_of(x) == want)
        .collect();
    let mut e = SetElem::default();
    for x in &ops {
        if op::spec(&x.kind).is_some_and(|s| s.action == Action::SetAdd) { e.add(x.hlc) } else { e.remove(x.hlc) }
    }
    let mut names: Vec<String> = keys.iter().map(|(c, _)| c.to_string()).collect();
    let mut values: Vec<Sql> = want.iter().map(|k| Sql::Text(k.clone())).collect();
    names.push(add_col.into());
    values.push(e.added.map(|h| Sql::Text(h.to_string())).unwrap_or(Sql::Null));
    names.push(rem_col.into());
    values.push(e.removed.map(|h| Sql::Text(h.to_string())).unwrap_or(Sql::Null));
    if table == "highlight" {
        names.push("added_by_member".into());
        values.push(o.member_id.clone().map(Sql::Text).unwrap_or(Sql::Null));
    }
    // D-133: when the account's current stretch in the space began, by the server's clock: the
    // earliest join received after its latest leave (all from the log, so a rebuild agrees)
    if table == "space_member" {
        let joined_at = e.is_present().then(|| {
            ops.iter()
                .filter(|x| x.kind == "space.join" && e.removed.is_none_or(|r| x.hlc > r))
                .filter_map(|x| x.received_at)
                .min()
        });
        names.push("joined_at".into());
        values.push(joined_at.flatten().map(Sql::Integer).unwrap_or(Sql::Null));
    }
    let key_cols: Vec<&str> = keys.iter().map(|(c, _)| *c).collect();
    upsert(conn, table, &key_cols, &names, &values)?;
    if table == "space_member" {
        space_access(conn, o, &want[1], e.is_present())?;
    }
    Ok(())
}

/// After a channel is created, every account-target override on it is asked whether it now makes
/// that account a guest: `access::scope::refresh` joins `channel_permission` to `channel`, so an
/// override that arrived while the channel was unknown could grant nothing, and nothing else asked
/// again.
fn refresh_channel_guests(conn: &Connection, channel: &str) -> anyhow::Result<()> {
    let space: Option<Option<String>> =
        query_cached(conn, "SELECT space_id FROM channel WHERE id = ?1", [channel], |r| r.get(0)).optional()?;
    let Some(Some(space)) = space else { return Ok(()) };
    let accounts: Vec<String> = conn
        .prepare_cached("SELECT target_id FROM channel_permission WHERE channel_id = ?1 AND target_type = 'account'")?
        .query_map([channel], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for account in accounts {
        crate::access::scope::refresh(conn, &account, &space)?;
    }
    Ok(())
}

/// Space membership grants scope access — but only when the op's author may manage the space
/// (its owner, or the account joining a DM/space it created itself). Access ends when the owner
/// removes someone, or when someone leaves a shared space or DM themselves (M6.2); nobody loses
/// their own internal space, and the owner of a shared space can't strand it by leaving.
fn space_access(conn: &Connection, o: &Op, account: &str, present: bool) -> anyhow::Result<()> {
    let space = o.entity().unwrap_or("");
    let row: Option<(String, Option<String>)> =
        query_cached(conn, "SELECT owner_account_id, kind FROM space WHERE id = ?1", [space], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let (owner, kind) = row.map_or((None, None), |(o, k)| (Some(o), k));
    let author = o.account_id.clone().unwrap_or_default();
    // D-133: an account allowed to `invite` (an admin, or as the space's overrides say) brings
    // people in too; ingest has checked it may (access::write::judge)
    let manages = match &owner {
        Some(ow) => {
            *ow == author
                || (kind.as_deref() == Some("shared")
                    && crate::access::rights::can_space(conn, &author, space, "invite")?)
        }
        None => author == account,
    };
    let self_leave = !present
        && account == author
        && match kind.as_deref() {
            Some("dm") => true,
            Some("shared") => owner.as_deref() != Some(author.as_str()),
            _ => false,
        };
    if present && manages {
        crate::access::scope::grant(conn, account, &o.scope)?;
    } else if !present && ((manages && account != author) || self_leave) {
        crate::access::scope::revoke(conn, account, &o.scope)?;
        // still a guest of one of its channels?
        crate::access::scope::refresh(conn, account, space)?;
    }
    Ok(())
}

// ─── front ───────────────────────────────────────────────────────────────────

thread_local! {
    static FRONT_FAST_PATH: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Tests only: turn the one-step front path off on this thread (every front op refolds), to
/// compare against it.
#[doc(hidden)]
pub fn set_front_fast_path(on: bool) {
    FRONT_FAST_PATH.with(|c| c.set(on));
}

/// On the first legacy op of a rebuild the transaction already sees the entire (post-purge)
/// log. Write the same final timeline as a refold. Choices of resolution still replay in seq
/// order, including choices made before the first switch. Checkpoint accounts wait for the
/// final held pass in rebuild_on, as before.
fn rebuild_front(conn: &Connection, account: &str) -> anyhow::Result<bool> {
    if crate::held::has_checkpoint(conn, account)? {
        return Ok(true);
    }
    let mut ops = Vec::new();
    for o in crate::fronts::account_ops(conn, account)? {
        if let Ok(parsed) = FrontOp::from_op(&o) {
            // A future version can parse as a legacy payload without projecting on arrival.
            // Only an actual refold in its prefix would have included it.
            if !matches!(op::validate(&o), Ok(Known::Yes(_))) {
                return Ok(false);
            }
            ops.push(parsed);
        }
    }
    preserve_review_cards(conn, account, &ops)?;
    write_timeline(conn, account, &ops, false)?;
    Ok(true)
}

/// A card made before a correction survives it (D-037). The final fold covers every
/// pair whose time, retraction and outcome never changed. Only look back immediately
/// before an op that could change an earlier row, and only for cards, never SQL timelines.
/// A full switch supplies its whole outcome, even if older switches arrive later.
fn preserve_review_cards(conn: &Connection, account: &str, ops: &[FrontOp]) -> anyhow::Result<()> {
    use front::FrontAction::*;
    if ops.windows(2).all(|pair| pair[0].device_id == pair[1].device_id) {
        return Ok(());
    }
    let mut latest = i64::MIN;
    let mut has_delta = false;
    let mut moved = std::collections::HashSet::new();
    let mut written = std::collections::HashSet::new();
    let now = crate::now_ms();
    for (i, op) in ops.iter().enumerate() {
        let changes_prior = match &op.action {
            Retract(_) | Unretract(_) => true,
            Amend(a) => {
                // An amendment may precede its target. Bound all possible times without
                // deciding which amendment wins (the core fold does that).
                if let Some(at) = a.occurred_at {
                    moved.insert(a.target_op_id.as_str());
                    latest = latest.max(at);
                }
                true
            }
            Switch(_) | Add(_) | Remove(_) | Update(_) => {
                // A late arrival may change a later add/remove/update's resulting front.
                let late = op.occurred_at <= latest || moved.contains(op.id.as_str());
                latest = latest.max(op.occurred_at);
                let check = has_delta && late;
                has_delta |= !matches!(op.action, Switch(_));
                check
            }
        };
        if changes_prior {
            let prefix = &ops[..i];
            for card in front::reviews(prefix, &front::fold(prefix), front::DEFAULT_REVIEW_WINDOW_MS) {
                if written.insert(card.id.clone()) {
                    insert_review(conn, account, &card, now)?;
                }
            }
        }
    }
    Ok(())
}

/// Re-project the account front after `o`: one fold step when it simply extends the timeline (a
/// live switch, the common case), else a full refold.
fn front_op(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    if !FRONT_FAST_PATH.with(std::cell::Cell::get) || !append_front(conn, o)? {
        account_front(conn, &o.scope)?;
    }
    Ok(())
}

fn insert_switch(conn: &Connection, account: &str, s: &front::SwitchRow) -> anyhow::Result<()> {
    let mut ins = conn.prepare_cached(
        "INSERT INTO switch (id, account_id, kind, occurred_at, tz_offset_min, device_id, based_on, entries,
            resulting_front, note, notify, was_offline, retracted, amended)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
    )?;
    ins.execute(params![
        s.id,
        account,
        s.kind,
        s.occurred_at,
        s.tz_offset_min,
        s.device_id,
        s.based_on,
        serde_json::to_string(&s.entries)?,
        serde_json::to_string(&s.resulting_front)?,
        s.note,
        serde_json::to_value(s.notify)?.as_str().unwrap_or("default"),
        s.was_offline,
        s.retracted,
        s.amended,
    ])?;
    Ok(())
}

fn insert_interval(conn: &Connection, account: &str, i: &front::Interval) -> anyhow::Result<()> {
    let mut ins = conn.prepare_cached(
        "INSERT INTO front_interval (id, account_id, subject_type, subject_id, level, is_primary, position,
            start_at, end_at, start_switch_id, end_switch_id, start_tz_offset_min)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    )?;
    ins.execute(params![
        i.id,
        account,
        i.subject_type.as_str(),
        i.subject_id,
        i.level.as_str(),
        i.is_primary,
        i.position as i64,
        i.start_at,
        i.end_at,
        i.start_switch_id,
        i.end_switch_id,
        i.start_tz_offset_min,
    ])?;
    Ok(())
}

/// Intervals from `front_interval`: the open ones, or (with `open_only` false) also every closed
/// one that ends after `after`.
fn load_intervals(
    conn: &Connection,
    account: &str,
    open_only: bool,
    after: i64,
) -> anyhow::Result<Vec<front::Interval>> {
    let mut st = conn.prepare_cached(
        "SELECT id, subject_type, subject_id, level, is_primary, position, start_at, end_at, start_switch_id,
                end_switch_id, start_tz_offset_min
         FROM front_interval WHERE account_id = ?1 AND end_at IS NULL
         UNION ALL
         SELECT id, subject_type, subject_id, level, is_primary, position, start_at, end_at, start_switch_id,
                end_switch_id, start_tz_offset_min
         FROM front_interval WHERE ?2 = 0 AND account_id = ?1 AND end_at > ?3",
    )?;
    type Raw = (String, String, String, String, bool, i64, i64, Option<i64>, String, Option<String>, i32);
    let rows: Vec<Raw> = st
        .query_map(params![account, open_only, after], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
                r.get(10)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for (id, st, sid, level, primary, pos, start, end, start_sw, end_sw, tz) in rows {
        out.push(front::Interval {
            id,
            subject_type: serde_json::from_value(Value::String(st))?,
            subject_id: sid,
            level: serde_json::from_value(Value::String(level))?,
            is_primary: primary,
            position: pos as usize,
            start_at: start,
            end_at: end,
            start_switch_id: start_sw,
            end_switch_id: end_sw,
            start_tz_offset_min: tz,
        });
    }
    Ok(out)
}

/// Write `front_daily` for the local days from the one starting at `from_day_start` (the UTC
/// instant of a local midnight), replacing what was there; `None` rewrites every day.
fn write_daily(conn: &Connection, account: &str, tz: i32, from_day_start: Option<i64>) -> anyhow::Result<()> {
    const DAY: i64 = 86_400_000;
    let now = crate::now_ms();
    let intervals = match from_day_start {
        None => {
            exec(conn, "DELETE FROM front_daily WHERE account_id = ?1", [account])?;
            load_intervals(conn, account, false, i64::MIN)?
        }
        Some(t0) => {
            let day = front::civil_date((t0 + i64::from(tz) * 60_000).div_euclid(DAY));
            exec(conn, "DELETE FROM front_daily WHERE account_id = ?1 AND day >= ?2", params![account, day])?;
            // only what falls on those days: daily() splits at the same local midnights
            let mut v = load_intervals(conn, account, false, t0)?;
            for iv in &mut v {
                iv.start_at = iv.start_at.max(t0);
            }
            v
        }
    };
    let mut ins = conn.prepare_cached(
        "INSERT INTO front_daily (account_id, day, subject_type, subject_id, level, seconds, as_primary_seconds)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for d in front::daily(&intervals, now, |_| tz) {
        ins.execute(params![
            account,
            d.day,
            d.subject_type.as_str(),
            d.subject_id,
            d.level.as_str(),
            d.seconds,
            d.as_primary_seconds
        ])?;
    }
    Ok(())
}

/// The fast path of [`front_op`]: `o` is a switch-like op that sorts after every folded one and
/// that nothing amends or retracts yet, so the fold needs only one more step (`front::append`,
/// property-tested against `fold`). Returns false when a full refold is needed instead.
fn append_front(conn: &Connection, o: &Op) -> anyhow::Result<bool> {
    const DAY: i64 = 86_400_000;
    let Some(account) = account_of(&o.scope) else { return Ok(false) };
    if crate::held::has_checkpoint(conn, account)?
        && crate::held::load_ledger(conn, account)?.is_some_and(|l| l.mask.out.contains(&o.id))
    {
        return Ok(false);
    }
    let Ok(fo) = FrontOp::from_op(o) else { return Ok(false) };
    // the last row in fold order: time, then HLC, then id
    let last: Option<(i64, i32, String)> = conn
        .prepare_cached(
            "SELECT s.occurred_at, s.tz_offset_min, s.resulting_front FROM switch s JOIN op ON op.id = s.id
             WHERE s.account_id = ?1 AND s.occurred_at = (SELECT max(occurred_at) FROM switch WHERE account_id = ?1)
             ORDER BY op.hlc DESC, s.id DESC LIMIT 1",
        )?
        .query_row([account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    if last.as_ref().is_some_and(|(at, _, _)| *at >= fo.occurred_at) {
        return Ok(false);
    }
    let targeted: bool = conn
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM op WHERE kind IN ('front.retract', 'front.unretract', 'front.amend')
               AND +scope = ?1 AND status = 'applied' AND json_extract(payload, '$.target_op_id') = ?2
               AND seq <= ?3)",
        )?
        .query_row(params![o.scope, o.id, REPLAYED_UPTO.with(std::cell::Cell::get)], |r| r.get(0))?;
    if targeted {
        return Ok(false);
    }
    let current: front::Front = match &last {
        Some((_, _, f)) => serde_json::from_str(f)?,
        None => Vec::new(),
    };
    let open = load_intervals(conn, account, true, 0)?;
    let earliest_open = open.iter().map(|i| i.start_at).min();
    let Some(a) = front::append(&current, open, &fo) else { return Ok(false) };

    insert_switch(conn, account, &a.row)?;
    for c in &a.closed {
        exec(
            conn,
            "UPDATE front_interval SET end_at = ?2, end_switch_id = ?3 WHERE id = ?1",
            params![c.id, c.end_at, c.end_switch_id],
        )?;
    }
    for n in &a.opened {
        insert_interval(conn, account, n)?;
    }

    // Daily totals change from the first day of anything open until now; every day if the
    // offset moved (days are local to the latest switch's offset). A rebuild writes them once
    // at the end instead ([`rebuild_daily`]).
    let tz = fo.tz_offset_min;
    let rebuilding = REBUILDING.with(std::cell::Cell::get);
    if rebuilding {
        // rebuild_daily
    } else if last.as_ref().is_none_or(|(_, prev, _)| *prev != tz) {
        write_daily(conn, account, tz, None)?;
    } else {
        let from = earliest_open.map_or(fo.occurred_at, |e| e.min(fo.occurred_at));
        let off = i64::from(tz) * 60_000;
        write_daily(conn, account, tz, Some((from + off).div_euclid(DAY) * DAY - off))?;
    }

    // review cards pair the new switch with the earlier ones inside the window
    let now = crate::now_ms();
    let earlier: Vec<(String, String)> = {
        let mut st = conn.prepare_cached(
            "SELECT id, resulting_front FROM switch WHERE account_id = ?1 AND retracted = 0 AND id <> ?2
               AND occurred_at >= ?3",
        )?;
        st.query_map(params![account, fo.id, fo.occurred_at - front::DEFAULT_REVIEW_WINDOW_MS], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<Result<_, _>>()?
    };
    for (id, f) in earlier {
        let Some(other) = oplog::by_id(conn, &id)?.and_then(|op| FrontOp::from_op(&op).ok()) else { continue };
        let other_front: front::Front = serde_json::from_str(&f)?;
        if let Some(r) = front::review_of((&other, &other_front), (&fo, &a.row.resulting_front)) {
            insert_review(conn, account, &r, now)?;
        }
    }
    Ok(true)
}

/// Daily totals of every account with switches, for the end of a rebuild: what the last front op
/// of each would have written (days local to its latest switch's offset), done once instead of
/// per switch. Closed days don't depend on when they're written, and open ones are cut at "now".
fn rebuild_daily(conn: &Connection) -> anyhow::Result<()> {
    let accounts: Vec<(String, i32)> = conn
        .prepare(
            "SELECT s.account_id, s.tz_offset_min FROM switch s JOIN op ON op.id = s.id
             WHERE s.occurred_at = (SELECT max(occurred_at) FROM switch WHERE account_id = s.account_id)
             ORDER BY s.account_id, op.hlc DESC, s.id DESC",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut done = std::collections::HashSet::new();
    for (account, tz) in accounts {
        // the first row per account is its last switch in fold order (time, HLC, id)
        if done.insert(account.clone()) {
            write_daily(conn, &account, tz, None)?;
        }
    }
    Ok(())
}

/// Rewrite an account's switch log, intervals, daily totals and review cards from all its front
/// ops: a full refold, for amends, retracts and switches that arrive out of order.
pub fn account_front(conn: &Connection, scope: &str) -> anyhow::Result<()> {
    let Some(account) = account_of(scope) else { return Ok(()) };
    account_front_of(conn, account, &crate::fronts::account_ops(conn, account)?)
}

/// [`account_front`] for a caller that has read the account's front ops (`fronts::account_ops`).
pub(crate) fn account_front_of(conn: &Connection, account: &str, ops: &[Op]) -> anyhow::Result<()> {
    let upto = REPLAYED_UPTO.with(std::cell::Cell::get);
    let ledger = crate::held::load_ledger(conn, account)?;
    let held = ledger.is_some();
    let mask = ledger.map(|l| l.mask).unwrap_or_default();
    let ops: Vec<FrontOp> = ops
        .iter()
        .filter(|o| o.seq.is_none_or(|seq| seq <= upto) && !mask.out.contains(&o.id))
        .filter_map(|o| FrontOp::from_op(o).ok())
        .collect();
    write_timeline(conn, account, &ops, held)
}

fn write_timeline(conn: &Connection, account: &str, ops: &[FrontOp], held: bool) -> anyhow::Result<()> {
    let folded = front::fold(ops);
    exec(conn, "DELETE FROM switch WHERE account_id = ?1", [account])?;
    exec(conn, "DELETE FROM front_interval WHERE account_id = ?1", [account])?;
    for s in &folded.switches {
        insert_switch(conn, account, s)?;
    }
    for i in &folded.intervals {
        insert_interval(conn, account, i)?;
    }
    // Local days: the account's most recent UTC offset (no tz database in core; D-058 note).
    let tz = folded.switches.last().map(|s| s.tz_offset_min).unwrap_or(0);
    if !REBUILDING.with(std::cell::Cell::get) {
        write_daily(conn, account, tz, None)?;
    }
    let now = crate::now_ms();
    let reviews = front::reviews(ops, &folded, front::DEFAULT_REVIEW_WINDOW_MS);
    if held {
        // Which switches the fold takes changes with the ledger, so the cards are the fold's and no
        // others: one kept from an earlier ledger is a row no rebuild makes.
        let keep = serde_json::to_string(&reviews.iter().map(|r| &r.id).collect::<Vec<_>>())?;
        exec(
            conn,
            "DELETE FROM front_review WHERE account_id = ?1 AND id NOT IN (SELECT value FROM json_each(?2))",
            params![account, keep],
        )?;
    }
    for r in reviews {
        insert_review(conn, account, &r, now)?;
    }
    Ok(())
}

fn insert_review(conn: &Connection, account: &str, review: &front::Review, created_at: i64) -> anyhow::Result<()> {
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO front_review (id,account_id,switch_a,switch_b,created_at) VALUES (?1,?2,?3,?4,?5)",
        params![review.id, account, review.switch_a, review.switch_b, created_at],
    )?;
    if inserted != 0 {
        project_review_resolution(conn, account, &review.id)?;
    }
    Ok(())
}

fn project_review_resolution(conn: &Connection, account: &str, review: &str) -> anyhow::Result<()> {
    let choices = oplog::review_choices(conn, account, review, REPLAYED_UPTO.with(std::cell::Cell::get))?;
    let best = front::review_resolutions(account, &choices).get(review).copied();
    let resolution = best.and_then(front::review_resolution).map(|(_, r)| r);
    let mut clocks = chorus_core::lww::Clocks::default();
    if let Some(op) = best {
        clocks.0.insert("resolution".into(), op.hlc);
    }
    conn.execute(
        "UPDATE front_review SET resolution=?3,resolved_at=?4,clocks=?5 WHERE id=?1 AND account_id=?2",
        params![review, account, resolution, best.map(Op::time), clocks.to_json().to_string()],
    )?;
    Ok(())
}

/// One-time forward repair of derived cards. No operation or authored switch is changed.
pub(crate) fn repair_review_resolutions(conn: &Connection) -> anyhow::Result<()> {
    let cards: Vec<(String, String)> = conn
        .prepare("SELECT id,account_id FROM front_review")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, account) in cards {
        project_review_resolution(conn, &account, &id)?;
    }
    Ok(())
}

// ─── special kinds ───────────────────────────────────────────────────────────

/// Whether `o` is the write a fold keeps for one special field, judged against the winner already
/// stored on the projected row (`sql` selects that row's `(<field>_hlc, <field>_op)`). The core's
/// rule: `model::dedupe` applies the ops ascending by (hlc, id) and `lww::Clocks::wins` is a strict
/// `>`, so the greatest HLC wins and an equal HLC goes to the smallest op id. The stored clock is
/// parsed and compared as a clock, not as text, so the decision is in the core's terms; a row with
/// no recorded winner (a default value, or one written before 0028's backfill) loses to any write.
fn lww_beats(conn: &Connection, sql: &str, key: impl rusqlite::Params, o: &Op) -> anyhow::Result<bool> {
    let stored: Option<(Option<String>, Option<String>)> =
        conn.prepare_cached(sql)?.query_row(key, |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((Some(hlc), Some(id))) = stored else { return Ok(true) };
    let cur: chorus_core::hlc::Hlc =
        hlc.parse().map_err(|e| anyhow::anyhow!("stored winner clock {hlc:?} is not an HLC: {e}"))?;
    Ok(o.hlc > cur || (o.hlc == cur && o.id.as_str() < id.as_str()))
}

/// The op a fold keeps for one kind's field: the greatest HLC, and the smallest id on an equal
/// HLC. Used where a row is re-projected from the log ([`prepare`]) so the pair it stores is the
/// one the live projector would have reached.
fn winner_of<'a>(ops: &'a [Op], kind: &str) -> Option<&'a Op> {
    let mut best: Option<&Op> = None;
    for o in ops.iter().filter(|o| o.kind == kind) {
        if best.is_none_or(|b| o.hlc > b.hlc || (o.hlc == b.hlc && o.id < b.id)) {
            best = Some(o);
        }
    }
    best
}

fn special(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    let p = |k: &str| o.payload.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    match o.kind.as_str() {
        // ENCRYPTION §4.8 (E2a): one writer of the key tables, tolerant of rows stored unchecked
        "key.root" | "key.wrap" | "key.device" | "key.recovery" => crate::keys::project(conn, o),
        // IDENTITY §4.7 (I3a): LWW by canonical (HLC, id) on the remap row
        "remap.reverse" => crate::remap::project(conn, o),
        // D-548: the record of an unpacked plan part lives in the log only; nothing to project
        "remap.unpacked" => Ok(()),
        "message.pin" | "message.unpin" => entity(conn, "message", o.entity().unwrap_or("")),
        "follow.request" | "follow.accept" | "follow.end" | "follow.set_ceiling" | "follow.set_prefs" => {
            entity(conn, "follow", o.entity().unwrap_or(""))?;
            if o.kind == "follow.request" {
                exec(
                    conn,
                    "UPDATE follow SET target_account_id = ?2 WHERE id = ?1 AND target_account_id IS NULL",
                    params![o.entity(), p("target_account_id")],
                )?;
            }
            Ok(())
        }
        "field.set_value" => {
            lww_keyed(conn, o, "field_value", &[("member_id", p("member_id")), ("field_id", p("field_id"))], "value")
        }
        "poll.vote" => {
            let key = [
                ("poll_id", o.entity().unwrap_or("").to_string()),
                ("account_id", o.account_id.clone().unwrap_or_default()),
                ("member_id", p("member_id")),
            ];
            lww_keyed(conn, o, "poll_vote", &key, "choices")
        }
        "message.poll_tally" | "post.poll_tally" => {
            let key = [("poll_id", o.entity().unwrap_or("").to_string())];
            if !newer_than_stored(conn, "poll_tally", &key, o)? {
                return Ok(());
            }
            let names = ["poll_id", "counts", "voters", "hlc"].map(String::from);
            let values = [
                Sql::Text(key[0].1.clone()),
                Sql::Text(o.payload.get("counts").cloned().unwrap_or_else(|| serde_json::json!({})).to_string()),
                Sql::Integer(o.payload.get("voters").and_then(Value::as_i64).unwrap_or(0)),
                Sql::Text(o.hlc.to_string()),
            ];
            upsert(conn, "poll_tally", &["poll_id"], &names, &values)
        }
        // the earliest close wins in any order (D-136); there is no reopen
        "message.poll_close" | "post.poll_close" => {
            conn.prepare_cached(
                "INSERT INTO poll_close (poll_id, closed_at, hlc) VALUES (?1, ?2, ?3)
                 ON CONFLICT(poll_id) DO UPDATE SET closed_at = excluded.closed_at, hlc = excluded.hlc
                 WHERE excluded.closed_at < poll_close.closed_at",
            )?
            .execute(params![o.entity().unwrap_or(""), o.time(), o.hlc.to_string()])?;
            Ok(())
        }
        // LWW per (poll, account, member): the latest nudge of each member (D-136)
        "poll.nudge" => {
            let by = o.payload.get("by_member_id").and_then(Value::as_str);
            for member in o.payload.get("member_ids").and_then(Value::as_array).into_iter().flatten() {
                conn.prepare_cached(
                    "INSERT INTO poll_nudge (poll_id, account_id, member_id, nudged_at, by_member_id, hlc)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(poll_id, account_id, member_id) DO UPDATE SET nudged_at = excluded.nudged_at,
                       by_member_id = excluded.by_member_id, hlc = excluded.hlc
                     WHERE excluded.hlc > poll_nudge.hlc",
                )?
                .execute(params![
                    o.entity().unwrap_or(""),
                    o.account_id.as_deref().unwrap_or(""),
                    member.as_str().unwrap_or(""),
                    o.time(),
                    by,
                    o.hlc.to_string()
                ])?;
            }
            Ok(())
        }
        // D-132: who took a handover (LWW per message and member), as the core model keys it
        "handover.ack" => {
            let key = [("message_id", o.entity().unwrap_or("").to_string()), ("member_id", p("member_id"))];
            if newer_than_stored(conn, "handover_ack", &key, o)? {
                exec(
                    conn,
                    "INSERT INTO handover_ack (message_id, member_id, acked_at, hlc) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(message_id, member_id) DO UPDATE SET acked_at = excluded.acked_at, hlc = excluded.hlc",
                    params![key[0].1, key[1].1, o.time(), o.hlc.to_string()],
                )?;
            }
            Ok(())
        }
        // D-132: a tick on a handover's checklist (LWW per message and item)
        "checklist.set" => {
            let key = [("message_id", o.entity().unwrap_or("").to_string()), ("item_id", p("item_id"))];
            if newer_than_stored(conn, "checklist_item_state", &key, o)? {
                let done = o.payload.get("done").and_then(Value::as_bool).unwrap_or(false);
                exec(
                    conn,
                    "INSERT INTO checklist_item_state (message_id, item_id, done, member_id, hlc) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(message_id, item_id) DO UPDATE SET done = excluded.done,
                       member_id = excluded.member_id, hlc = excluded.hlc",
                    params![key[0].1, key[1].1, done, p("member_id"), o.hlc.to_string()],
                )?;
            }
            Ok(())
        }
        "pref.set" => project_pref(conn, o),
        "channel.set_permission" => {
            let key = [
                ("channel_id", o.entity().unwrap_or("").to_string()),
                ("target_type", p("target_type")),
                ("target_id", p("target_id")),
            ];
            let newer = newer_than_stored(conn, "channel_permission", &key, o)?;
            if newer {
                let allow = o.payload.get("allow").cloned().unwrap_or(Value::Array(vec![]));
                let deny = o.payload.get("deny").cloned().unwrap_or(Value::Array(vec![]));
                let mut names: Vec<String> = key.iter().map(|(c, _)| c.to_string()).collect();
                let mut vals: Vec<Sql> = key.iter().map(|(_, v)| Sql::Text(v.clone())).collect();
                names.extend(["allow".into(), "deny".into(), "hlc".into(), "let_in_at".into()]);
                vals.extend([Sql::Text(allow.to_string()), Sql::Text(deny.to_string()), Sql::Text(o.hlc.to_string())]);
                vals.push(crate::access::let_in::after(conn, o)?.map_or(Sql::Null, Sql::Integer)); // D-454
                upsert(conn, "channel_permission", &["channel_id", "target_type", "target_id"], &names, &vals)?;
                // an account override can make an outside account a guest of the space (`access::rights`)
                if p("target_type") == "account"
                    && let Some(space) = query_cached(
                        conn,
                        "SELECT space_id FROM channel WHERE id = ?1",
                        [o.entity().unwrap_or("")],
                        |r| r.get::<_, Option<String>>(0),
                    )
                    .optional()?
                    .flatten()
                {
                    crate::access::scope::refresh(conn, &p("target_id"), &space)?;
                }
            }
            Ok(())
        }
        // D-133: overrides for the whole space. Unlike a channel's, an account override here never
        // makes an outsider a guest: the space levels apply to present members only (`access::rights`).
        "space.set_permission" => {
            let key = [
                ("space_id", o.entity().unwrap_or("").to_string()),
                ("target_type", p("target_type")),
                ("target_id", p("target_id")),
            ];
            if newer_than_stored(conn, "space_permission", &key, o)? {
                let allow = o.payload.get("allow").cloned().unwrap_or(Value::Array(vec![]));
                let deny = o.payload.get("deny").cloned().unwrap_or(Value::Array(vec![]));
                let mut names: Vec<String> = key.iter().map(|(c, _)| c.to_string()).collect();
                let mut vals: Vec<Sql> = key.iter().map(|(_, v)| Sql::Text(v.clone())).collect();
                names.extend(["allow".into(), "deny".into(), "hlc".into()]);
                vals.extend([Sql::Text(allow.to_string()), Sql::Text(deny.to_string()), Sql::Text(o.hlc.to_string())]);
                upsert(conn, "space_permission", &["space_id", "target_type", "target_id"], &names, &vals)?;
            }
            Ok(())
        }
        // D-133: what the writing account shares in the space, LWW per field like the core model
        "space.set_sharing" => {
            let (space, account) = (o.entity().unwrap_or(""), o.account_id.as_deref().unwrap_or(""));
            let stored: Option<String> = query_cached(
                conn,
                "SELECT clocks FROM space_sharing WHERE space_id = ?1 AND account_id = ?2",
                params![space, account],
                |r| r.get(0),
            )
            .optional()?;
            let mut clocks = chorus_core::lww::Clocks::from_json(
                &stored.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null),
            );
            let payload: serde_json::Map<String, Value> = o
                .payload_obj()
                .into_iter()
                .flatten()
                .filter(|(k, _)| op::SHARING_FIELDS.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let won = chorus_core::lww::apply_fields(&mut clocks, o.hlc, &payload);
            exec(
                conn,
                "INSERT OR IGNORE INTO space_sharing(space_id, account_id) VALUES (?1, ?2)",
                params![space, account],
            )?;
            let mut sets = vec!["clocks = ?1".to_string()];
            let mut vals = vec![Sql::Text(clocks.to_json().to_string())];
            for (k, v) in &won {
                vals.push(to_sql(v));
                sets.push(format!("{k} = ?{}", vals.len()));
            }
            vals.push(Sql::Text(space.to_string()));
            vals.push(Sql::Text(account.to_string()));
            let n = vals.len();
            exec(
                conn,
                &format!(
                    "UPDATE space_sharing SET {} WHERE space_id = ?{} AND account_id = ?{n}",
                    sets.join(", "),
                    n - 1
                ),
                params_from_iter(vals),
            )?;
            Ok(())
        }
        // A role assignment, a role definition and a highlight's sort key are per-field LWW in the
        // core model, decided by (HLC, op id) and not by arrival: `model::dedupe` applies the ops
        // ascending by (hlc, id) and `lww::Clocks::wins` is a strict `>`, so the greatest HLC wins
        // and an equal HLC goes to the SMALLEST op id (Astra's finding: an equal-clock role denial
        // with the smaller id lost to a grant that happened to arrive first, so a rename's refold
        // widened access). The winner's clock and id are on the projected row (migration 0028),
        // so this reads one row and never scans the log.
        "space.set_role" => {
            if lww_beats(
                conn,
                "SELECT role_hlc, role_op FROM space_member WHERE space_id = ?1 AND account_id = ?2",
                params![o.entity().unwrap_or(""), p("account_id")],
                o,
            )? {
                // `INSERT .. ON CONFLICT`, not an UPDATE: the assignment can arrive before the
                // `space.join` it belongs to (an offline device), and an UPDATE with no row lost it
                // until a later op rewrote the role. The placeholder is not a member (`joined_hlc`
                // stays NULL, so `is_present` is 0) and grants no `scope_access`; the join fills the
                // same row in, and `element_set` only writes the clock columns, so the role stays.
                exec(
                    conn,
                    "INSERT INTO space_member (space_id, account_id, role, role_hlc, role_op)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(space_id, account_id) DO UPDATE SET
                       role = excluded.role, role_hlc = excluded.role_hlc, role_op = excluded.role_op",
                    params![o.entity().unwrap_or(""), p("account_id"), p("role"), o.hlc.to_string(), o.id],
                )?;
            }
            Ok(())
        }
        "space.set_roles" => {
            if lww_beats(
                conn,
                "SELECT roles_hlc, roles_op FROM space WHERE id = ?1",
                params![o.entity().unwrap_or("")],
                o,
            )? {
                exec(
                    conn,
                    "UPDATE space SET roles = ?2, roles_hlc = ?3, roles_op = ?4 WHERE id = ?1",
                    params![
                        o.entity(),
                        o.payload.get("roles").cloned().unwrap_or_default().to_string(),
                        o.hlc.to_string(),
                        o.id
                    ],
                )?;
            }
            Ok(())
        }
        "front.review_resolve" => {
            if let Some(account) = account_of(&o.scope) {
                project_review_resolution(conn, account, &p("review_id"))?;
            }
            Ok(())
        }
        "read.mark" | "read.set" => read_state(conn, o),
        // LWW per (profile, post) in the core model; only a reorder, never a visibility input, but
        // the same rule and the same stored winner as the two above.
        "highlight.reorder" => {
            if lww_beats(
                conn,
                "SELECT sort_hlc, sort_op FROM highlight WHERE profile_member_id = ?1 AND post_id = ?2",
                params![p("profile_member_id"), p("post_id")],
                o,
            )? {
                // Same placeholder rule as a role: a reorder can arrive before its
                // `highlight.add`, and an UPDATE with no row lost the sort key.
                exec(
                    conn,
                    "INSERT INTO highlight (profile_member_id, post_id, sort_key, sort_hlc, sort_op)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(profile_member_id, post_id) DO UPDATE SET
                       sort_key = excluded.sort_key, sort_hlc = excluded.sort_hlc, sort_op = excluded.sort_op",
                    params![p("profile_member_id"), p("post_id"), p("sort_key"), o.hlc.to_string(), o.id],
                )?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn project_pref(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    let account = o.account_id.clone().unwrap_or_default();
    let device = o.payload.get("device").and_then(Value::as_str).unwrap_or("").to_string();
    let key = o.payload.get("key").and_then(Value::as_str).unwrap_or("").to_string();
    if !lww_beats(
        conn,
        "SELECT hlc, op_id FROM pref WHERE account_id = ?1 AND device_id = ?2 AND key = ?3",
        params![account, device, key],
        o,
    )? {
        return Ok(());
    }
    let val = o.payload.get("value").cloned().unwrap_or(Value::Null).to_string();
    exec(
        conn,
        "INSERT INTO pref (account_id, device_id, key, value, hlc, op_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(account_id, device_id, key) DO UPDATE SET
           value = excluded.value, hlc = excluded.hlc, op_id = excluded.op_id",
        params![account, device, key, val, o.hlc.to_string(), o.id],
    )?;
    Ok(())
}

fn newer_than_stored(conn: &Connection, table: &str, key: &[(&str, String)], o: &Op) -> anyhow::Result<bool> {
    let cond: Vec<String> = key.iter().enumerate().map(|(i, (c, _))| format!("{c} = ?{}", i + 1)).collect();
    let cur: Option<String> = query_cached(
        conn,
        &format!("SELECT hlc FROM {table} WHERE {}", cond.join(" AND ")),
        params_from_iter(key.iter().map(|(_, v)| v)),
        |r| r.get(0),
    )
    .optional()?;
    Ok(cur.is_none_or(|c| o.hlc.to_string() > c))
}

fn lww_keyed(conn: &Connection, o: &Op, table: &str, key: &[(&str, String)], field: &str) -> anyhow::Result<()> {
    if !newer_than_stored(conn, table, key, o)? {
        return Ok(());
    }
    let mut names: Vec<String> = key.iter().map(|(c, _)| c.to_string()).collect();
    let mut vals: Vec<Sql> = key.iter().map(|(_, v)| Sql::Text(v.clone())).collect();
    names.push(field.into());
    vals.push(Sql::Text(o.payload.get(field).cloned().unwrap_or(Value::Null).to_string()));
    names.push("hlc".into());
    vals.push(Sql::Text(o.hlc.to_string()));
    let key_cols: Vec<&str> = key.iter().map(|(c, _)| *c).collect();
    upsert(conn, table, &key_cols, &names, &vals)
}

#[derive(Clone, Copy)]
struct ReadStateKey<'a> {
    channel: &'a str,
    account: &'a str,
    reader: &'a str,
}

struct StoredReadState {
    best: Option<model::ReadMark>,
    manual: Option<model::ReadMark>,
    state_ok: bool,
}

fn stored_read_mark(at: Option<i64>, id: Option<String>, hlc: Option<String>) -> Option<model::ReadMark> {
    Some((at?, id?, hlc?.parse().ok()?))
}

fn next_read_marks(
    conn: &Connection,
    key: ReadStateKey<'_>,
    stored: Option<StoredReadState>,
    o: &Op,
) -> anyhow::Result<Option<(Option<model::ReadMark>, Option<model::ReadMark>)>> {
    let this = model::read_mark_of(o);
    match stored {
        // from before migration 0004: rebuild this key from the log
        Some(StoredReadState { state_ok: false, .. }) => Ok(Some(read_state_scan(conn, key)?)),
        Some(StoredReadState { best, manual, .. }) if o.kind == "read.mark" => {
            Ok(Some((model::read_best(best.into_iter().chain([this]), manual.as_ref()), manual)))
        }
        Some(StoredReadState { manual, .. }) if manual.as_ref().is_none_or(|m| this.2 > m.2) => {
            Ok(Some(read_state_scan(conn, key)?))
        }
        Some(_) => Ok(None),
        None if o.kind == "read.mark" => Ok(Some((Some(this), None))),
        None => Ok(Some((None, Some(this)))),
    }
}

/// Read states (SYNC.md §5.5): marks fold into the stored best mark; newer manual sets rescan.
fn read_state(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    let key = ReadStateKey {
        channel: o.payload.get("channel_id").and_then(Value::as_str).unwrap_or(""),
        account: o.account_id.as_deref().unwrap_or(""),
        reader: o.payload.get("reader_member_id").and_then(Value::as_str).unwrap_or(""),
    };
    let stored = query_cached(
        conn,
        "SELECT mark_at, mark_id, mark_hlc, set_at, set_id, set_hlc, state_ok FROM read_state
             WHERE channel_id = ?1 AND account_id = ?2 AND reader_member_id = ?3",
        params![key.channel, key.account, key.reader],
        |r| {
            Ok(StoredReadState {
                best: stored_read_mark(r.get(0)?, r.get(1)?, r.get(2)?),
                manual: stored_read_mark(r.get(3)?, r.get(4)?, r.get(5)?),
                state_ok: r.get(6)?,
            })
        },
    )
    .optional()?;
    let Some((best, manual)) = next_read_marks(conn, key, stored, o)? else { return Ok(()) };
    let Some(effective) = model::read_effective(best.clone(), manual.clone()) else { return Ok(()) };
    let parts = |m: &Option<model::ReadMark>| {
        (m.as_ref().map(|m| m.0), m.as_ref().map(|m| m.1.clone()), m.as_ref().map(|m| m.2.to_string()))
    };
    let ((ma, mi, mh), (sa, si, sh)) = (parts(&best), parts(&manual));
    exec(
        conn,
        "INSERT INTO read_state (channel_id, account_id, reader_member_id, last_read_message_id, last_read_message_at,
            mark_at, mark_id, mark_hlc, set_at, set_id, set_hlc, state_ok)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 1)
         ON CONFLICT(channel_id, account_id, reader_member_id) DO UPDATE SET
           last_read_message_id = excluded.last_read_message_id, last_read_message_at = excluded.last_read_message_at,
           mark_at = excluded.mark_at, mark_id = excluded.mark_id, mark_hlc = excluded.mark_hlc,
           set_at = excluded.set_at, set_id = excluded.set_id, set_hlc = excluded.set_hlc, state_ok = 1",
        params![key.channel, key.account, key.reader, effective.1, effective.0, ma, mi, mh, sa, si, sh],
    )?;
    Ok(())
}

/// Best mark and latest manual set for one read-state key, from every read op in the log.
fn read_state_scan(
    conn: &Connection,
    key: ReadStateKey<'_>,
) -> anyhow::Result<(Option<model::ReadMark>, Option<model::ReadMark>)> {
    let mut st = conn.prepare_cached(
        "SELECT id FROM op WHERE kind IN ('read.mark','read.set') AND account_id = ?1 AND status = 'applied'
            AND json_extract(payload, '$.channel_id') = ?2 AND coalesce(json_extract(payload, '$.reader_member_id'), '') = ?3",
    )?;
    let ids: Vec<String> =
        st.query_map(params![key.account, key.channel, key.reader], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let mut marks = Vec::new();
    let mut manual: Option<model::ReadMark> = None;
    for id in ids {
        let o = oplog::by_id(conn, &id)?.ok_or_else(|| anyhow::anyhow!("read op {id} disappeared during scan"))?;
        let m = model::read_mark_of(&o);
        if o.kind == "read.mark" {
            marks.push(m);
        } else if manual.as_ref().is_none_or(|cur| m.2 > cur.2) {
            manual = Some(m);
        }
    }
    Ok((model::read_best(marks, manual.as_ref()), manual))
}

// ─── rebuild ─────────────────────────────────────────────────────────────────

/// Tables `rebuild` clears (everything derived from the op log).
/// Derived tables that may also hold rows no op can rebuild (legacy post history whose source
/// ops are gone, D-107): a rebuild keeps them, and `post_history::write` drops them only once a
/// complete reconstruction from the log replaces them.
pub(crate) const RETAINED: &[&str] =
    &["post_revision", "identity_ledger_checkpoint", "front_held", "identity_ledger_win"];

pub(crate) const DERIVED: &[&str] = &[
    "scope_digest",
    // ACCESS-0 (D-448): the projector's invalidation counters, rebuilt empty (a cache may be cold).
    "identity_cache",
    "system",
    "member",
    "member_group",
    "group_membership",
    "custom_state",
    "field_def",
    "field_value",
    "poll_vote",
    "poll_tally",
    "poll_close",
    "poll_nudge",
    "switch",
    "front_interval",
    "front_daily",
    "front_review",
    "named_front_presence",
    "named_front_purpose",
    "named_front_purpose_config",
    "named_front",
    "front_layer",
    "front_system_cache",
    "space",
    "space_member",
    "channel",
    "channel_permission",
    "space_permission",
    "space_sharing",
    "handover_ack",
    "checklist_item_state",
    "message",
    "message_segment",
    "message_segment_author",
    "message_author",
    "message_revision",
    "reaction",
    "mention",
    "read_state",
    "attachment",
    "item_attachment",
    "post",
    "post_author",
    "post_revision",
    "post_revision_diff",
    "highlight",
    "relation_end",
    "relationship_type",
    "relationship",
    "member_list",
    "member_list_item",
    "feed",
    "bucket",
    "bucket_assignment",
    "follow",
    "draft",
    "stage",
    "pref",
    "custom_emoji",
    // E2a (ENCRYPTION §4.8): the projections of `key.root`, `key.wrap`, `key.device`, `key.recovery`.
    // `device_link` and `account.sealed_at`/`needs` are not projections (data_locations).
    "key_root",
    "key_roster",
    "key_wrap",
    "key_device",
    "key_recovery",
    // IDENTITY §3.3 (I3a): `remap.create` / `remap.reverse` (`remap::project`)
    "remap",
    "remap_entry",
    "remap_member",
    // IDENTITY §8 (I2a2a, D-544): durable held-evidence ledger (also in RETAINED)
    "identity_ledger_checkpoint",
    "front_held",
    "identity_ledger_win",
    // I2a2a S2: what followers and spaces may see of an account's fronts (`held::publication`); names
    "front_publication_cache",
];

/// Secondary indexes on derived tables that projecting never reads through (only the read APIs
/// do). A rebuild drops them for the replay and creates them again at the end (SPEC §9).
const BULK_INDEXES: &[&str] = &["message_channel_time", "message_reply", "message_author_member", "msa_member"];

thread_local! {
    /// The replay prefix for review choices and the opaque-history fallback.
    /// Ordinary legacy timelines recover earlier cards in preserve_review_cards.
    static REPLAYED_UPTO: std::cell::Cell<i64> = const { std::cell::Cell::new(i64::MAX) };
    /// Set while [`rebuild_timed`] replays the log on this thread.
    static REBUILDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// During a rebuild: the entity rows [`entity`] has projected (from all their ops) so far.
    static PROJECTED: std::cell::RefCell<std::collections::HashSet<(String, String)>> = Default::default();
    /// During a rebuild: the entities with more than one op for their own row (element-set ops
    /// aside). Any other entity's op is its only one, so it can be projected without reading it
    /// back from the log.
    static SINGLE_OP: std::cell::RefCell<Option<std::sync::Arc<std::collections::HashSet<String>>>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn is_rebuilding() -> bool {
    REBUILDING.with(std::cell::Cell::get)
}

/// Rebuild every projection from the op log (`chorus-server rebuild`).
/// A slice of the log for a rebuild: each op, with its entity's row when already prepared.
type Batch = Vec<(Op, Option<Option<Prepared>>)>;

/// For a rebuild's reader thread: the row of an entity whose create is its only op, as
/// [`after_insert`] would project it (`Some(None)`: nothing to write), or `None` to leave the op
/// to `after_insert`.
fn prepare_single(
    columns: &HashMap<String, Vec<String>>,
    multi: &std::collections::HashSet<String>,
    o: &Op,
) -> anyhow::Result<Option<Option<Prepared>>> {
    let Ok(Known::Yes(spec)) = op::validate(o) else { return Ok(None) };
    // a remap's rows are not its payload's columns (`remap::project`)
    if !op::creates(o) || spec.table == "remap" {
        return Ok(None);
    }
    let Some(cols) = columns.get(spec.table) else { return Ok(None) };
    match o.entity() {
        Some(id) if !id.is_empty() && !multi.contains(id) => Ok(Some(prepare(cols, spec.table, id, vec![o.clone()])?)),
        _ => Ok(None),
    }
}

/// Every table's writable columns ([`writable`]), for threads without a connection of their own.
fn all_writable(conn: &Connection) -> anyhow::Result<HashMap<String, Vec<String>>> {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut out = HashMap::new();
    for t in tables {
        let cols = writable(conn, &t)?;
        out.insert(t, cols.as_ref().clone());
    }
    Ok(out)
}

/// A rebuild's slice of the log (payloads still text), each op parsed and its row prepared where
/// [`prepare_single`] can, on up to `workers` threads (the order is kept).
fn prepare_batch(
    columns: &HashMap<String, Vec<String>>,
    multi: &std::collections::HashSet<String>,
    batch: Vec<(Op, String)>,
    workers: usize,
) -> anyhow::Result<Batch> {
    let each = |ops: Vec<(Op, String)>| -> anyhow::Result<Batch> {
        ops.into_iter()
            .map(|(mut o, payload)| {
                o.payload = oplog::parse_payload(&payload);
                let p = prepare_single(columns, multi, &o)?;
                Ok((o, p))
            })
            .collect()
    };
    if workers <= 1 || batch.len() < 64 {
        return each(batch);
    }
    let size = batch.len().div_ceil(workers);
    let mut parts = Vec::new();
    let mut rest = batch;
    while rest.len() > size {
        let tail = rest.split_off(size);
        parts.push(rest);
        rest = tail;
    }
    parts.push(rest);
    std::thread::scope(|s| {
        let handles: Vec<_> = parts.into_iter().map(|part| s.spawn(move || each(part))).collect();
        let mut out = Batch::new();
        for h in handles {
            out.extend(h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))?);
        }
        Ok(out)
    })
}

pub fn rebuild(conn: &mut Connection) -> anyhow::Result<u64> {
    rebuild_timed(conn, &mut |_, _| {})
}

/// Where an interrupted [`rebuild_swap`] left the database it was replacing.
pub fn set_aside_path(path: &std::path::Path) -> std::path::PathBuf {
    path.with_extension("db.before-rebuild")
}

fn db_parent_dir(path: &std::path::Path) -> &std::path::Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| std::path::Path::new("."))
}

/// Archived `chorus.db.before-rebuild-<ms>` copies beside `path` left after an interrupted swap.
pub fn archived_set_aside_copies(path: &std::path::Path) -> Vec<std::path::PathBuf> {
    let aside = set_aside_path(path);
    let Some(prefix) = aside.file_name().map(|n| format!("{}-", n.to_string_lossy())) else {
        return Vec::new();
    };
    let mut found: Vec<std::path::PathBuf> = std::fs::read_dir(db_parent_dir(path))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let candidate = entry.path();
            let name = entry.file_name();
            let is_file = std::fs::symlink_metadata(&candidate).is_ok_and(|m| m.file_type().is_file());
            (is_file && name.to_string_lossy().starts_with(&prefix)).then_some(candidate)
        })
        .collect();
    found.sort();
    found
}

fn verify_chorus_db_for_aside(conn: &Connection, file: &std::path::Path) -> anyhow::Result<(i64, Option<String>)> {
    let check: String = conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(|e| anyhow::anyhow!("{} is not a valid SQLite database ({e})", file.display()))?;
    anyhow::ensure!(check == "ok", "{} failed quick_check ({check})", file.display());
    let schema = crate::db::schema_version(conn)
        .map_err(|e| anyhow::anyhow!("{} has no readable Chorus schema ({e})", file.display()))?;
    anyhow::ensure!(
        schema > 0 && schema <= crate::db::MIGRATIONS.len(),
        "{} has no valid Chorus schema (version {schema})",
        file.display()
    );
    let ops: i64 = conn
        .query_row("SELECT count(*) FROM op", [], |r| r.get(0))
        .map_err(|e| anyhow::anyhow!("{} is missing a readable op table ({e})", file.display()))?;
    let instance_id = crate::db::meta(conn, "instance_id")
        .map_err(|e| anyhow::anyhow!("{} has no readable server_meta ({e})", file.display()))?;
    Ok((ops, instance_id))
}

fn archive_leftover_aside(
    live_conn: &Connection,
    path: &std::path::Path,
    aside: &std::path::Path,
) -> anyhow::Result<()> {
    let (live_ops, live_instance) = verify_chorus_db_for_aside(live_conn, path)
        .map_err(|e| anyhow::anyhow!("{e}; the previous database is at {}", aside.display()))?;
    let aside_valid_file = std::fs::symlink_metadata(aside).is_ok_and(|m| m.file_type().is_file() && m.len() > 0);
    anyhow::ensure!(
        aside_valid_file,
        "leftover {} is not a valid database; inspect it against {} before removing one",
        aside.display(),
        path.display()
    );
    let aside_conn = crate::backup::open_immutable_readonly(aside).map_err(|e| {
        anyhow::anyhow!(
            "could not open leftover {} ({e}); inspect it against {} before removing one",
            aside.display(),
            path.display()
        )
    })?;
    let (aside_ops, aside_instance) = verify_chorus_db_for_aside(&aside_conn, aside).map_err(|e| {
        anyhow::anyhow!("{e}; inspect {} against {} before removing one", aside.display(), path.display())
    })?;
    drop(aside_conn);
    anyhow::ensure!(
        live_instance == aside_instance,
        "{} belongs to a different instance than leftover {}; refusing to set aside — inspect both files before removing one",
        path.display(),
        aside.display()
    );
    anyhow::ensure!(
        live_ops >= aside_ops,
        "{} has fewer ops ({live_ops}) than leftover {}; refusing to set aside the larger database — inspect both files before removing one",
        path.display(),
        aside.display()
    );
    let stamp = u64::try_from(crate::now_ms()).unwrap_or(0);
    let kept = (0..128u64)
        .map(|n| {
            let suffix = if n == 0 { format!("{stamp}") } else { format!("{stamp}-{n}") };
            std::path::PathBuf::from(format!("{}-{suffix}", aside.display()))
        })
        .find(|candidate| std::fs::symlink_metadata(candidate).is_err())
        .ok_or_else(|| anyhow::anyhow!("no free timestamped name for leftover {}", aside.display()))?;
    std::fs::rename(aside, &kept)?;
    crate::private_fs::sync_dir(db_parent_dir(path))?;
    tracing::warn!(
        kept = %kept.display(),
        "an earlier rebuild was interrupted after swapping; kept the previous database aside"
    );
    Ok(())
}

/// Handle a `chorus.db.before-rebuild` file left by an interrupted [`rebuild_swap`]:
/// - if `path` is missing, put `aside` back in place;
/// - if both exist, archive `aside` under a timestamped name only if `path` is a valid Chorus
///   database with the same `instance_id` and at least as many ops as `aside`; otherwise refuse
///   with a plain message naming both files.
///
/// Only callers holding `.server.lock` (or holding `path` exclusively) may run this.
pub fn recover_set_aside(path: &std::path::Path) -> anyhow::Result<()> {
    let aside = set_aside_path(path);
    if !aside.exists() {
        return Ok(());
    }
    if !path.exists() {
        crate::held::may_use_file(&aside)?;
        std::fs::rename(&aside, path)?;
        crate::private_fs::sync_dir(db_parent_dir(path))?;
        tracing::warn!("put back the database an interrupted rebuild had set aside");
        return Ok(());
    }
    // Neither is moved, and nobody is told to remove one, if this program may use one of them only when it is newer
    // (D-556). What can't be read at all is what the checks below are for.
    for file in [path, &aside] {
        if let Err(error) = crate::held::may_use_file(file)
            && error.is::<crate::held::CannotUse>()
        {
            return Err(error);
        }
    }
    let valid_live_file = std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file() && m.len() > 0);
    anyhow::ensure!(
        valid_live_file,
        "{} is empty or not a regular file; the previous database is at {}",
        path.display(),
        aside.display()
    );
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags).map_err(|e| {
        anyhow::anyhow!("could not open {} ({e}); the previous database is at {}", path.display(), aside.display())
    })?;
    conn.execute_batch("PRAGMA busy_timeout = 5000;")?;
    archive_leftover_aside(&conn, path, &aside)
}

/// Rebuild the database file at `path` with the server stopped (`chorus-server rebuild`,
/// R19): the projections are built in a fresh file with no journal and no syncing, checked,
/// then swapped in — so no WAL of every projected row is written and committed (that commit
/// alone took 20 s at 1M ops on Windows). The result is the same as [`rebuild`]; `path` is
/// only replaced once the fresh file is complete. Refuses if anything else has the database
/// open (a running server). Returns the ops re-projected.
pub fn rebuild_swap(path: &std::path::Path) -> anyhow::Result<u64> {
    rebuild_swap_timed(path, &mut |_, _| {})
}

pub fn rebuild_swap_timed(
    path: &std::path::Path,
    time: &mut dyn FnMut(&str, std::time::Duration),
) -> anyhow::Result<u64> {
    use anyhow::{Context, ensure};
    let fresh = path.with_extension("db.rebuild");
    let aside = set_aside_path(path);
    if !path.exists() && aside.exists() {
        recover_set_aside(path)?;
    }
    if path.exists() {
        crate::held::may_use_file(path)?;
    }
    for stale in [
        fresh.clone(),
        fresh.with_extension("rebuild-journal"),
        std::path::PathBuf::from(format!("{}-wal", fresh.display())),
        std::path::PathBuf::from(format!("{}-shm", fresh.display())),
    ] {
        let _ = std::fs::remove_file(stale);
    }
    // the source, locked for the whole run: an idle connection elsewhere (a running server)
    // makes this fail instead of racing the swap
    let mut src = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    src.execute_batch("PRAGMA busy_timeout = 0; PRAGMA main.locking_mode = EXCLUSIVE")?;
    src.execute_batch("BEGIN EXCLUSIVE; COMMIT")
        .map_err(|_| anyhow::anyhow!("the database is in use (is the server running?); stop it first"))?;
    if aside.exists() {
        archive_leftover_aside(&src, path, &aside)?;
    }
    // the fresh file gets this build's schema, so the source must have it too
    ensure!(crate::db::pending_migrations(&src)? == 0, "the database needs migrating first (start the server once)");
    // fold the WAL into the file, so the old file is complete on its own while it waits aside
    src.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    let t = std::time::Instant::now();
    let result = (|src: &mut Connection| -> anyhow::Result<u64> {
        {
            let mut out = Connection::open(&fresh)?;
            out.set_prepared_statement_cache_capacity(256);
            out.execute_batch(
                "PRAGMA page_size = 8192; PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF; PRAGMA foreign_keys = OFF;
                 PRAGMA temp_store = MEMORY; PRAGMA locking_mode = EXCLUSIVE",
            )?;
            crate::db::migrate_new(&mut out)?;
        }
        // everything no projection derives, copied as it is (in one pass, through the source's
        // connection, which holds the lock)
        /// `(table, source row count)` per copied table, and `server_meta`'s keys for the swap check.
        type CopiedRows = (Vec<(String, i64)>, Vec<String>);
        src.execute("ATTACH DATABASE ?1 AS fresh", [fresh.to_string_lossy().as_ref()])?;
        src.execute_batch("PRAGMA fresh.journal_mode = OFF; PRAGMA fresh.synchronous = OFF")?;
        let copied = (|| -> anyhow::Result<CopiedRows> {
            let tables: Vec<(String, String)> = src
                .prepare("SELECT name, coalesce(sql, '') FROM fresh.sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let virtuals: Vec<&str> = tables
                .iter()
                .filter(|(_, sql)| sql.to_ascii_uppercase().starts_with("CREATE VIRTUAL TABLE"))
                .map(|(n, _)| n.as_str())
                .collect();
            let mut counts = Vec::new();
            let mut meta_keys: Vec<String> = Vec::new();
            // the rows held their CHECKs in the source; checking each op's JSON again is most of
            // a copy's work
            src.execute_batch("PRAGMA ignore_check_constraints = ON; BEGIN")?;
            for (name, sql) in &tables {
                let shadow = virtuals.iter().any(|v| name.starts_with(&format!("{v}_")));
                if (DERIVED.contains(&name.as_str()) && !RETAINED.contains(&name.as_str()))
                    || shadow
                    || sql.to_ascii_uppercase().starts_with("CREATE VIRTUAL TABLE")
                {
                    continue;
                }
                let cols: Vec<String> = src
                    .prepare(&format!("PRAGMA fresh.table_info(\"{name}\")"))?
                    .query_map([], |r| r.get::<_, String>(1))?
                    .collect::<Result<_, _>>()?;
                let cols = cols.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
                src.execute(
                    &format!("INSERT OR REPLACE INTO fresh.\"{name}\" ({cols}) SELECT {cols} FROM main.\"{name}\""),
                    [],
                )?;
                let n: i64 = src.query_row(&format!("SELECT count(*) FROM main.\"{name}\""), [], |r| r.get(0))?;
                counts.push((name.clone(), n));
                if name == "server_meta" {
                    // the check below runs on the fresh file alone: record the source's keys here,
                    // while it is still attached (a lost key must fail the swap, a gained one — the
                    // rotated generation token — must not)
                    meta_keys = src
                        .prepare("SELECT key FROM main.server_meta")?
                        .query_map([], |r| r.get(0))?
                        .collect::<Result<_, _>>()?;
                }
            }
            src.execute_batch("COMMIT")?;
            Ok((counts, meta_keys))
        })();
        if copied.is_err() && !src.is_autocommit() {
            let _ = src.execute_batch("ROLLBACK");
        }
        src.execute_batch("PRAGMA ignore_check_constraints = OFF")?;
        src.execute_batch("DETACH DATABASE fresh")?;
        let (copied, meta_keys) = copied?;
        time("(copy the log and server tables)", t.elapsed());
        let n = {
            let mut out = Connection::open(&fresh)?;
            out.set_prepared_statement_cache_capacity(256);
            out.execute_batch(
                "PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF; PRAGMA foreign_keys = ON;
                 PRAGMA temp_store = MEMORY; PRAGMA locking_mode = EXCLUSIVE",
            )?;
            // the op log is read from the source (the same log, and held locked) while the
            // fresh file is written: a second connection to a journal-less file would block
            let lent = std::mem::replace(src, Connection::open_in_memory()?);
            LOG_READER.with(|r| *r.borrow_mut() = Some(lent));
            let rebuilt = rebuild_timed(&mut out, time);
            *src = LOG_READER.with(|r| r.borrow_mut().take()).context("the rebuild kept the source connection")?;
            let n = rebuilt?;
            let t = std::time::Instant::now();
            let check: String = out.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
            ensure!(check == "ok", "the rebuilt database fails its check: {check}");
            ensure_copied_rows_kept(&out, &copied, &meta_keys)?;
            time("(check)", t.elapsed());
            // the server runs it in WAL mode; switching is instant on a file nobody else has open
            out.execute_batch("PRAGMA locking_mode = NORMAL")?;
            let mode: String = out.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
            ensure!(mode.eq_ignore_ascii_case("wal"), "couldn't switch the rebuilt database to WAL ({mode})");
            drop(out);
            let fresh_wal = std::path::PathBuf::from(format!("{}-wal", fresh.display()));
            if std::fs::metadata(&fresh_wal).is_ok_and(|m| m.len() > 0) {
                let ckpt = Connection::open(&fresh)?;
                ckpt.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
            }
            for ext in ["-wal", "-shm"] {
                let side = std::path::PathBuf::from(format!("{}{ext}", fresh.display()));
                if let Ok(meta) = std::fs::metadata(&side) {
                    ensure!(
                        ext != "-wal" || meta.len() == 0,
                        "rebuilt database kept an uncheckpointed WAL ({} bytes)",
                        meta.len()
                    );
                    std::fs::remove_file(&side)?;
                }
            }
            // M2: sync the new database file before the swap so a power loss after rename cannot
            // leave a truncated or partially written chorus.db with the old copy gone.
            std::fs::OpenOptions::new().read(true).write(true).open(&fresh)?.sync_all()?;
            n
        };
        Ok(n)
    })(&mut src);
    drop(src);
    let remove_fresh = || {
        for stale in [
            fresh.clone(),
            fresh.with_extension("rebuild-journal"),
            std::path::PathBuf::from(format!("{}-wal", fresh.display())),
            std::path::PathBuf::from(format!("{}-shm", fresh.display())),
        ] {
            let _ = std::fs::remove_file(stale);
        }
    };
    let n = match result {
        Ok(n) => n,
        Err(e) => {
            remove_fresh();
            return Err(e);
        }
    };
    // swap: the old file aside, the new one in, then the directory synced, then the old one gone
    // (renaming over an existing file fails on Windows; an interruption here is handled at the next start)
    let t = std::time::Instant::now();
    // the old file's WAL must not outlive it: under the same name, SQLite would replay it into
    // the new file. It was checkpointed and truncated above; anything in it now is a writer
    // that got in after the lock was let go, so stop rather than lose that
    for ext in ["-wal", "-shm"] {
        let side = std::path::PathBuf::from(format!("{}{ext}", path.display()));
        if let Ok(meta) = std::fs::metadata(&side) {
            if ext == "-wal" && meta.len() > 0 {
                remove_fresh();
                anyhow::bail!(
                    "{} was written to during the rebuild; nothing was changed, run it again with the server stopped",
                    path.display()
                );
            }
            std::fs::remove_file(&side)?;
        }
    }
    std::fs::rename(path, &aside).with_context(|| format!("moving {} aside", path.display()))?;
    if let Err(e) = std::fs::rename(&fresh, path) {
        std::fs::rename(&aside, path)?;
        return Err(e).context("putting the rebuilt database in place");
    }
    crate::private_fs::sync_dir(db_parent_dir(path))?;
    std::fs::remove_file(&aside)?;
    tracing::debug!(ops = n, "swapped rebuilt database");
    time("(swap)", t.elapsed());
    Ok(n)
}

/// The copy check a swapped rebuild runs before it swaps: every table it copied keeps all its rows.
///
/// `server_meta` is copied as it is, but the fresh file's migrate and the rebuild add rows of their
/// own (the D-448 identity-cache generation token, at least, whose value is rotated, not kept), so it
/// may gain rows — and must never lose one: `epoch`, `purge_generation`, `instance_id` and the rest
/// are server state a rebuild has no right to drop. Counts cannot see a row-for-row swap, so that one
/// table is checked by **keys**: every key the source had is still there, whatever its value
/// (Neon, ACCESS-0 r2 finding 5; Opus, r3 finding L2 and r4 finding N-a).
fn ensure_copied_rows_kept(out: &Connection, copied: &[(String, i64)], meta_keys: &[String]) -> anyhow::Result<()> {
    for (name, want) in copied {
        // a complete reconstruction legitimately replaces retained rows
        if RETAINED.contains(&name.as_str()) {
            continue;
        }
        if name == "server_meta" {
            let mut present = out.prepare("SELECT EXISTS(SELECT 1 FROM server_meta WHERE key = ?1)")?;
            for key in meta_keys {
                let there: bool = present.query_row([key], |r| r.get(0))?;
                anyhow::ensure!(there, "{name} lost the row {key:?} in the rebuild");
            }
            continue;
        }
        let got: i64 = out.query_row(&format!("SELECT count(*) FROM \"{name}\""), [], |r| r.get(0))?;
        anyhow::ensure!(got == *want, "{name} lost rows in the rebuild ({got} of {want})");
    }
    Ok(())
}

/// [`rebuild`], reporting how long each op's projection took (by kind; `tests/perf.rs`).
pub fn rebuild_timed(conn: &mut Connection, time: &mut dyn FnMut(&str, std::time::Duration)) -> anyhow::Result<u64> {
    // one transaction rewrites every projection: with the default 2 MB page cache it spills
    // to the WAL over and over, so give it room for the duration (256 MB at most)
    let cache: i64 = conn.query_row("PRAGMA cache_size", [], |r| r.get(0))?;
    conn.execute_batch("PRAGMA cache_size = -262144")?;
    let result = rebuild_in(conn, time);
    conn.execute_batch(&format!("PRAGMA cache_size = {cache}"))?;
    result
}

fn rebuild_in(conn: &mut Connection, time: &mut dyn FnMut(&str, std::time::Duration)) -> anyhow::Result<u64> {
    let tx = conn.transaction()?;
    let n = rebuild_on(&tx, time, None, None)?;
    let t = std::time::Instant::now();
    tx.commit()?;
    time("(commit)", t.elapsed());
    Ok(n)
}

/// [`rebuild`] inside the caller's transaction, for a purge (D-457): its rewrite of `purged`
/// and every projection rebuilt from it commit together, so no reader ever sees the log purged
/// and the projections not (or the other way round), and a failure changes nothing. The log is
/// still decoded on a second connection, which sees only committed rows: it reads the ops in
/// `purged` as `purged_payload`, which is what the transaction wrote.
pub fn rebuild_within(
    tx: &rusqlite::Transaction<'_>,
    purged: &std::collections::HashSet<String>,
    purged_payload: &str,
) -> anyhow::Result<u64> {
    rebuild_within_with_held(tx, purged, purged_payload, None)
}

/// Like [`rebuild_within`], carrying pre-purge held-evidence validation status taken before
/// `data_locations::erase_rows` against the untouched transaction snapshot (I2a2a, Astra A, P4).
pub fn rebuild_within_with_held(
    tx: &rusqlite::Transaction<'_>,
    purged: &std::collections::HashSet<String>,
    purged_payload: &str,
    pre_purge_held: Option<&crate::held::PrePurgeStates>,
) -> anyhow::Result<u64> {
    let cache: i64 = tx.query_row("PRAGMA cache_size", [], |r| r.get(0))?;
    tx.execute_batch("PRAGMA cache_size = -262144")?;
    let overrides = Some((std::sync::Arc::new(purged.clone()), purged_payload.to_string()));
    let result = rebuild_on(tx, &mut |_, _| {}, overrides, pre_purge_held);
    tx.execute_batch(&format!("PRAGMA cache_size = {cache}"))?;
    result
}

/// The ops a rebuild's log reader must read as rewritten, and what to read them as.
type Overrides = Option<(std::sync::Arc<std::collections::HashSet<String>>, String)>;

fn rebuild_on(
    tx: &rusqlite::Transaction<'_>,
    time: &mut dyn FnMut(&str, std::time::Duration),
    overrides: Overrides,
    pre_purge_held: Option<&crate::held::PrePurgeStates>,
) -> anyhow::Result<u64> {
    // before anything is cleared: a post whose ops are all gone would vanish, stranding the
    // legacy history only this database still holds; refuse and change nothing
    let stranded = crate::post_history::stranded(tx)?;
    anyhow::ensure!(
        stranded.is_empty(),
        "{} post(s) keep edit history but have no post.create left in the op log ({}); a rebuild would drop them.          Nothing was changed: restore their ops from a backup first",
        stranded.len(),
        stranded.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
    );
    // I2a2a (D-544): validate and rebuild retained held-evidence tables before replaying ops so
    // remap/front projections see the rebuilt held masks and excluded reversals.
    let t_held = std::time::Instant::now();
    crate::held::rebuild_all(tx, overrides.as_ref(), pre_purge_held)?;
    time("(held ledger)", t_held.elapsed());
    let t = std::time::Instant::now();
    for t in DERIVED {
        // Incomplete/imported logs may not contain the source of retained legacy history.
        // post_history::write clears it only after checking a complete reconstruction.
        if RETAINED.contains(t) {
            continue;
        }
        tx.execute(&format!("DELETE FROM {t}"), [])?;
    }
    // E2a: the accounts' sealed state is replayed from their roots, not copied (ENCRYPTION §9.1)
    crate::accounts::reset_sealed(tx)?;
    time("(clear)", t.elapsed());
    // message_fts keeps its own copy of the text (not external content), so 'delete-all' doesn't
    // apply to it, and a DELETE takes it apart row by row (3 s at 1M ops): make it anew instead
    let t = std::time::Instant::now();
    for name in ["message_fts", "post_fts"] {
        let fts: String =
            tx.query_row("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1", [name], |r| r.get(0))?;
        tx.execute_batch(&format!("DROP TABLE {name}; {fts};"))?;
    }
    time("(clear search index)", t.elapsed());
    // indexes no projection reads through: built again after the replay, one sort each instead
    // of a million scattered inserts
    let t = std::time::Instant::now();
    let mut dropped = Vec::new();
    for name in BULK_INDEXES {
        let sql: Option<String> = tx
            .query_row("SELECT sql FROM sqlite_master WHERE type = 'index' AND name = ?1", [name], |r| r.get(0))
            .optional()?;
        if let Some(sql) = sql {
            tx.execute_batch(&format!("DROP INDEX {name}"))?;
            dropped.push(sql);
        }
    }
    time("(drop indexes)", t.elapsed());
    let mut n = 0u64;
    let mut seq = 0i64;
    REBUILDING.with(|r| r.set(true));
    PROJECTED.with(|p| p.borrow_mut().clear());
    let t = std::time::Instant::now();
    // Element-set ops (a reaction names its message as entity) project into their own tables
    // and `prepare` leaves them out of the entity's row, so they don't make an entity "multi":
    // counting them sent every reacted-to message down the slow path (R26).
    let multi: std::sync::Arc<std::collections::HashSet<String>> = {
        let set_kinds: Vec<String> = op::CATALOGUE
            .iter()
            .filter(|k| matches!(k.action, Action::SetAdd | Action::SetRemove))
            .map(|k| format!("'{}'", k.kind))
            .collect();
        let mut st = tx.prepare(&format!(
            "SELECT entity_id FROM op WHERE status = 'applied' AND entity_id IS NOT NULL
               AND kind NOT IN ({})
             GROUP BY entity_id HAVING count(*) > 1",
            set_kinds.join(", ")
        ))?;
        std::sync::Arc::new(st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
    };
    time("(entity counts)", t.elapsed());
    SINGLE_OP.with(|m| *m.borrow_mut() = Some(multi.clone()));
    // time the writer spends waiting for the reader thread
    let mut waited = std::time::Duration::ZERO;
    let replay_t = std::time::Instant::now();
    let mut rebuilt_fronts = HashMap::new();
    let replayed = (|| -> anyhow::Result<()> {
        // an op, and its entity's row if the reader thread already prepared it
        let mut apply = |batch: &Batch| -> anyhow::Result<()> {
            // new messages wait here to be written together, until something else comes
            let mut run: Vec<&Prepared> = Vec::new();
            let flush = |run: &mut Vec<&Prepared>, time: &mut dyn FnMut(&str, std::time::Duration)| {
                if run.is_empty() {
                    return Ok(());
                }
                let t = std::time::Instant::now();
                write_new_messages(tx, run)?;
                time("(new messages, together)", t.elapsed());
                run.clear();
                anyhow::Ok(())
            };
            for (o, ready) in batch {
                n += 1;
                if ready.is_some() {
                    needs_after(tx, o)?; // (`project_insert` isn't asked of these)
                }
                if let Some(Some(p)) = ready
                    && is_new_message(p)
                {
                    run.push(p);
                    time(&o.kind, std::time::Duration::ZERO);
                    continue;
                }
                flush(&mut run, time)?;
                let t = std::time::Instant::now();
                REPLAYED_UPTO.with(|u| u.set(o.seq.unwrap_or(i64::MAX)));
                match ready {
                    Some(Some(p)) => write(tx, p)?,
                    Some(None) => {}
                    None => project_insert(tx, o, Some(&mut rebuilt_fronts))?,
                }
                time(&o.kind, t.elapsed());
            }
            flush(&mut run, time)
        };
        // decode the log on a second (read-only) connection while this one writes; the op table
        // doesn't change during a rebuild, so its committed snapshot is the same log. A caller
        // may lend one (rebuild_swap: the source file, which it holds locked)
        let lent = LOG_READER.with(|r| r.borrow_mut().take());
        let is_lent = lent.is_some();
        let reader = match lent {
            Some(c) => Some(c),
            None => match tx.path().filter(|p| !p.is_empty()) {
                Some(path) => Some(Connection::open_with_flags(
                    path,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?),
                None => None,
            },
        };
        match reader {
            Some(conn) => std::thread::scope(|s| {
                let (send, recv) = std::sync::mpsc::sync_channel::<anyhow::Result<Batch>>(4);
                // Applied batches go back to be freed on the thread that allocated them: freeing
                // another thread's allocations contends for its allocator lock (5 s at 1M ops).
                let (spent, spent_back) = std::sync::mpsc::channel::<Batch>();
                let multi = multi.clone();
                // preparing rows is most of the reader's work: spread it over the cores the
                // writer and the reader leave (R26)
                let workers = std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(2).clamp(1, 4));
                let handle = s.spawn(move || {
                    let read = || -> anyhow::Result<()> {
                        let columns = all_writable(&conn)?;
                        let (columns, multi) = (&columns, &multi);
                        let mut seq = 0;
                        // the next slice is read from the log while the last one is prepared
                        std::thread::scope(|s| -> anyhow::Result<()> {
                            let mut preparing: Option<std::thread::ScopedJoinHandle<anyhow::Result<Batch>>> = None;
                            loop {
                                spent_back.try_iter().for_each(drop);
                                let mut batch = oplog::applied_after_raw(&conn, seq, 1000)?;
                                if let Some((ids, payload)) = &overrides {
                                    for (o, raw) in batch.iter_mut() {
                                        if ids.contains(&o.id) {
                                            *raw = crate::held::purged_payload(&o.kind, raw, payload);
                                        }
                                    }
                                }
                                if let Some(last) = batch.last() {
                                    seq = last.0.seq.unwrap_or(seq);
                                }
                                if let Some(h) = preparing.take() {
                                    let ready = h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))?;
                                    if send.send(Ok(ready)).is_err() {
                                        return Ok(()); // the writer stopped early
                                    }
                                }
                                if batch.is_empty() {
                                    return Ok(());
                                }
                                preparing = Some(s.spawn(move || prepare_batch(columns, multi, batch, workers)));
                            }
                        })
                    };
                    if let Err(e) = read() {
                        let _ = send.send(Err(e));
                    }
                    drop(send);
                    spent_back.into_iter().for_each(drop); // until the writer is done
                    conn
                });
                let applied = (|| -> anyhow::Result<()> {
                    loop {
                        let t = std::time::Instant::now();
                        let Ok(batch) = recv.recv() else { return Ok(()) };
                        waited += t.elapsed();
                        let batch = batch?;
                        apply(&batch)?;
                        let _ = spent.send(batch);
                    }
                })();
                // let the reader finish (it stops once nobody listens), then take its connection back
                drop(recv);
                drop(spent);
                let conn = handle.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
                if is_lent {
                    LOG_READER.with(|r| *r.borrow_mut() = Some(conn));
                }
                applied
            }),
            None => loop {
                let batch = oplog::applied_after(tx, seq, 1000)?;
                let Some(last) = batch.last() else { return Ok(()) };
                seq = last.seq.unwrap_or(seq);
                apply(&batch.into_iter().map(|o| (o, None)).collect())?;
            },
        }
    })();
    REBUILDING.with(|r| r.set(false));
    PROJECTED.with(|p| p.borrow_mut().clear());
    REPLAYED_UPTO.with(|u| u.set(i64::MAX));
    SINGLE_OP.with(|m| *m.borrow_mut() = None);
    replayed?;
    time("(waiting for the log)", waited);
    time("(replay in all)", replay_t.elapsed());
    let t = std::time::Instant::now();
    for sql in dropped {
        tx.execute_batch(&sql)?;
    }
    time("(indexes)", t.elapsed());
    let t = std::time::Instant::now();
    tx.execute(
        &format!("{THREAD_LINK} WHERE id IN (SELECT parent_message_id FROM channel WHERE kind = 'thread')"),
        [],
    )?;
    time("(thread links)", t.elapsed());
    let t = std::time::Instant::now();
    crate::access::chain::fill_roots(tx)?;
    time("(channel roots)", t.elapsed());
    let t = std::time::Instant::now();
    rebuild_daily(tx)?;
    time("(daily totals)", t.elapsed());
    let t = std::time::Instant::now();
    for account in crate::held::checkpoint_accounts(tx)? {
        if let Some(ledger) = crate::held::load_ledger(tx, &account)? {
            crate::remap::recompute_reversals(tx, &account, &ledger.excluded_reversals)?;
        }
        account_front(tx, &format!("account:{account}"))?;
    }
    crate::fronts::backfill(tx)?;
    // after the own front caches, like them (I2a2a S2): what followers and spaces may see
    for account in crate::held::checkpoint_accounts(tx)? {
        crate::held::publication::rebuild(tx, &account)?;
    }
    time("(named front current state)", t.elapsed());
    let t = std::time::Instant::now();
    tx.execute(
        "INSERT INTO message_fts(rowid, text, cw) SELECT rowid, text, coalesce(cw, '') FROM message WHERE deleted_at IS NULL",
        [],
    )?;
    tx.execute(POST_FTS_FILL, [])?;
    time("(search index)", t.elapsed());
    let t = std::time::Instant::now();
    // ACCESS-0 (D-448): a rebuild starts every identity cache over. The generation token makes every
    // in-process entry from before the rebuild unreachable (a random token, never a counter, so two
    // databases cannot share one); the chats revision resets with the spaces it belongs to, even if a
    // fast path repopulated `space` without `after_insert` (the replay skips the projector's bumps).
    crate::db::rotate_generation(tx)?;
    tx.execute("UPDATE space SET chats_seq = 0, chats_op_id = ''", [])?;
    record_projection_version(tx)?;
    time("(identity cache)", t.elapsed());
    let _ = columns; // kept for diagnostics
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A malformed stored condition that is a JSON string (`"true"`, `"null"`, or a valid object
    /// encoded as a string) must pass through the real projector's SQL encoding as a JSON string, not
    /// become a boolean, an absent condition, or an object. The SQL loader and device projection must
    /// agree on the exact string value, fail `condition::valid`, and leave the row inactive on both.
    #[test]
    fn malformed_condition_strings_stay_strings_and_inactive_through_projector() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let (a, row, _) = crate::tests::seed_boolean_condition_relationships(&conn);
        let scope = format!("account:{a}");
        let at = 1_790_000_100_000i64;
        let ops = oplog::for_entity(&conn, &row).unwrap();
        let mut source = model::project(ops.iter()).row("relationship", &row).unwrap().clone();
        let cols = writable(&conn, "relationship").unwrap();
        for raw in ["true", "null", r#"{"all":[true]}"#] {
            let malformed = Value::String(raw.into());
            assert!(!chorus_core::identity::condition::valid(&malformed), "{raw:?} stays invalid");
            source.fields.insert("condition".into(), malformed.clone());
            let prepared = prepare_row(&cols, "relationship", &row, &ops, &source).unwrap();
            write(&conn, &prepared).unwrap();
            let stored: String = conn
                .query_row("SELECT condition FROM relationship WHERE id = ?1", [row.as_str()], |r| r.get(0))
                .unwrap();
            assert_eq!(stored, malformed.to_string(), "the projector encodes {raw:?} as JSON string text");
            let loaded = crate::access::identity::load(&conn, &a, at).unwrap();
            let server_row = loaded.config.relations.iter().find(|r| r.id == row).expect("the row loads");
            assert_eq!(
                server_row.condition,
                Some(malformed.clone()),
                "the SQL loader keeps the exact string type for {raw:?}"
            );
            assert!(matches!(server_row.condition, Some(Value::String(_))));
            let (rows, _) = chorus_core::identity::expand::row_views(&loaded.config, at);
            assert!(!rows.iter().any(|r| r.id == row), "{raw:?} is invalid: the row stays inactive on the server");
            let ops = crate::oplog::scope_after(&conn, &scope, 0, 100_000).unwrap();
            let mut projection = chorus_core::model::project(ops.iter()).canonical();
            projection["rows"]["relationship"][row.as_str()]["fields"]["condition"] = malformed.clone();
            let device = chorus_core::identity::device_config(&projection, &a);
            let drow = device.relations.iter().find(|r| r.id == row).expect("the row loads on the device");
            assert_eq!(
                drow.condition, server_row.condition,
                "{raw:?}: server and device have the same exact JSON type"
            );
            assert!(matches!(drow.condition, Some(Value::String(_))), "{raw:?} stays a string on the device");
            let (drows, _) = chorus_core::identity::expand::row_views(&device, at);
            assert!(!drows.iter().any(|r| r.id == row), "{raw:?} is invalid: the row stays inactive on the device");
        }
    }

    /// Trap 4 of E2a's plan: a `Special` kind with no arm in [`special`] falls to `_ => Ok(())` and
    /// projects nothing, silently. Every `Action::Special` kind of the catalogue is named by an arm
    /// of `special` (scanned from this file, so a new kind fails here until it has one).
    #[test]
    fn every_special_kind_has_an_arm() {
        let src = include_str!("project.rs");
        let start = src.find("fn special(conn: &Connection, o: &Op)").expect("special() exists");
        let end = start
            + src[start..]
                .find(
                    "
        _ => Ok(()),",
                )
                .expect("special()'s catch-all");
        let arms: Vec<&str> = src[start..end]
            .lines()
            .filter(|l| l.starts_with("        \""))
            .flat_map(|l| l.split("=>").next().unwrap_or("").split('|'))
            .map(|k| k.trim().trim_matches('"'))
            .collect();
        let missing: Vec<&str> = op::CATALOGUE
            .iter()
            .filter(|k| k.action == Action::Special && !arms.contains(&k.kind))
            .map(|k| k.kind)
            .collect();
        assert!(missing.is_empty(), "Special kinds with no arm in project::special: {missing:?}");
    }

    /// ACCESS-0 (Opus r3 finding L2, r4 finding N-a): `rebuild_swap` skips `server_meta` because the
    /// fresh file's migrate legitimately *adds* the D-448 generation token, and the rebuild rotates
    /// its value. Skipping it also hid a real loss of `epoch`, `purge_generation`, `instance_id` and
    /// the rest, so the check asks for every **key**: a lost row still fails the swap, while a gained
    /// one — with the old value replaced — does not. Counting rows cannot tell those apart.
    #[test]
    fn a_lost_server_meta_row_fails_the_swap() {
        let mut c = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut c).unwrap();
        let keys: Vec<String> = c
            .prepare("SELECT key FROM server_meta")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(keys.len() > 1, "the migrated database has server_meta rows");
        let counts = vec![("server_meta".to_string(), keys.len() as i64)];
        ensure_copied_rows_kept(&c, &counts, &keys).expect("every source key is there, whatever its value");

        // the r4 case: one row lost and one gained (the rotated token, say) leaves the count alone
        let lost = keys[0].clone();
        c.execute("DELETE FROM server_meta WHERE key = ?1", [&lost]).unwrap();
        c.execute("INSERT INTO server_meta(key, value) VALUES ('a_substitute', 'x')", []).unwrap();
        ensure_copied_rows_kept(&c, &counts, &keys).expect_err("a row-for-row swap must fail the swap");

        // with the row back and another key added, the same counts and keys pass
        c.execute("DELETE FROM server_meta WHERE key = 'a_substitute'", []).unwrap();
        c.execute("INSERT INTO server_meta(key, value) VALUES (?1, 'restored')", [&lost]).unwrap();
        c.execute("INSERT INTO server_meta(key, value) VALUES ('a_new_key', 'added')", []).unwrap();
        ensure_copied_rows_kept(&c, &counts, &keys).expect("a gained row is not a loss");

        // a lost row on its own fails, and the error names the key
        c.execute("DELETE FROM server_meta WHERE key = ?1", [&lost]).unwrap();
        let error = ensure_copied_rows_kept(&c, &counts, &keys).expect_err("a lost server_meta row must fail the swap");
        assert!(error.to_string().contains(&format!("server_meta lost the row {lost:?}")), "{error}");
    }

    fn feed_sql_val(h: &mut sha2::Sha256, v: rusqlite::types::ValueRef<'_>) {
        use sha2::Digest;
        match v {
            rusqlite::types::ValueRef::Null => h.update([0]),
            rusqlite::types::ValueRef::Integer(i) => {
                h.update([1]);
                h.update(i.to_le_bytes());
            }
            rusqlite::types::ValueRef::Real(f) => {
                h.update([2]);
                h.update(f.to_bits().to_le_bytes());
            }
            rusqlite::types::ValueRef::Text(s) => {
                h.update([3]);
                h.update((s.len() as u64).to_le_bytes());
                h.update(s);
            }
            rusqlite::types::ValueRef::Blob(b) => {
                h.update([4]);
                h.update((b.len() as u64).to_le_bytes());
                h.update(b);
            }
        }
    }

    #[test]
    fn projection_rules_golden_digest_matches_pinned_version() {
        use sha2::Digest;
        let mut c = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut c).unwrap();
        let now = 1_790_000_000_000i64;
        let acct = chorus_core::id::new_id(now as u64, [1; 10]);
        let mem = chorus_core::id::new_id(now as u64, [2; 10]);
        let space = chorus_core::id::new_id(now as u64, [3; 10]);
        let chan = chorus_core::id::new_id(now as u64, [4; 10]);
        let msg = chorus_core::id::new_id(now as u64, [5; 10]);
        let post = chorus_core::id::new_id(now as u64, [6; 10]);
        let sw = chorus_core::id::new_id(now as u64, [7; 10]);
        let grp = chorus_core::id::new_id(now as u64, [8; 10]);
        let state_id = chorus_core::id::new_id(now as u64, [9; 10]);
        let thread = chorus_core::id::new_id(now as u64, [10; 10]);
        let poll_msg = chorus_core::id::new_id(now as u64, [11; 10]);
        let list_id = chorus_core::id::new_id(now as u64, [12; 10]);
        let bucket_id = chorus_core::id::new_id(now as u64, [13; 10]);
        let ho_chan = chorus_core::id::new_id(now as u64, [14; 10]);
        let ho_msg = chorus_core::id::new_id(now as u64, [15; 10]);
        let mem2 = chorus_core::id::new_id(now as u64, [16; 10]);
        let rel_ty = chorus_core::id::new_id(now as u64, [17; 10]);
        let rel = chorus_core::id::new_id(now as u64, [18; 10]);
        let acct_scope = format!("account:{acct}");
        let space_scope = format!("space:{space}");
        c.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', 'golden', 0)", [&acct])
            .unwrap();
        crate::access::scope::grant(&c, &acct, &acct_scope).unwrap();
        crate::access::scope::grant(&c, &acct, &space_scope).unwrap();

        let mut step = 0i64;
        let mut add = |kind: &str, scope: &str, id: Option<&str>, payload: Value| {
            step += 1;
            let ts = now + step * 1000;
            let op = Op {
                id: chorus_core::id::new_id(ts as u64, [step as u8; 10]),
                kind: kind.into(),
                // `system.set` v2 is the structural `time_rules` patch (R2b); v2 relation
                // patches and every other op select their version the same way devices do.
                v: chorus_core::op::patch_version(kind, &payload),
                scope: scope.into(),
                entity_id: id.map(str::to_string),
                hlc: chorus_core::hlc::Hlc { pt: ts as u64, c: 0, node: 0 },
                device_at: ts,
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
            let s = crate::ingest::Session {
                account_id: acct.clone(),
                device_id: crate::ingest::SERVER_DEVICE.into(),
                sample: chorus_core::time::ClockSample { server_time: ts, mono: None, boot_id: None, offset_ms: 0 },
                caps: chorus_core::sync::ENABLED_CAPS_FOR_RELEASE.iter().map(|c| (*c).to_string()).collect(),
            };
            let (ack, accepted) = crate::ingest::accept(&c, &s, op, ts, false).unwrap();
            assert!(accepted.is_some(), "golden op {kind} rejected: {:?}", ack.error);
        };
        add("system.set", &acct_scope, Some(&acct), serde_json::json!({"name": "Golden System"}));
        add("member.create", &acct_scope, Some(&mem), serde_json::json!({"name": "River", "color": "#112233"}));
        add("member.set", &acct_scope, Some(&mem), serde_json::json!({"pronouns": "they/them"}));
        add("member.create", &acct_scope, Some(&mem2), serde_json::json!({"name": "Sky"}));
        add("group.create", &acct_scope, Some(&grp), serde_json::json!({"name": "Fronting"}));
        add("group.add_member", &acct_scope, Some(&grp), serde_json::json!({"member_id": mem}));
        add("state.create", &acct_scope, Some(&state_id), serde_json::json!({"name": "Calm"}));
        add("space.create", &space_scope, Some(&space), serde_json::json!({"kind": "internal", "name": "Home"}));
        add(
            "space.set_permission",
            &space_scope,
            Some(&space),
            serde_json::json!({"target_type": "role", "target_id": "everyone", "allow": ["invite"], "deny": []}),
        );
        add(
            "channel.create",
            &space_scope,
            Some(&chan),
            serde_json::json!({"space_id": space, "kind": "text", "name": "general"}),
        );
        add(
            "channel.set_permission",
            &space_scope,
            Some(&chan),
            serde_json::json!({"target_type": "role", "target_id": "everyone", "allow": ["view", "send"], "deny": []}),
        );
        add(
            "message.send",
            &space_scope,
            Some(&msg),
            serde_json::json!({
                "channel_id": chan,
                "authors": [mem],
                "text": "hello golden world",
                "entities": []
            }),
        );
        add(
            "message.edit",
            &space_scope,
            Some(&msg),
            serde_json::json!({"message_id": msg, "text": "hello golden world!", "entities": []}),
        );
        add("message.pin", &space_scope, Some(&msg), serde_json::json!({"pinned": true}));
        add(
            "reaction.add",
            &space_scope,
            None,
            serde_json::json!({"target_type": "message", "target_id": msg, "member_id": mem, "emoji": "✨"}),
        );
        add(
            "channel.create",
            &space_scope,
            Some(&ho_chan),
            serde_json::json!({"space_id": space, "kind": "text", "name": "Handover", "special": "handover"}),
        );
        add(
            "message.send",
            &space_scope,
            Some(&ho_msg),
            serde_json::json!({
                "channel_id": ho_chan,
                "authors": [mem],
                "text": "handover note",
                "entities": [],
                "handover": {"deliver": "now", "checklist": [{"id": "c1", "text": "check item"}]}
            }),
        );
        add("handover.ack", &space_scope, Some(&ho_msg), serde_json::json!({"message_id": ho_msg, "member_id": mem}));
        add(
            "checklist.set",
            &space_scope,
            Some(&ho_msg),
            serde_json::json!({"message_id": ho_msg, "item_id": "c1", "done": true, "member_id": mem}),
        );
        add(
            "read.mark",
            &space_scope,
            None,
            serde_json::json!({"channel_id": chan, "member_id": mem, "message_id": msg}),
        );
        add(
            "channel.create",
            &space_scope,
            Some(&thread),
            serde_json::json!({"space_id": space, "kind": "thread", "name": "thread", "parent_message_id": msg}),
        );
        add(
            "message.send",
            &space_scope,
            Some(&poll_msg),
            serde_json::json!({
                "channel_id": chan,
                "authors": [mem],
                "text": "Tea or coffee?",
                "entities": [],
                "poll": {
                    "question": "Tea or coffee?",
                    "multiple": false,
                    "options": [{"id": "o1", "text": "Tea"}, {"id": "o2", "text": "Coffee"}]
                }
            }),
        );
        add("poll.vote", &acct_scope, Some(&poll_msg), serde_json::json!({"member_id": mem, "choices": ["o1"]}));
        add("message.poll_tally", &space_scope, Some(&poll_msg), serde_json::json!({"counts": {"o1": 1}, "voters": 1}));
        add("message.poll_close", &space_scope, Some(&poll_msg), serde_json::json!({"channel_id": chan}));
        add(
            "post.create",
            &acct_scope,
            Some(&post),
            serde_json::json!({"authors": [mem], "text": "first journal entry", "entities": []}),
        );
        add(
            "post.edit",
            &acct_scope,
            Some(&post),
            serde_json::json!({"post_id": post, "text": "edited journal entry", "entities": []}),
        );
        add("list.set", &acct_scope, Some(&list_id), serde_json::json!({"name": "Default list"}));
        add("list.add", &acct_scope, Some(&list_id), serde_json::json!({"member_id": mem}));
        add("bucket.set", &acct_scope, Some(&bucket_id), serde_json::json!({"name": "Close"}));
        add(
            "bucket.assign",
            &acct_scope,
            Some(&bucket_id),
            serde_json::json!({"target_type": "account", "target_id": acct}),
        );
        add(
            "front.switch",
            &acct_scope,
            Some(&sw),
            serde_json::json!({"entries": [{"subject_type": "member", "subject_id": mem, "level": "front", "is_primary": true}]}),
        );
        add("pref.set", &acct_scope, None, serde_json::json!({"key": "theme", "value": "dark"}));
        // R2b: the zone, then a schedule bound to it (D-200), so `system.time_rules` is pinned too
        add("system.set", &acct_scope, Some(&acct), serde_json::json!({"timezone": "Asia/Manila"}));
        add(
            "system.set",
            &acct_scope,
            Some(&acct),
            serde_json::json!({"time_rules": {"version": 1, "tz": "Asia/Manila", "transitions": [[0, 480]], "covered_until": 40_000_000_000_i64}}),
        );
        // R2b: a boolean relationship condition is stored as JSON text and pinned in the digest.
        add("reltype.set", &acct_scope, Some(&rel_ty), serde_json::json!({"name": "Allies", "is_symmetric": true}));
        add(
            "relationship.set",
            &acct_scope,
            Some(&rel),
            serde_json::json!({
                "form": "v2",
                "type_id": rel_ty,
                "ends": [
                    {"role": "peer", "kind": "member", "id": mem},
                    {"role": "peer", "kind": "member", "id": mem2}
                ],
                "condition": true
            }),
        );

        rebuild(&mut c).unwrap();
        let rules: Option<String> =
            c.query_row("SELECT time_rules FROM system WHERE account_id = ?1", [&acct], |r| r.get(0)).unwrap();
        assert!(rules.is_some_and(|r| r.contains("Asia/Manila")), "the v2 schedule projects (R2b)");
        let condition: Option<String> =
            c.query_row("SELECT condition FROM relationship WHERE id = ?1", [&rel], |r| r.get(0)).unwrap();
        assert_eq!(condition.as_deref(), Some("true"), "a boolean condition projects as JSON text (R2b)");

        // Assert every covered op kind produced projected rows so a silent no-op cannot hide in the digest.
        for table in [
            "system",
            "member",
            "member_group",
            "group_membership",
            "custom_state",
            "space",
            "space_permission",
            "channel",
            "channel_permission",
            "message",
            "message_author",
            "message_revision",
            "reaction",
            "handover_ack",
            "checklist_item_state",
            "read_state",
            "poll_vote",
            "poll_tally",
            "poll_close",
            "post",
            "post_author",
            "post_revision_diff",
            "member_list",
            "member_list_item",
            "bucket",
            "bucket_assignment",
            "switch",
            "front_interval",
            "pref",
            "relationship_type",
            "relationship",
            "relation_end",
            "message_fts",
            "post_fts",
        ] {
            let count: i64 = c.query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |r| r.get(0)).unwrap();
            assert!(count > 0, "golden pin expected projected rows in {table}");
        }
        let member_pronouns: Option<String> =
            c.query_row("SELECT pronouns FROM member WHERE id = ?1", [&mem], |r| r.get(0)).unwrap();
        assert_eq!(member_pronouns.as_deref(), Some("they/them"), "member.set must project");
        let pinned_at: Option<i64> =
            c.query_row("SELECT pinned_at FROM message WHERE id = ?1", [&msg], |r| r.get(0)).unwrap();
        assert!(pinned_at.is_some(), "message.pin must project pinned_at");
        let thread_count: i64 =
            c.query_row("SELECT count(*) FROM channel WHERE kind = 'thread'", [], |r| r.get(0)).unwrap();
        assert!(thread_count > 0, "thread channel.create must project");

        let mut hasher = sha2::Sha256::new();
        for table in DERIVED {
            let cols = match *table {
                "front_daily" | "scope_digest" | "identity_cache" => continue,
                "space" => crate::backup::SPACE_AUTHORITATIVE_COLS,
                "front_review" => "id, account_id, switch_a, switch_b, resolution, resolved_at",
                "read_state" => "channel_id, account_id, reader_member_id, last_read_message_id, last_read_message_at",
                _ => "*",
            };
            hasher.update(table.as_bytes());
            hasher.update([0xff]);
            let mut stmt = c.prepare(&format!("SELECT {cols} FROM \"{table}\"")).unwrap();
            let col_count = stmt.column_count();
            let mut rows = stmt.query([]).unwrap();
            let mut row_hashes: Vec<[u8; 32]> = Vec::new();
            while let Some(row) = rows.next().unwrap() {
                let mut rh = sha2::Sha256::new();
                for col in 0..col_count {
                    feed_sql_val(&mut rh, row.get_ref(col).unwrap());
                }
                row_hashes.push(rh.finalize().into());
            }
            row_hashes.sort();
            for rh in row_hashes {
                hasher.update(rh);
            }
        }
        for fts in ["message_fts", "post_fts"] {
            hasher.update(fts.as_bytes());
            let mut stmt = c.prepare(&format!("SELECT rowid, * FROM \"{fts}\" ORDER BY rowid")).unwrap();
            let col_count = stmt.column_count();
            let mut rows = stmt.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                for col in 0..col_count {
                    feed_sql_val(&mut hasher, row.get_ref(col).unwrap());
                }
            }
        }
        let digest = crate::hex(&hasher.finalize());
        assert_eq!(
            (PROJECTION_VERSION, digest.as_str()),
            PROJECTION_GOLDEN_PIN,
            "projection output or PROJECTION_VERSION changed (got version={PROJECTION_VERSION}, digest={digest}): \
             bump PROJECTION_VERSION and update PROJECTION_GOLDEN_PIN"
        );
    }

    #[test]
    fn rebuild_swap_leaves_no_wal_or_aside_files() {
        let target =
            std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("proj-swap-clean-{:016x}", rand::random::<u64>())));
        std::fs::create_dir_all(&root.0).unwrap();
        let db_path = root.0.join("chorus.db");
        {
            let mut c = crate::db::open(&db_path).unwrap();
            crate::db::migrate(&mut c).unwrap();
        }
        // Leftover aside file alongside an existing valid DB must not block rebuild_swap.
        let aside = set_aside_path(&db_path);
        std::fs::copy(&db_path, &aside).unwrap();

        rebuild_swap(&db_path).unwrap();
        assert!(!aside.exists(), "chorus.db.before-rebuild must not remain after rebuild_swap");
        assert!(!db_path.with_extension("db.rebuild").exists(), "fresh file must not remain");
        for ext in ["-wal", "-shm"] {
            assert!(
                !std::path::PathBuf::from(format!("{}{ext}", db_path.with_extension("db.rebuild").display())).exists(),
                "no fresh{ext} left behind"
            );
        }
        let kept: Vec<_> = std::fs::read_dir(&root.0)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("chorus.db.before-rebuild-"))
            .collect();
        assert_eq!(kept.len(), 1, "leftover aside was archived with a timestamp: {kept:?}");
    }

    fn seed_ops_db(path: &std::path::Path, ops: usize) {
        let mut c = crate::db::open(path).unwrap();
        crate::db::migrate(&mut c).unwrap();
        let now = 1_790_000_000_000i64;
        let acct = chorus_core::id::new_id(now as u64, [1; 10]);
        let space = chorus_core::id::new_id(now as u64, [2; 10]);
        let scope = format!("space:{space}");
        c.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', 'test', 0)", [&acct])
            .unwrap();
        crate::access::scope::grant(&c, &acct, &scope).unwrap();
        for i in 0..ops {
            let id = chorus_core::id::new_id((now + i as i64) as u64, [((i % 250) + 3) as u8; 10]);
            crate::ingest::server_op(
                &c,
                &acct,
                "space.create",
                &scope,
                Some(&id),
                serde_json::json!({"kind": "internal", "name": format!("Space {i}")}),
                now + i as i64,
            )
            .unwrap();
        }
    }

    #[test]
    fn recover_set_aside_refuses_empty_invalid_or_smaller_live_db_and_keeps_aside() {
        let target =
            std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("proj-recover-refuse-{:016x}", rand::random::<u64>())));
        std::fs::create_dir_all(&root.0).unwrap();
        let db_path = root.0.join("chorus.db");
        let aside = set_aside_path(&db_path);
        seed_ops_db(&aside, 2);

        // 1. Empty 0-byte chorus.db -> refuses, names both files, keeps aside untouched.
        std::fs::write(&db_path, b"").unwrap();
        let err = recover_set_aside(&db_path).unwrap_err().to_string();
        assert!(err.contains("chorus.db") && err.contains("before-rebuild"), "{err}");
        assert!(aside.is_file(), "aside must remain untouched");

        // 2. Non-SQLite chorus.db -> refuses, names both files, keeps aside untouched.
        std::fs::write(&db_path, b"not a sqlite database at all").unwrap();
        let err = recover_set_aside(&db_path).unwrap_err().to_string();
        assert!(err.contains("chorus.db") && err.contains("before-rebuild"), "{err}");
        assert!(aside.is_file());

        // 3. Valid SQLite DB with schema 0 (no Chorus schema) -> refuses, names both files.
        std::fs::remove_file(&db_path).unwrap();
        {
            let c = Connection::open(&db_path).unwrap();
            c.execute_batch("CREATE TABLE unrelated (x INT);").unwrap();
        }
        let err = recover_set_aside(&db_path).unwrap_err().to_string();
        assert!(err.contains("chorus.db") && err.contains("before-rebuild"), "{err}");
        assert!(aside.is_file());

        // 4. Valid Chorus schema with fewer ops (1 < 2) -> refuses, names both files.
        std::fs::remove_file(&db_path).unwrap();
        seed_ops_db(&db_path, 1);
        let err = recover_set_aside(&db_path).unwrap_err().to_string();
        assert!(err.contains("fewer ops") && err.contains("chorus.db") && err.contains("before-rebuild"), "{err}");
        assert!(aside.is_file());
        assert!(archived_set_aside_copies(&db_path).is_empty());

        // 5. Valid Chorus DB with >= ops but mismatched instance_id (missing vs present, or two
        // different instance_ids even when live has more ops) -> refuses, names both files.
        {
            let c = crate::db::open(&aside).unwrap();
            crate::db::set_meta(&c, "instance_id", "inst-aside").unwrap();
        }
        std::fs::remove_file(&db_path).unwrap();
        seed_ops_db(&db_path, 3);
        let err = recover_set_aside(&db_path).unwrap_err().to_string();
        assert!(
            err.contains("different instance") && err.contains("chorus.db") && err.contains("before-rebuild"),
            "{err}"
        );
        assert!(aside.is_file());
        assert!(archived_set_aside_copies(&db_path).is_empty());

        {
            let c = crate::db::open(&db_path).unwrap();
            crate::db::set_meta(&c, "instance_id", "inst-other").unwrap();
        }
        let err = recover_set_aside(&db_path).unwrap_err().to_string();
        assert!(
            err.contains("different instance") && err.contains("chorus.db") && err.contains("before-rebuild"),
            "{err}"
        );
        assert!(aside.is_file());
        assert!(archived_set_aside_copies(&db_path).is_empty());

        // 6. Valid Chorus DB with matching instance_id and >= ops (2 >= 2) -> archives aside.
        std::fs::remove_file(&db_path).unwrap();
        seed_ops_db(&db_path, 2);
        {
            let c = crate::db::open(&db_path).unwrap();
            crate::db::set_meta(&c, "instance_id", "inst-aside").unwrap();
        }
        recover_set_aside(&db_path).unwrap();
        assert!(!aside.exists(), "aside was archived");
        assert_eq!(archived_set_aside_copies(&db_path).len(), 1);
    }

    #[test]
    fn sparse_override_roundtrip_override_inherit_type_edit_after_rebuild() {
        use chorus_core::hlc::Hlc;
        use chorus_core::identity::{
            self, Directed, DirectedOverride, EffectOverrides, Effects, Moment, OneShown, Override, PresentOverride,
            PresentValue, ShowScope,
        };
        use chorus_core::op::Op;
        use chorus_core::time::TimeSource;
        use serde_json::json;

        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let id = |n: u8| chorus_core::id::new_id(1_790_000_000_000, [n; 10]);
        let acct = id(1);
        let scope = format!("account:{acct}");
        conn.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', 'sparse', 0)", [&acct])
            .unwrap();
        crate::access::scope::grant(&conn, &acct, &scope).unwrap();

        let mut seq = 1i64;
        let mut ops: Vec<Op> = Vec::new();
        let mut push = |c: &Connection, kind: &str, v: u32, entity: &str, payload: Value| {
            let ms = 1_790_000_000_000 + seq * 1000;
            let op = Op {
                id: chorus_core::id::new_id(ms as u64, [seq as u8; 10]),
                seq: Some(seq),
                hlc: Hlc::new(ms as u64, 0, 1),
                device_at: ms,
                tz_offset_min: 0,
                mono: None,
                boot_id: None,
                time_source: TimeSource::Auto,
                seen_seq: 0,
                device_id: Some("dev1".into()),
                account_id: Some(acct.clone()),
                member_id: None,
                scope: scope.clone(),
                kind: kind.into(),
                v,
                entity_id: Some(entity.into()),
                payload,
                occurred_at: Some(ms),
                received_at: Some(ms),
                unit: Vec::new(),
            };
            assert!(
                matches!(chorus_core::op::validate_new(&op), Ok(chorus_core::op::Known::Yes(_))),
                "op must validate_new cleanly: {op:?} -> {:?}",
                chorus_core::op::validate_new(&op)
            );
            seq += 1;
            crate::oplog::insert(c, &op, false, false).unwrap();
            after_insert(c, &op).unwrap();
            ops.push(op);
        };

        let m: Vec<String> = (10..18).map(id).collect();
        for (i, mid) in m.iter().enumerate() {
            push(&conn, "member.create", 1, mid, json!({"name": format!("m{}", i + 1)}));
        }

        // High-priority type T (priority 20) and low-priority type T_low (priority 10).
        let ty_hi = id(20);
        let ty_lo = id(21);
        push(&conn, "reltype.set", 1, &ty_hi, json!({"name": "High", "is_symmetric": false}));
        push(
            &conn,
            "reltype.set",
            2,
            &ty_hi,
            json!({
                "directional": true,
                "priority": 20,
                "see": "back",
                "act": "both",
                "inseparable": true,
                "one_shown": {"scopes": ["lists"]},
                "present": {"mentions": "both", "reading": "both"}
            }),
        );
        push(&conn, "reltype.set", 1, &ty_lo, json!({"name": "Low", "is_symmetric": false}));
        push(
            &conn,
            "reltype.set",
            2,
            &ty_lo,
            json!({
                "directional": true,
                "priority": 10,
                "see": "forward",
                "inseparable": true
            }),
        );

        let ends_pair = |a: &str, b: &str| {
            json!([
                {"role": "from", "kind": "member", "id": a},
                {"role": "to", "kind": "member", "id": b}
            ])
        };

        let r_untouched = id(30);
        let r_defer = id(31);
        let r_defer_lo = id(32);
        let r_veto = id(33);
        let r_veto_lo = id(34);
        let r_reset = id(35);

        // 1. Untouched row: inherits everything from ty_hi.
        push(
            &conn,
            "relationship.set",
            2,
            &r_untouched,
            json!({"form": "v2", "type_id": ty_hi, "ends": ends_pair(&m[0], &m[1])}),
        );
        // 2. Defer row: explicit JSON null defers to lower-priority ty_lo.
        push(
            &conn,
            "relationship.set",
            2,
            &r_defer,
            json!({
                "form": "v2",
                "type_id": ty_hi,
                "ends": ends_pair(&m[2], &m[3]),
                "see": null,
                "inseparable": null,
                "one_shown": null,
                "present": {"mentions": null}
            }),
        );
        push(
            &conn,
            "relationship.set",
            2,
            &r_defer_lo,
            json!({"form": "v2", "type_id": ty_lo, "ends": ends_pair(&m[2], &m[3])}),
        );
        // 3. Veto row: explicit "off" / false vetoes ty_lo.
        push(
            &conn,
            "relationship.set",
            2,
            &r_veto,
            json!({
                "form": "v2",
                "type_id": ty_hi,
                "ends": ends_pair(&m[4], &m[5]),
                "see": "off",
                "inseparable": false,
                "one_shown": "off",
                "present": "off"
            }),
        );
        push(
            &conn,
            "relationship.set",
            2,
            &r_veto_lo,
            json!({"form": "v2", "type_id": ty_lo, "ends": ends_pair(&m[4], &m[5])}),
        );
        // 4. Reset row: override with v2/v3, then reset back to "inherit" via v3.
        push(
            &conn,
            "relationship.set",
            3,
            &r_reset,
            json!({
                "form": "v2",
                "type_id": ty_hi,
                "ends": ends_pair(&m[6], &m[7]),
                "see": "off",
                "act": {"forward": false, "back": "inherit"},
                "inseparable": false,
                "present": {"mentions": "off"}
            }),
        );
        push(
            &conn,
            "relationship.set",
            3,
            &r_reset,
            json!({
                "form": "v2",
                "see": "inherit",
                "act": {"forward": "inherit", "back": "inherit"},
                "inseparable": "inherit",
                "present": {"mentions": "inherit"}
            }),
        );

        // Edit the type AFTER the rows were written and reset.
        push(
            &conn,
            "reltype.set",
            2,
            &ty_hi,
            json!({
                "see": "both",
                "see_messages": "both",
                "inseparable": true,
                "one_shown": {"scopes": ["lists", "fronts"]},
                "present": {"mentions": "both", "reading": "forward"}
            }),
        );

        // Rebuild SQLite projections from the op log.
        rebuild(&mut conn).unwrap();

        let read_raw = |row_id: &str| -> (Vec<(String, Option<String>)>, String) {
            let mut stmt = conn
                .prepare(
                    "SELECT see, act, side, shown, listed, posts, see_messages, inseparable, one_shown, present, clocks \
                     FROM relationship WHERE id = ?1",
                )
                .unwrap();
            stmt.query_row([row_id], |r| {
                let mut cols = Vec::new();
                for (idx, k) in identity::EFFECT_KEYS.iter().enumerate() {
                    let val = match r.get_ref(idx)? {
                        rusqlite::types::ValueRef::Null => None,
                        rusqlite::types::ValueRef::Integer(n) => Some(n.to_string()),
                        rusqlite::types::ValueRef::Text(t) => Some(String::from_utf8_lossy(t).into_owned()),
                        other => panic!("unexpected sql type {other:?}"),
                    };
                    cols.push(((*k).to_string(), val));
                }
                let clocks: String = r.get(10)?;
                Ok((cols, clocks))
            })
            .unwrap()
        };

        let col = |cols: &[(String, Option<String>)], k: &str| cols.iter().find(|(n, _)| n == k).unwrap().1.clone();

        // Verify SQLite preserves the four-state distinction verbatim after rebuild.
        let (untouched_cols, _) = read_raw(&r_untouched);
        assert_eq!(col(&untouched_cols, "see"), None);
        assert_eq!(col(&untouched_cols, "inseparable"), None);

        let (reset_cols, reset_clocks) = read_raw(&r_reset);
        assert_eq!(col(&reset_cols, "see"), None, "reset to inherit stores SQL NULL");
        assert_eq!(col(&reset_cols, "inseparable"), None, "reset to inherit stores SQL NULL");
        assert!(reset_clocks.contains("\"see\""), "clocks retains winning inherit HLC: {reset_clocks}");
        assert!(reset_clocks.contains("\"inseparable\""), "clocks retains winning inherit HLC: {reset_clocks}");

        let (defer_cols, _) = read_raw(&r_defer);
        assert_eq!(col(&defer_cols, "see").as_deref(), Some("null"), "explicit null stored as TEXT 'null'");
        assert_eq!(col(&defer_cols, "inseparable").as_deref(), Some("null"));
        assert_eq!(col(&defer_cols, "one_shown").as_deref(), Some("null"));

        let (veto_cols, _) = read_raw(&r_veto);
        assert_eq!(col(&veto_cols, "see").as_deref(), Some("off"));
        assert_eq!(col(&veto_cols, "inseparable").as_deref(), Some("0"));
        assert_eq!(col(&veto_cols, "one_shown").as_deref(), Some("off"));
        assert_eq!(col(&veto_cols, "present").as_deref(), Some("off"));

        // Decode from SQLite via shared core helper and compare against merged edited type.
        let edited_ty = Effects {
            see: Some(Directed::BOTH),
            act: Some(Directed::BOTH),
            see_messages: Some(Directed::BOTH),
            inseparable: Some(true),
            one_shown: Some(OneShown::In(vec![ShowScope::Lists, ShowScope::Fronts])),
            present: Some(PresentValue::ByPurpose(chorus_core::sort::map([
                ("mentions".into(), Directed::BOTH),
                ("reading".into(), Directed::FORWARD),
            ]))),
            ..Default::default()
        };

        let decode = |cols: &[(String, Option<String>)]| -> EffectOverrides {
            let pairs: Vec<(&str, Option<&str>)> = cols.iter().map(|(k, v)| (k.as_str(), v.as_deref())).collect();
            identity::decode_sql_effects(&pairs).unwrap()
        };

        let ov_untouched = decode(&untouched_cols);
        let ov_reset = decode(&reset_cols);
        let ov_defer = decode(&defer_cols);
        let ov_veto = decode(&veto_cols);

        assert_eq!(ov_untouched.merged_over(&edited_ty), edited_ty);
        assert_eq!(ov_reset.merged_over(&edited_ty), edited_ty, "reset row follows edited type");
        assert_eq!(ov_defer.see, Override::Defer);
        assert_eq!(ov_defer.inseparable, Override::Defer);
        assert_eq!(ov_defer.one_shown, Override::Defer);
        let defer_merged = ov_defer.merged_over(&edited_ty);
        assert_eq!(defer_merged.see, None, "defer drops type's see");
        assert_eq!(defer_merged.inseparable, None, "defer drops type's inseparable");
        assert_eq!(defer_merged.one_shown, None, "defer drops type's one_shown");
        assert_eq!(
            defer_merged.present,
            Some(PresentValue::ByPurpose(chorus_core::sort::map([("reading".into(), Directed::FORWARD)]))),
            "defer drops only mentions, keeps reading from type"
        );
        assert_eq!(ov_veto.see, Override::Set(DirectedOverride::OFF));
        assert_eq!(ov_veto.inseparable, Override::Set(false));
        assert_eq!(ov_veto.present, Override::Set(PresentOverride::Off));
        let veto_merged = ov_veto.merged_over(&edited_ty);
        assert_eq!(veto_merged.see, Some(Directed::OFF));
        assert_eq!(veto_merged.inseparable, Some(false));
        assert_eq!(veto_merged.present, Some(PresentValue::Off));

        // Also verify full core model::project -> device_config -> resolve matches, under the
        // release that lets custom types act (ident4, R2a2; R2a1 r2 H1 gates acting on it).
        let proj = chorus_core::model::project(ops.iter());
        let cfg = identity::Config {
            release_caps: Some(&[
                chorus_core::sync::CAP_SEAL1,
                chorus_core::sync::CAP_IDENT2,
                chorus_core::sync::CAP_IDENT4,
            ]),
            ..identity::device_config(&proj.canonical(), &acct)
        };
        let mut body = chorus_core::front_system::Front::new(acct.clone(), "Body".into());
        body.authorship_layers = None;
        body.notification_layers = None;
        body.set_presence(
            [&m[0], &m[2], &m[4], &m[6]]
                .into_iter()
                .map(|mid| chorus_core::front_system::Presence {
                    subject_type: chorus_core::front::SubjectType::Member,
                    subject_id: mid.clone(),
                    layer_id: "front".into(),
                    is_primary: false,
                })
                .collect(),
        );
        let system = chorus_core::front_system::System {
            layers: chorus_core::map::Map::new(),
            fronts: chorus_core::sort::map([(acct.clone(), body)]),
        };
        let resolved = system.resolve();
        let presence = chorus_core::front_projection::Current { system, resolved };
        let out = identity::resolve(&cfg, &Moment { at: 100, presence: &presence, reader: None });
        let counted = out.counted.value();
        // m0->m1 (untouched) and m6->m7 (reset): edited ty_hi has inseparable=true -> in same inseparable class!
        assert!(counted.inseparable.get(&m[0]).is_some_and(|s| s.contains(&m[1])), "untouched inherits edited ty_hi");
        assert!(counted.inseparable.get(&m[6]).is_some_and(|s| s.contains(&m[7])), "reset row inherits edited ty_hi");
        // m2->m3 (defer): defers to ty_lo which has inseparable=true -> in same inseparable class!
        assert!(counted.inseparable.get(&m[2]).is_some_and(|s| s.contains(&m[3])), "defer falls through to ty_lo");
        // m4->m5 (veto): explicit inseparable=false vetoes ty_lo -> NOT in inseparable class!
        assert!(!counted.inseparable.contains_key(&m[4]), "veto blocks lower-priority ty_lo");
        // Also verify `see` edges: m2->m3 deferred to ty_lo (`see: forward`), m4->m5 vetoed (`see: off`).
        let see_edges = counted.edges.get(&identity::Effect::See).map(Vec::as_slice).unwrap_or(&[]);
        assert!(see_edges.iter().any(|e| e.from == m[2] && e.to == m[3]), "defer gets ty_lo see: forward");
        assert!(!see_edges.iter().any(|e| e.from == m[3] && e.to == m[2]), "defer ignored ty_hi see: both");
        assert!(!see_edges.iter().any(|e| e.from == m[4] || e.to == m[4]), "veto blocks ty_lo see");
    }

    #[test]
    fn delayed_migration_cannot_overwrite_explicit_contains_target() {
        use chorus_core::hlc::Hlc;
        use chorus_core::identity::{self, Moment};
        use chorus_core::op::Op;
        use chorus_core::time::TimeSource;
        use serde_json::json;

        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let id = |n: u8| chorus_core::id::new_id(1_790_000_000_000, [n; 10]);
        let acct = id(1);
        let scope = format!("account:{acct}");
        conn.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', 'prov', 0)", [&acct])
            .unwrap();
        crate::access::scope::grant(&conn, &acct, &scope).unwrap();

        let m_sub = id(10);
        let m_del = id(11);
        let m_mig_only = id(12);
        let m_tie = id(13);
        let p_in_g1 = id(14);
        let p_in_g2 = id(15);
        let g1 = id(20);
        let g2 = id(21);
        let contains_ty = identity::contains_type_id(&acct);
        let legacy_sub = identity::legacy_contains_id(&acct, &m_sub);
        let legacy_del = identity::legacy_contains_id(&acct, &m_del);
        let legacy_mig_only = identity::legacy_contains_id(&acct, &m_mig_only);
        let legacy_tie = identity::legacy_contains_id(&acct, &m_tie);

        let mut seq = 1i64;
        let mut ops: Vec<Op> = Vec::new();
        let mut push_at = |c: &Connection,
                           op_id: String,
                           ms: i64,
                           node: u32,
                           kind: &str,
                           v: u32,
                           entity: Option<&str>,
                           payload: Value|
         -> Op {
            let op = Op {
                id: op_id,
                seq: Some(seq),
                hlc: Hlc::new(ms as u64, 0, node),
                device_at: ms,
                tz_offset_min: 0,
                mono: None,
                boot_id: None,
                time_source: TimeSource::Auto,
                seen_seq: 0,
                device_id: Some(format!("dev{node}")),
                account_id: Some(acct.clone()),
                member_id: None,
                scope: scope.clone(),
                kind: kind.into(),
                v,
                entity_id: entity.map(str::to_string),
                payload,
                occurred_at: Some(ms),
                received_at: Some(ms),
                unit: Vec::new(),
            };
            assert!(
                matches!(chorus_core::op::validate_new(&op), Ok(chorus_core::op::Known::Yes(_))),
                "invalid op: {op:?} -> {:?}",
                chorus_core::op::validate_new(&op)
            );
            seq += 1;
            crate::oplog::insert(c, &op, false, false).unwrap();
            after_insert(c, &op).unwrap();
            ops.push(op.clone());
            op
        };

        let base = 1_790_000_100_000i64;
        for (i, mid) in [&m_sub, &m_del, &m_mig_only, &m_tie, &p_in_g1, &p_in_g2].into_iter().enumerate() {
            push_at(
                &conn,
                id(40 + i as u8),
                base + i as i64,
                1,
                "member.create",
                1,
                Some(mid),
                json!({"name": format!("m{i}")}),
            );
        }
        push_at(&conn, id(50), base + 10, 1, "group.create", 1, Some(&g1), json!({"name": "G1", "kind": "subsystem"}));
        push_at(&conn, id(51), base + 11, 1, "group.create", 1, Some(&g2), json!({"name": "G2", "kind": "subsystem"}));
        push_at(&conn, id(52), base + 12, 1, "group.add_member", 1, Some(&g1), json!({"member_id": p_in_g1}));
        push_at(&conn, id(53), base + 13, 1, "group.add_member", 1, Some(&g2), json!({"member_id": p_in_g2}));
        let (cty_id, [v1, v2]) = identity::template_patches(&acct, "contains").unwrap();
        assert_eq!(cty_id, contains_ty);
        push_at(&conn, id(54), base + 14, 1, "reltype.set", 1, Some(&contains_ty), v1);
        push_at(&conn, id(55), base + 15, 1, "reltype.set", 2, Some(&contains_ty), v2);

        let contains_ends = |m: &str, g: &str| {
            json!([
                {"role": "from", "kind": "member", "id": m},
                {"role": "to", "kind": "group", "id": g}
            ])
        };

        // Case 1: pref G1 at h1, explicit edit G2 at h2, delayed stale migration G1 at h3 > h2.
        let p1 = push_at(
            &conn,
            id(60),
            base + 1000,
            1,
            "pref.set",
            1,
            None,
            json!({"device": "", "key": format!("member_subsystem:{m_sub}"), "value": g1}),
        );
        let e1 = push_at(
            &conn,
            id(61),
            base + 2000,
            2,
            "relationship.set",
            2,
            Some(&legacy_sub),
            json!({"form": "v2", "type_id": contains_ty, "ends": contains_ends(&m_sub, &g2)}),
        );
        push_at(
            &conn,
            id(62),
            base + 2000,
            2,
            "pref.set",
            1,
            None,
            json!({"device": "", "key": format!("member_subsystem:{m_sub}"), "value": g2}),
        );
        // Stale offline migration at h3 > h2 carrying migration_source = p1.id.
        push_at(
            &conn,
            id(63),
            base + 5000,
            1,
            "relationship.set",
            2,
            Some(&legacy_sub),
            json!({"form": "v2", "type_id": contains_ty, "ends": contains_ends(&m_sub, &g1), "migration_source": p1.id}),
        );

        // Case 2: explicit relationship.delete at h2 survives delayed migration at h3 > h2.
        let p_del = push_at(
            &conn,
            id(70),
            base + 1000,
            1,
            "pref.set",
            1,
            None,
            json!({"device": "", "key": format!("member_subsystem:{m_del}"), "value": g1}),
        );
        let e_del_create = push_at(
            &conn,
            id(71),
            base + 1500,
            2,
            "relationship.set",
            2,
            Some(&legacy_del),
            json!({"form": "v2", "type_id": contains_ty, "ends": contains_ends(&m_del, &g1)}),
        );
        let e_del = push_at(&conn, id(72), base + 2000, 2, "relationship.delete", 1, Some(&legacy_del), json!({}));
        push_at(
            &conn,
            id(73),
            base + 5000,
            1,
            "relationship.set",
            2,
            Some(&legacy_del),
            json!({"form": "v2", "type_id": contains_ty, "ends": contains_ends(&m_del, &g1), "migration_source": p_del.id}),
        );

        // Case 3: migration-only row at h5 has link_hlc = NULL so older device's pref at h2 wins.
        let p_mig = push_at(
            &conn,
            id(80),
            base + 2000,
            1,
            "pref.set",
            1,
            None,
            json!({"device": "", "key": format!("member_subsystem:{m_mig_only}"), "value": g2}),
        );
        push_at(
            &conn,
            id(81),
            base + 6000,
            2,
            "relationship.set",
            2,
            Some(&legacy_mig_only),
            json!({"form": "v2", "type_id": contains_ty, "ends": contains_ends(&m_mig_only, &g1), "migration_source": p_mig.id}),
        );

        // Case 4: equal-HLC tie between pref.op_id and link_op_id (smaller op id wins).
        // Give pref the smaller op id so pref (G1) beats explicit row (G2) at identical HLC!
        let tie_ms = base + 3000;
        let id_smaller = chorus_core::id::new_id(tie_ms as u64, [1; 10]);
        let id_larger = chorus_core::id::new_id(tie_ms as u64, [9; 10]);
        assert!(id_smaller < id_larger);
        push_at(
            &conn,
            id_larger.clone(),
            tie_ms,
            1,
            "relationship.set",
            2,
            Some(&legacy_tie),
            json!({"form": "v2", "type_id": contains_ty, "ends": contains_ends(&m_tie, &g2)}),
        );
        push_at(
            &conn,
            id_smaller.clone(),
            tie_ms,
            1,
            "pref.set",
            1,
            None,
            json!({"device": "", "key": format!("member_subsystem:{m_tie}"), "value": g1}),
        );

        struct ProvRow {
            cseq: Option<i64>,
            chlc: Option<String>,
            lhlc: Option<String>,
            lop: Option<String>,
            exp_ends: Option<String>,
            exp_del: Option<i64>,
        }
        let verify_sql = |c: &Connection| {
            // Case 1: explicit target G2 preserved in explicit_ends, link_hlc, link_op_id, relation_end.
            let ProvRow { cseq, chlc, lhlc, lop, exp_ends, exp_del } = c
                .query_row(
                    "SELECT created_seq, created_hlc, link_hlc, link_op_id, explicit_ends, explicit_deleted \
                     FROM relationship WHERE id = ?1",
                    [&legacy_sub],
                    |r| {
                        Ok(ProvRow {
                            cseq: r.get(0)?,
                            chlc: r.get(1)?,
                            lhlc: r.get(2)?,
                            lop: r.get(3)?,
                            exp_ends: r.get(4)?,
                            exp_del: r.get(5)?,
                        })
                    },
                )
                .unwrap();
            assert_eq!(cseq, e1.seq);
            assert_eq!(chlc.as_deref(), Some(e1.hlc.to_string().as_str()));
            assert_eq!(lhlc.as_deref(), Some(e1.hlc.to_string().as_str()));
            assert_eq!(lop.as_deref(), Some(e1.id.as_str()));
            assert_eq!(exp_del, Some(0));
            let parsed_ends: Value = serde_json::from_str(&exp_ends.unwrap()).unwrap();
            assert_eq!(parsed_ends, contains_ends(&m_sub, &g2));
            let to_end: String = c
                .query_row(
                    "SELECT end_id FROM relation_end WHERE relationship_id = ?1 AND role = 'to'",
                    [&legacy_sub],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(to_end, g2, "relation_end keeps explicit target G2, not delayed migration G1");

            // Case 2: explicit delete survives delayed migration.
            let (lhlc, lop, exp_del, cseq): (Option<String>, Option<String>, Option<i64>, Option<i64>) = c
                .query_row(
                    "SELECT link_hlc, link_op_id, explicit_deleted, created_seq FROM relationship WHERE id = ?1",
                    [&legacy_del],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap();
            assert_eq!(cseq, e_del_create.seq);
            assert_eq!(lhlc.as_deref(), Some(e_del.hlc.to_string().as_str()));
            assert_eq!(lop.as_deref(), Some(e_del.id.as_str()));
            assert_eq!(exp_del, Some(1));

            // Case 3: migration-only row has NULL link_hlc / link_op_id / explicit_ends.
            let (lhlc, lop, exp_ends): (Option<String>, Option<String>, Option<String>) = c
                .query_row(
                    "SELECT link_hlc, link_op_id, explicit_ends FROM relationship WHERE id = ?1",
                    [&legacy_mig_only],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(lhlc, None);
            assert_eq!(lop, None);
            assert_eq!(exp_ends, None);

            // Case 4: pref.op_id persisted for equal-HLC tie-break.
            let pref_op: Option<String> = c
                .query_row(
                    "SELECT op_id FROM pref WHERE account_id = ?1 AND device_id = '' AND key = ?2",
                    params![acct, format!("member_subsystem:{m_tie}")],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(pref_op.as_deref(), Some(id_smaller.as_str()));
        };

        // Check both live projection and after full rebuild!
        verify_sql(&conn);
        rebuild(&mut conn).unwrap();
        verify_sql(&conn);

        // Verify core model::project -> device_config -> resolve agrees on all 4 cases!
        let proj = chorus_core::model::project(ops.iter());
        let cfg = identity::device_config(&proj.canonical(), &acct);
        let body = chorus_core::front_system::Front::new(acct.clone(), "Body".into());
        let system = chorus_core::front_system::System {
            layers: chorus_core::map::Map::new(),
            fronts: chorus_core::sort::map([(acct.clone(), body)]),
        };
        let resolved = system.resolve();
        let presence = chorus_core::front_projection::Current { system, resolved };
        let out = identity::resolve(&cfg, &Moment { at: base + 10_000, presence: &presence, reader: None });
        let see_edges = out.counted.value().edges.get(&identity::Effect::See).map(Vec::as_slice).unwrap_or(&[]);
        // Case 1: m_sub contains G2 (p_in_g2 reaches m_sub via see:back), NOT G1.
        assert!(see_edges.iter().any(|e| e.from == p_in_g2 && e.to == m_sub), "explicit G2 survives delayed migration");
        assert!(!see_edges.iter().any(|e| e.from == p_in_g1 && e.to == m_sub), "stale G1 migration must not win");
        // Case 2: m_del was explicitly deleted -> no edge.
        assert!(!see_edges.iter().any(|e| e.to == m_del), "explicit delete survives delayed migration");
        // Case 3: m_mig_only follows pref G2 despite migration-only row at higher HLC carrying G1.
        assert!(see_edges.iter().any(|e| e.from == p_in_g2 && e.to == m_mig_only), "pref beats migration-only row");
        assert!(!see_edges.iter().any(|e| e.from == p_in_g1 && e.to == m_mig_only));
        // Case 4: equal-HLC tie: smaller op_id (pref G1) beats larger op_id (explicit row G2).
        assert!(see_edges.iter().any(|e| e.from == p_in_g1 && e.to == m_tie), "smaller op_id wins equal-HLC tie");
        assert!(!see_edges.iter().any(|e| e.from == p_in_g2 && e.to == m_tie));
    }
}
