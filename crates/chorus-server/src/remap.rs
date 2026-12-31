//! Remap records on the server (IDENTITY §3.2, §3.3; step 1 slice I3a, D-520).
//!
//! What a remap's plan becomes is [`plan`]'s (D-548). Here, three things, each the one place it happens:
//! - [`project`]: `remap.create` and `remap.reverse` into `remap`, `remap_entry` and `remap_member`
//!   (migration 0042);
//! - [`load`]: those rows for one account, handed to `chorus_core::identity::lineage::from_rows`, the
//!   one reader of the remap tables on devices and here (D-443; `tests/access_choke_point.rs` guards
//!   it). `access::identity` fills `Config.lineage` from it (I3f);
//! - [`refusal`]: what ingest refuses beyond `op::validate_new` (`ingest::foreign_reference` asks it):
//!   another account's member or companion op, a `scope: full` remap leaving out a live member, a
//!   second create for the same id.

use chorus_core::identity::lineage::{self, EntryRow, Lineage, MemberRow, Remap, RemapRow};
use chorus_core::op::Op;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

pub mod plan;
pub mod share;

/// The refusal of a second `remap.create` for an id (§3.2: immutable once made, like a message).
pub const ALREADY_EXISTS: &str = "that remap already exists";
/// The refusal of a remap whose companion manifest names another account's op (§3.2).
pub const FOREIGN_COMPANION: &str = "This remap names a change of another account.";

/// Project a `remap.create` or `remap.reverse` (`project::project_insert` dispatches here). A create
/// fills its row once: ingest refuses a second, so a replay of the log meets one. A reversal is LWW by
/// canonical (HLC, id) on the row, and may arrive before its create (an offline device): its row then
/// waits with no create, which [`load`] leaves out.
pub fn project(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    let Some(id) = o.entity() else { return Ok(()) };
    let Some(account) = o.scope.strip_prefix("account:") else { return Ok(()) };
    if o.kind == "remap.reverse" {
        let excluded = if crate::project::is_rebuilding() {
            // `rebuild_on` runs `recompute_reversals` once per checkpointed account after `held::rebuild_all`.
            std::collections::BTreeSet::new()
        } else {
            crate::held::load_ledger(conn, account)?.map(|l| l.excluded_reversals).unwrap_or_default()
        };
        return recompute_reversals_for_entity(conn, account, id, &excluded);
    }
    // `validate_new` checked the payload at ingest; a stored op that does not parse projects nothing
    let Ok(r) = serde_json::from_value::<Remap>(o.payload.clone()) else { return Ok(()) };
    let word = |v: Value| v.as_str().unwrap_or_default().to_string();
    let made = conn
        .prepare_cached(
            "INSERT INTO remap (id, account_id, effective_at, until_at, scope, root_id, maintainer_id, visibility,
               companion_ids, created_at, hlc, op_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(id) DO UPDATE SET effective_at = excluded.effective_at, until_at = excluded.until_at,
               scope = excluded.scope, root_id = excluded.root_id, maintainer_id = excluded.maintainer_id,
               visibility = excluded.visibility, companion_ids = excluded.companion_ids,
               created_at = excluded.created_at, hlc = excluded.hlc, op_id = excluded.op_id
             WHERE remap.op_id IS NULL",
        )?
        .execute(params![
            id,
            account,
            r.effective_at,
            r.until_at,
            word(serde_json::to_value(r.scope)?),
            r.root,
            r.maintainer,
            r.visibility.as_ref().filter(|v| !v.is_null()).map(Value::to_string),
            serde_json::to_string(&r.companion_ids)?,
            o.time(),
            o.hlc.to_string(),
            o.id,
        ])?;
    if made == 0 {
        return Ok(());
    }
    let mut entry = conn.prepare_cached(
        "INSERT OR IGNORE INTO remap_entry (remap_id, entry_id, position, mode, past, counts, handles)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    let mut member = conn.prepare_cached(
        "INSERT OR IGNORE INTO remap_member (remap_id, entry_id, side, member_id, position) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (position, e) in r.entries.iter().enumerate() {
        entry.execute(params![
            id,
            e.id,
            position as i64,
            word(serde_json::to_value(e.mode)?),
            word(serde_json::to_value(e.past)?),
            word(serde_json::to_value(e.counts)?),
            word(serde_json::to_value(e.handles)?),
        ])?;
        for (side, ids) in [("from", &e.from), ("to", &e.to)] {
            for (position, m) in ids.iter().enumerate() {
                member.execute(params![id, e.id, side, m, position as i64])?;
            }
        }
    }
    Ok(())
}

/// Take what [`project`] made of the held remap `op_id`, which is being deleted for good (IDENTITY §8.7). No
/// other op names its remap, so there is no reversal that needs the row; if there is one after all, the row
/// is made again from it (`held::sign_after_erase`).
pub(crate) fn erase_create(conn: &Connection, account: &str, op_id: &str) -> anyhow::Result<()> {
    let remap: Option<String> = conn
        .prepare_cached("SELECT id FROM remap WHERE account_id = ?1 AND op_id = ?2")?
        .query_row([account, op_id], |r| r.get(0))
        .optional()?;
    let Some(remap) = remap else { return Ok(()) };
    for sql in [
        "DELETE FROM remap_member WHERE remap_id = ?1",
        "DELETE FROM remap_entry WHERE remap_id = ?1",
        "DELETE FROM remap WHERE id = ?1",
    ] {
        conn.execute(sql, [&remap])?;
    }
    Ok(())
}

const REMAPS: &str = "SELECT id, effective_at, until_at, scope, root_id, maintainer_id, visibility, companion_ids,
               reversed_at, hlc
             FROM remap WHERE account_id = ?1 AND op_id IS NOT NULL";

const REMAP_ENTRIES: &str = "SELECT e.remap_id, e.entry_id, e.position, e.mode, e.past, e.counts, e.handles
             FROM remap_entry e JOIN remap r ON r.id = e.remap_id WHERE r.account_id = ?1";

const REMAP_MEMBERS: &str = "SELECT m.remap_id, m.entry_id, m.side, m.member_id, m.position
             FROM remap_member m JOIN remap r ON r.id = m.remap_id WHERE r.account_id = ?1";

const HAS_ANY: &str = "SELECT EXISTS(SELECT 1 FROM remap WHERE account_id = ?1 AND op_id IS NOT NULL)";

/// Whether `account` has any projected remap row (an indexed lookup on `remap_account`). Used by
/// `access::identity` to keep the no-remap fast path zero-overhead for accounts without remaps.
pub fn has_any(conn: &Connection, account: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(HAS_ANY)?.query_row([account], |r| r.get(0))
}

/// Every read statement `remap` runs for the identity loader, for the plan test.
pub fn statements() -> Vec<(&'static str, String)> {
    vec![
        ("remaps", REMAPS.to_string()),
        ("remap entries", REMAP_ENTRIES.to_string()),
        ("remap members", REMAP_MEMBERS.to_string()),
        ("has any remap", HAS_ANY.to_string()),
    ]
}

fn max_known_reverse_version() -> u32 {
    chorus_core::op::spec("remap.reverse").map_or(0, |s| s.v)
}

/// Recompute `remap.reversed_at / reversed_hlc / reversed_op` for one remap entity through the one
/// `lineage::winning_reversal` choke point (D-443, D-544, Opus M6, Astra M7). Skips opaque future
/// versions (`v > spec.v`), purged tombstones, malformed payloads, and ops in `excluded`.
fn recompute_reversals_for_entity(
    conn: &Connection,
    account: &str,
    entity: &str,
    excluded: &std::collections::BTreeSet<String>,
) -> anyhow::Result<()> {
    let scope = format!("account:{account}");
    let max_v = max_known_reverse_version();
    let mut st = conn.prepare_cached(
        "SELECT id, payload, v, hlc, occurred_at, device_at FROM op
         WHERE scope = ?1 AND status = 'applied' AND kind = 'remap.reverse' AND entity_id = ?2",
    )?;
    let mut list: Vec<Reversal> = Vec::new();
    let mut rows = st.query(params![scope, entity])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        let payload_str: String = r.get(1)?;
        let v: u32 = r.get(2)?;
        if v == 0 || v > max_v {
            continue;
        }
        let payload = crate::oplog::parse_payload(&payload_str);
        if chorus_core::op::is_purged(&payload) || lineage::reverse_problem(&payload).is_some() {
            continue;
        }
        let hlc: chorus_core::hlc::Hlc = r.get::<_, String>(3)?.parse().unwrap_or_default();
        let occurred: Option<i64> = r.get(4)?;
        let device_at: i64 = r.get(5)?;
        let reversed = payload.get("reversed").and_then(Value::as_bool).unwrap_or(false);
        list.push((hlc, id, reversed, occurred.unwrap_or(device_at)));
    }
    write_reversal(conn, account, entity, &list, excluded)
}

/// One `remap.reverse` as the winner rule reads it: clock, op id, reversed, when.
type Reversal = (chorus_core::hlc::Hlc, String, bool, i64);

/// The winner of `list` onto `entity`'s row. The row is a pure function of the log and `excluded`: a
/// winning reversal waits on a row of its own while its create has not arrived, and with no winner such
/// a row goes. A row left behind (or missing) is a projection a rebuild does not make, and one such
/// row stops every backup.
fn write_reversal(
    conn: &Connection,
    account: &str,
    entity: &str,
    list: &[Reversal],
    excluded: &std::collections::BTreeSet<String>,
) -> anyhow::Result<()> {
    let winner = lineage::winning_reversal(list.iter().map(|(hlc, id, rev, _)| (*hlc, id.as_str(), *rev)), excluded);
    match winner {
        Some((hlc, op_id, reversed)) => {
            let time = list.iter().find(|(_, id, _, _)| id == &op_id).map(|(_, _, _, t)| *t).unwrap_or(0);
            conn.prepare_cached(
                "INSERT INTO remap (id, account_id, reversed_at, reversed_hlc, reversed_op) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(id) DO UPDATE SET reversed_at = excluded.reversed_at,
                   reversed_hlc = excluded.reversed_hlc, reversed_op = excluded.reversed_op",
            )?
            .execute(params![entity, account, reversed.then_some(time), hlc.to_string(), op_id])?;
        }
        None => {
            conn.prepare_cached("DELETE FROM remap WHERE id = ?1 AND account_id = ?2 AND op_id IS NULL")?
                .execute(params![entity, account])?;
            conn.prepare_cached(
                "UPDATE remap SET reversed_at = NULL, reversed_hlc = NULL, reversed_op = NULL
                 WHERE id = ?1 AND account_id = ?2",
            )?
            .execute(params![entity, account])?;
        }
    }
    Ok(())
}

/// Recompute `remap.reversed_at / reversed_hlc / reversed_op` for `account` from the op log,
/// skipping opaque future versions and every `remap.reverse` op id in `excluded` (I2a2a, D-544).
/// Called on both entering and leaving `apply` for a held reversal and at the end of rebuild.
pub fn recompute_reversals(
    conn: &Connection,
    account: &str,
    excluded: &std::collections::BTreeSet<String>,
) -> anyhow::Result<()> {
    let scope = format!("account:{account}");
    let max_v = max_known_reverse_version();
    let mut st = conn.prepare_cached(
        "SELECT id, entity_id, payload, v, hlc, occurred_at, device_at FROM op
         WHERE scope = ?1 AND status = 'applied' AND kind = 'remap.reverse' AND entity_id IS NOT NULL",
    )?;
    let mut by_entity: std::collections::BTreeMap<String, Vec<Reversal>> = std::collections::BTreeMap::new();
    let mut rows = st.query([scope])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        let entity: String = r.get(1)?;
        let payload_str: String = r.get(2)?;
        let v: u32 = r.get(3)?;
        if v == 0 || v > max_v {
            continue;
        }
        let payload = crate::oplog::parse_payload(&payload_str);
        if chorus_core::op::is_purged(&payload) || lineage::reverse_problem(&payload).is_some() {
            continue;
        }
        let hlc: chorus_core::hlc::Hlc = r.get::<_, String>(4)?.parse().unwrap_or_default();
        let occurred: Option<i64> = r.get(5)?;
        let device_at: i64 = r.get(6)?;
        let reversed = payload.get("reversed").and_then(Value::as_bool).unwrap_or(false);
        by_entity.entry(entity).or_default().push((hlc, id, reversed, occurred.unwrap_or(device_at)));
    }
    let existing: Vec<String> = conn
        .prepare_cached("SELECT id FROM remap WHERE account_id = ?1")?
        .query_map([account], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut entities: std::collections::BTreeSet<String> = existing.into_iter().collect();
    entities.extend(by_entity.keys().cloned());
    for entity in entities {
        write_reversal(conn, account, &entity, by_entity.get(&entity).map_or(&[], Vec::as_slice), excluded)?;
    }
    Ok(())
}

/// Check whether `account` owns a projected `remap.create` row for `remap_id` without decoding
/// any projection fields. Used by [`share::stop`] so Stop always clears readers and rotates even
/// when projection data is damaged.
pub(crate) fn has_owned_create(conn: &Connection, account: &str, remap_id: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM remap WHERE account_id = ?1 AND id = ?2 AND op_id IS NOT NULL)")?
        .query_row(params![account, remap_id], |r| r.get(0))
}

/// Owned remaps loaded for [`share`] and [`load`]: decoded [`Lineage`], optional held [`Ledger`],
/// plus every owned create id (`op_id IS NOT NULL`), the subset whose projection rows could not be
/// decoded cleanly (e.g. `NULL` or non-integer `effective_at`), and the first decode error seen
/// (including rows whose id itself could not be decoded).
pub(crate) struct LoadedRemaps {
    pub lineage: Lineage,
    pub ledger: Option<chorus_core::identity::held::Ledger>,
    pub owned_ids: std::collections::BTreeSet<String>,
    pub damaged_ids: std::collections::BTreeSet<String>,
    pub decode_error: Option<rusqlite::Error>,
}

/// All projected creates for `account` (including held/excluded ones), plus the held ledger if
/// any. Used by [`share`] so held and damaged remaps are distinguished from unknown remaps without
/// a second reader of `remap_entry` or `remap_member` (D-443).
pub(crate) fn load_with_held(conn: &Connection, account: &str) -> anyhow::Result<LoadedRemaps> {
    let mut owned_ids = std::collections::BTreeSet::new();
    let mut damaged_ids = std::collections::BTreeSet::new();
    let mut decode_error: Option<rusqlite::Error> = None;
    let mut remaps = Vec::new();
    {
        let mut st = conn.prepare_cached(REMAPS)?;
        let mut rows = st.query([account])?;
        while let Some(r) = rows.next()? {
            let id = match r.get::<_, String>(0) {
                Ok(id) => id,
                Err(err) => {
                    decode_error.get_or_insert(err);
                    continue;
                }
            };
            owned_ids.insert(id.clone());
            let decoded = (|| -> rusqlite::Result<RemapRow> {
                let json = |s: Option<String>| s.and_then(|s| serde_json::from_str::<Value>(&s).ok());
                // `effective_at` is required on every projected create (`op_id IS NOT NULL`);
                // `NULL` or a non-integer value is damaged projection data, never `0`.
                let effective_at: i64 = r.get(1)?;
                let until_at: Option<i64> = r.get(2)?;
                let scope: String = r.get(3)?;
                let root_id: Option<String> = r.get(4)?;
                let maintainer_id: Option<String> = r.get(5)?;
                let visibility = json(r.get(6)?);
                let companion_ids = json(r.get(7)?).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
                let reversed_at: Option<i64> = r.get(8)?;
                let hlc = r.get::<_, Option<String>>(9)?.and_then(|h| h.parse().ok()).unwrap_or_default();
                Ok(RemapRow {
                    id: id.clone(),
                    effective_at,
                    until_at,
                    scope,
                    root_id,
                    maintainer_id,
                    visibility,
                    companion_ids,
                    reversed_at,
                    hlc,
                })
            })();
            match decoded {
                Ok(row) => remaps.push(row),
                Err(err) => {
                    decode_error.get_or_insert(err);
                    damaged_ids.insert(id);
                }
            }
        }
    }
    let mut entries = Vec::new();
    {
        let mut st = conn.prepare_cached(REMAP_ENTRIES)?;
        let mut rows = st.query([account])?;
        while let Some(r) = rows.next()? {
            let remap_id = match r.get::<_, String>(0) {
                Ok(id) => id,
                Err(err) => {
                    decode_error.get_or_insert(err);
                    continue;
                }
            };
            let decoded = (|| -> rusqlite::Result<EntryRow> {
                Ok(EntryRow {
                    remap_id: remap_id.clone(),
                    entry_id: r.get(1)?,
                    position: r.get(2)?,
                    mode: r.get(3)?,
                    past: r.get(4)?,
                    counts: r.get(5)?,
                    handles: r.get(6)?,
                })
            })();
            match decoded {
                Ok(e) => entries.push(e),
                Err(err) => {
                    decode_error.get_or_insert(err);
                    damaged_ids.insert(remap_id);
                }
            }
        }
    }
    let mut members = Vec::new();
    {
        let mut st = conn.prepare_cached(REMAP_MEMBERS)?;
        let mut rows = st.query([account])?;
        while let Some(r) = rows.next()? {
            let remap_id = match r.get::<_, String>(0) {
                Ok(id) => id,
                Err(err) => {
                    decode_error.get_or_insert(err);
                    continue;
                }
            };
            let decoded = (|| -> rusqlite::Result<MemberRow> {
                Ok(MemberRow {
                    remap_id: remap_id.clone(),
                    entry_id: r.get(1)?,
                    side: r.get(2)?,
                    member_id: r.get(3)?,
                    position: r.get(4)?,
                })
            })();
            match decoded {
                Ok(m) => members.push(m),
                Err(err) => {
                    decode_error.get_or_insert(err);
                    damaged_ids.insert(remap_id);
                }
            }
        }
    }
    if !damaged_ids.is_empty() {
        remaps.retain(|r| !damaged_ids.contains(&r.id));
    }
    let lineage = lineage::from_rows(&remaps, &entries, &members);
    let ledger = crate::held::load_ledger(conn, account)?;
    Ok(LoadedRemaps { lineage, ledger, owned_ids, damaged_ids, decode_error })
}

/// The account's lineage from its remap rows: the server's one SQL read of `remap_entry` and
/// `remap_member`, handed to `lineage::from_rows` and filtered through `held::Ledger::filter_lineage`
/// (D-443, D-544). A row whose create has not arrived is left out.
///
/// Unlike [`load_with_held`] (used by [`share`]), ordinary identity reads never accept an
/// incomplete lineage: any damaged or undecodable projection row returns an error.
pub fn load(conn: &Connection, account: &str) -> anyhow::Result<Lineage> {
    let LoadedRemaps { lineage, ledger, damaged_ids, decode_error, .. } = load_with_held(conn, account)?;
    if let Some(err) = decode_error {
        return Err(anyhow::Error::from(err).context(format!(
            "damaged remap projection for account {account} ({} damaged remap(s))",
            damaged_ids.len()
        )));
    }
    if !damaged_ids.is_empty() {
        anyhow::bail!("damaged remap projection for account {account}: {} damaged remap(s)", damaged_ids.len());
    }
    match ledger {
        Some(ledger) => Ok(ledger.filter_lineage(lineage)),
        None => Ok(lineage),
    }
}

/// What ingest refuses in a `remap.create` beyond `op::validate_new` (§3.2; D-119), in this order:
/// a member of another account anywhere in it (`from`, `to`, `root`, `maintainer`); a companion op
/// that exists and belongs to another account; a second create for the id; a `scope: full` remap
/// that leaves out a live member the server knows (not deleted, not archived), named in some entry's
/// `from` or `to`. Ids the server does not know yet pass (made offline, still on their way).
pub fn refusal(conn: &Connection, author: &str, o: &Op) -> anyhow::Result<Option<String>> {
    if o.kind != "remap.create" {
        return Ok(None);
    }
    let Ok(r) = serde_json::from_value::<Remap>(o.payload.clone()) else { return Ok(None) };
    let mut named: Vec<&str> =
        r.entries.iter().flat_map(|e| e.from.iter().chain(e.to.iter())).map(String::as_str).collect();
    named.extend(r.root.as_deref());
    named.extend(r.maintainer.as_deref());
    let mut owner = conn.prepare_cached("SELECT account_id FROM member WHERE id = ?1")?;
    for id in &named {
        let whose: Option<String> = owner.query_row([id], |r| r.get(0)).optional()?;
        if whose.is_some_and(|a| a != author) {
            return Ok(Some(lineage::FOREIGN_MEMBER.into()));
        }
    }
    let mut op_owner = conn.prepare_cached("SELECT account_id FROM op WHERE id = ?1")?;
    for id in &r.companion_ids {
        let whose: Option<String> = op_owner.query_row([id], |r| r.get(0)).optional()?;
        if whose.is_some_and(|a| a != author) {
            return Ok(Some(FOREIGN_COMPANION.into()));
        }
    }
    if let Some(id) = o.entity()
        && conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM remap WHERE id = ?1 AND op_id IS NOT NULL)")?
            .query_row([id], |r| r.get::<_, bool>(0))?
    {
        return Ok(Some(ALREADY_EXISTS.into()));
    }
    if r.scope == lineage::RemapScope::Full {
        let live: Vec<String> = conn
            .prepare_cached(
                "SELECT id FROM member WHERE account_id = ?1 AND deleted_at IS NULL AND archived_at IS NULL",
            )?
            .query_map([author], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if live.iter().any(|m| !named.contains(&m.as_str())) {
            return Ok(Some(lineage::FULL_NAMES_EVERY_MEMBER.into()));
        }
    }
    Ok(None)
}
