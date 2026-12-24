//! The server unpacks a remap's plan, once, when the remap first applies (D-548, IDENTITY §3.2).
//!
//! A v2 `remap.create` (the **header**) carries its archives, handle moves and group additions as a
//! plan (`chorus_core::identity::plan` owns the shape). This module is the one place that turns plan
//! entries into ops (D-443; `tests/guards/remap_unpack_choke_point.rs`):
//!
//! - **When** ([`edits_due`]): the held ledger says the header folds applied and it is not reversed, or
//!   it was discarded with `companion_action: "release"`. [`after_ledger`] asks after every live ledger
//!   write, so an `apply`, a reversal undone or discarded and the turn-on all count without naming their
//!   kinds; [`catch_up`] asks at start-up for what no live write saw (a repair, a crash). A restore push,
//!   an import and a rebuild never unpack.
//! - **Once**: each part ends with the server's `remap.unpacked`, whose id is derived from the header. It
//!   is in the log, so a rebuild, a backup and every device have it, and it is the only state.
//! - **What**: ids `UUIDv5(header id, "<part>:<index>")` (a handle move's second op adds `:to`, a part's
//!   record is `<part>:marker`), device `server`, the header's times, and stamps just after the header's,
//!   so that anything the person wrote after confirming wins.
//! - **Each entry stands alone** ([`Unpack::entry`]): judged by the checks a pushed op gets
//!   (`ingest::refusal_of`) and stored in its own savepoint, one after the other. An entry that can't be
//!   made is recorded by code and nothing else is lost; only a failure that says nothing about the entry
//!   (a full disk, a lock) fails the push, which is then sent again.
//!
//! Every row an entry is about is read with the header's account: an id of another account answers as an
//! id that does not exist.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use chorus_core::hlc::{Hlc, HlcClock};
use chorus_core::identity::held::{self as core_held, Ledger, Outcome, Part, Resolution};
use chorus_core::identity::plan::plan_problem;
use chorus_core::lww::Clocks;
use chorus_core::op::{self, Op};
use chorus_core::time::ClockSample;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::ingest::{self, Replay, SERVER_DEVICE, SERVER_NODE, Session};
use crate::{db, held, oplog};

const EDITS: &str = "edits";

/// `server_meta` key: the headers the last [`catch_up`] left, for [`waiting`].
const LEFT_KEY: &str = "remap_catch_up_left";

/// An account's remaps with a plan, oldest first.
const HEADERS: &str = "SELECT r.id, r.op_id, r.reversed_at IS NOT NULL FROM remap r JOIN op o ON o.id = r.op_id
     WHERE r.account_id = ?1 AND o.kind = 'remap.create' AND o.v = 2 AND o.status = 'applied' ORDER BY o.seq";

struct Header {
    remap: String,
    op_id: String,
    reversed: bool,
}

/// The id of what the server derives from `header`: `name` is an entry's or a record's.
fn derived_id(header: &Uuid, name: &str) -> String {
    Uuid::new_v5(header, name.as_bytes()).hyphenated().to_string()
}

fn marker_id(header: &Uuid, part: &str) -> String {
    derived_id(header, &format!("{part}:marker"))
}

/// Whether the edits part of `header` was closed by its record. An op of another kind under that id
/// closes it too: the record could never be stored.
fn edits_closed(conn: &Connection, header: &str) -> anyhow::Result<bool> {
    let Ok(id) = Uuid::parse_str(header) else { return Ok(true) };
    Ok(conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM op WHERE id = ?1)")?
        .query_row([marker_id(&id, EDITS)], |r| r.get(0))?)
}

/// The account's headers whose edits are not unpacked, whatever the reason.
fn open_headers(conn: &Connection, account: &str) -> anyhow::Result<Vec<Header>> {
    let mut st = conn.prepare_cached(HEADERS)?;
    let rows = st.query_map([account], |r| Ok(Header { remap: r.get(0)?, op_id: r.get(1)?, reversed: r.get(2)? }))?;
    let mut open = Vec::new();
    for h in rows {
        let h = h?;
        if !edits_closed(conn, &h.op_id)? {
            open.push(h);
        }
    }
    Ok(open)
}

/// Whether the edits of `h` are to be made now (D-548): the header folds applied and participates, or
/// the discard that won asks for them, which stands whether or not the remap was reversed. Asked of the
/// ledger alone, so a restored remap that still waits is not due, and an unproven resolution counts for
/// nothing (D-544).
fn edits_due(conn: &Connection, ledger: &Ledger, h: &Header) -> anyhow::Result<bool> {
    match ledger.outcomes.get(&h.op_id) {
        None | Some(Outcome::Applied) => Ok(!ledger.reversed_overrides.get(&h.remap).copied().unwrap_or(h.reversed)),
        Some(Outcome::Trash) => {
            let whole = core_held::item_id(&h.op_id, &Part::Whole);
            let discard = ledger.items.iter().find(|i| i.item_id == whole && i.resolution == Some(Resolution::Discard));
            let Some(by) = discard.and_then(|i| i.resolution_op.as_deref()) else { return Ok(false) };
            Ok(oplog::by_id(conn, by)?.is_some_and(|o| o.payload["companion_action"] == "release"))
        }
        Some(_) => Ok(false),
    }
}

/// Unpack what `ledger` makes due for `account`, in the caller's transaction, and return the ops made,
/// for the fan-out. Called at the end of `ingest::store_and_project` with the ledger the op made (and,
/// with I2a2c, by the activation that writes an account's first checkpoint).
pub fn after_ledger(conn: &Connection, account: &str, ledger: &Ledger, now: i64) -> anyhow::Result<Vec<Op>> {
    let mut made = Vec::new();
    if ledger.quarantined {
        return Ok(made);
    }
    for h in open_headers(conn, account)? {
        if edits_due(conn, ledger, &h)? {
            made.extend(unpack_apart(conn, &h, now)?.unwrap_or_default());
        }
    }
    Ok(made)
}

/// [`unpack_edits`] in a savepoint of its own. What fails outside an entry (its record can't be stored)
/// is logged and leaves the part open for the next write or start: it says nothing about the op that
/// made the remap apply, which must not be refused for it.
fn unpack_apart(conn: &Connection, h: &Header, now: i64) -> anyhow::Result<Option<Vec<Op>>> {
    match db::savepoint(conn, "unpack_part", || unpack_edits(conn, h, now)) {
        Err(e) if !ingest::is_transient(&e) => {
            tracing::error!(header = %h.op_id, error = %format!("{e:#}"), "a remap's plan could not be unpacked");
            Ok(None)
        }
        other => other,
    }
}

/// Make every edit of one header and close the part. `None`: there is no plan to read (a purged header).
fn unpack_edits(conn: &Connection, h: &Header, now: i64) -> anyhow::Result<Option<Vec<Op>>> {
    let Some(header) = oplog::by_id(conn, &h.op_id)? else { return Ok(None) };
    let companions: Vec<&str> =
        header.payload["companion_ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let Some(plan) = header.payload.get("plan").filter(|p| plan_problem(p, &companions).is_none()) else {
        return Ok(None);
    };
    let (Ok(id), Some(account)) = (Uuid::parse_str(&header.id), header.scope.strip_prefix("account:")) else {
        return Ok(None);
    };
    let u = Unpack {
        conn,
        id,
        account,
        header: &header,
        session: Session {
            caps: Vec::new(),
            account_id: account.into(),
            device_id: SERVER_DEVICE.into(),
            sample: ClockSample { server_time: now, mono: None, boot_id: None, offset_ms: 0 },
        },
        seen_seq: oplog::max_seq(conn, &header.scope)?,
        now,
    };
    let mut clock = HlcClock::resume(SERVER_NODE, header.hlc);
    let mut made = Vec::new();
    let mut not_made: BTreeMap<NotMade, Vec<usize>> = BTreeMap::new();
    for (index, entry) in plan["edits"].as_array().into_iter().flatten().enumerate() {
        let at = clock.tick(0);
        match db::savepoint(conn, "unpack_entry", || u.entry(index, entry, at)) {
            Ok(ops) => made.extend(ops),
            Err(e) if ingest::is_transient(&e) => return Err(e),
            Err(e) => {
                let why = e.downcast_ref::<NotMade>().copied().unwrap_or_else(|| {
                    tracing::warn!(header = %header.id, index, error = %format!("{e:#}"), "a remap's planned edit can't be applied");
                    NotMade::UNPROCESSABLE
                });
                not_made.entry(why).or_default().push(index);
            }
        }
    }
    let outcomes: Vec<Value> = not_made.iter().map(|(why, indexes)| why.outcome(indexes)).collect();
    let record = json!({"remap_op_id": header.id, "part": EDITS, "outcomes": outcomes});
    made.extend(u.write(marker_id(&id, EDITS), "remap.unpacked", None, record, clock.tick(0))?);
    Ok(Some(made))
}

/// Why an entry was not made: `remap.unpacked`'s `result` and `why`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, thiserror::Error)]
enum NotMade {
    /// Changed later by the person: their edit stands.
    #[error("superseded")]
    Superseded,
    #[error("refused: {0}")]
    Refused(&'static str),
}

impl NotMade {
    /// The member or group is unknown to the account.
    const GONE: NotMade = NotMade::Refused("gone");
    const DELETED: NotMade = NotMade::Refused("deleted");
    /// Another member or account has the handle.
    const TAKEN: NotMade = NotMade::Refused("taken");
    const ID_TAKEN: NotMade = NotMade::Refused("id_taken");
    const UNPROCESSABLE: NotMade = NotMade::Refused("unprocessable");

    fn outcome(self, indexes: &[usize]) -> Value {
        match self {
            NotMade::Superseded => json!({"result": "superseded", "indexes": indexes}),
            NotMade::Refused(why) => json!({"result": "refused", "why": why, "indexes": indexes}),
        }
    }
}

/// A member of the header's account, as the unpack reads it.
struct Member {
    deleted: bool,
    handles: Vec<String>,
    clocks: Clocks,
}

impl Member {
    fn clock(&self, field: &str) -> Option<Hlc> {
        self.clocks.0.get(field).copied()
    }
}

/// One header being unpacked.
struct Unpack<'a> {
    conn: &'a Connection,
    id: Uuid,
    account: &'a str,
    header: &'a Op,
    session: Session,
    seen_seq: i64,
    now: i64,
}

impl Unpack<'_> {
    /// Make one entry, stamped `at`: the ops stored, or [`NotMade`]. What an earlier, interrupted or
    /// restored unpack already made is left as it is.
    fn entry(&self, index: usize, entry: &Value, at: Hlc) -> anyhow::Result<Vec<Op>> {
        let id = derived_id(&self.id, &format!("{EDITS}:{index}"));
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let (entity, payload) = (text(&entry["entity_id"]), &entry["payload"]);
        match entry["kind"].as_str().unwrap_or_default() {
            kind @ "member.archive" => {
                if self.made_before(&id, kind, &entity)? {
                    return Ok(Vec::new());
                }
                let member = self.live_member(&entity)?;
                self.not_superseded(member.clock("archived_at"), at)?;
                self.write(id, kind, Some(&entity), json!({}), at)
            }
            kind @ "group.add_member" => {
                if self.made_before(&id, kind, &entity)? {
                    return Ok(Vec::new());
                }
                let member = text(&payload["member_id"]);
                self.live_group(&entity)?;
                self.live_member(&member)?;
                self.not_superseded(self.membership_clock(&entity, &member)?, at)?;
                self.write(id, kind, Some(&entity), json!({"member_id": member}), at)
            }
            "handle.move" => self.move_handle(
                index,
                id,
                &text(&payload["handle"]),
                &text(&payload["from"]),
                &text(&payload["to"]),
                at,
            ),
            _ => Err(NotMade::UNPROCESSABLE.into()),
        }
    }

    /// `handle.move` is intent: both lists are the current ones, less and more the handle, so an edit of
    /// another handle of either member is kept. They are stamped just after the last handle edit they
    /// were rebased on, or the row's per-field clock would drop them.
    fn move_handle(
        &self,
        index: usize,
        id: String,
        handle: &str,
        from: &str,
        to: &str,
        at: Hlc,
    ) -> anyhow::Result<Vec<Op>> {
        const SET: &str = "member.set";
        let to_id = derived_id(&self.id, &format!("{EDITS}:{index}:to"));
        let (off, on) = (self.made_before(&id, SET, from)?, self.made_before(&to_id, SET, to)?);
        let (giver, heir) = (self.member(from)?, self.member(to)?);
        let holds = giver.as_ref().is_some_and(|m| m.handles.iter().any(|h| h == handle));
        if !off && !on && !holds {
            return Err(NotMade::Superseded.into());
        }
        // ticked for what is written only: a half that is there already is the clock the other half was
        // stamped after, so what a restore lost comes back with the stamp it had
        let edited = [&giver, &heir].into_iter().flatten().filter_map(|m| m.clock("handles")).max();
        let mut clock = HlcClock::resume(SERVER_NODE, edited.map_or(at, |e| e.max(at)));
        let mut made = Vec::new();
        if let Some(m) = giver.filter(|_| !off && holds) {
            let left: Vec<_> = m.handles.into_iter().filter(|h| h != handle).collect();
            made.extend(self.write(id, SET, Some(from), json!({"handles": left}), clock.tick(0))?);
        }
        if !on {
            let mut handles = heir.filter(|m| !m.deleted).ok_or(NotMade::GONE)?.handles;
            if !handles.iter().any(|h| h == handle) {
                handles.push(handle.into());
            }
            made.extend(self.write(to_id, SET, Some(to), json!({"handles": handles}), clock.tick(0))?);
        }
        Ok(made)
    }

    /// Whether the op this unpack would write is in the log already, as the server's own. Any other op
    /// under the id is not touched and says so.
    fn made_before(&self, id: &str, kind: &str, entity: &str) -> anyhow::Result<bool> {
        match oplog::by_id(self.conn, id)? {
            None => Ok(false),
            Some(o)
                if o.device_id.as_deref() == Some(SERVER_DEVICE)
                    && o.account_id.as_deref() == Some(self.account)
                    && (o.scope.as_str(), o.kind.as_str(), o.entity()) == (&self.header.scope, kind, Some(entity)) =>
            {
                Ok(true)
            }
            Some(_) => Err(NotMade::ID_TAKEN.into()),
        }
    }

    fn not_superseded(&self, edited: Option<Hlc>, at: Hlc) -> anyhow::Result<()> {
        if edited.is_some_and(|e| e > at) { Err(NotMade::Superseded.into()) } else { Ok(()) }
    }

    fn member(&self, id: &str) -> anyhow::Result<Option<Member>> {
        let row: Option<(bool, String, String)> = self
            .conn
            .prepare_cached(
                "SELECT deleted_at IS NOT NULL, handles, clocks FROM member WHERE id = ?1 AND account_id = ?2",
            )?
            .query_row(params![id, self.account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((deleted, handles, clocks)) = row else { return Ok(None) };
        Ok(Some(Member {
            deleted,
            handles: chorus_core::handles::claims(&serde_json::from_str(&handles)?),
            clocks: Clocks::from_json(&serde_json::from_str(&clocks)?),
        }))
    }

    fn live_member(&self, id: &str) -> anyhow::Result<Member> {
        match self.member(id)? {
            None => Err(NotMade::GONE.into()),
            Some(m) if m.deleted => Err(NotMade::DELETED.into()),
            Some(m) => Ok(m),
        }
    }

    fn live_group(&self, id: &str) -> anyhow::Result<()> {
        let live: bool = self
            .conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM member_group WHERE id = ?1 AND account_id = ?2 AND deleted_at IS NULL)",
            )?
            .query_row(params![id, self.account], |r| r.get(0))?;
        if live { Ok(()) } else { Err(NotMade::GONE.into()) }
    }

    /// When the member was last added to or taken out of the group (both the account's own by now).
    fn membership_clock(&self, group: &str, member: &str) -> anyhow::Result<Option<Hlc>> {
        let clocks: Option<(Option<String>, Option<String>)> = self
            .conn
            .prepare_cached(
                "SELECT added_hlc, removed_hlc FROM group_membership WHERE group_id = ?1 AND member_id = ?2",
            )?
            .query_row([group, member], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let (added, removed) = clocks.unwrap_or_default();
        Ok([added, removed].into_iter().flatten().filter_map(|h| h.parse().ok()).max())
    }

    /// Judge one op as a pushed one is and store it through the ordinary path, before the next is judged
    /// (a handle is free for the heir only once it is off the member who had it).
    fn write(&self, id: String, kind: &str, entity: Option<&str>, payload: Value, hlc: Hlc) -> anyhow::Result<Vec<Op>> {
        let h = self.header;
        let o = Op {
            id,
            kind: kind.into(),
            v: op::patch_version(kind, &payload),
            scope: h.scope.clone(),
            entity_id: entity.map(str::to_string),
            hlc,
            device_at: h.device_at,
            tz_offset_min: h.tz_offset_min,
            mono: None,
            boot_id: None,
            time_source: h.time_source,
            seen_seq: self.seen_seq,
            member_id: None,
            payload,
            seq: None,
            account_id: Some(self.account.into()),
            device_id: Some(SERVER_DEVICE.into()),
            occurred_at: h.occurred_at,
            received_at: Some(self.now),
            unit: Vec::new(),
        };
        let live = Replay::of(self.conn, &o, self.now, false)?;
        if let Some(ack) = ingest::refusal_of(self.conn, &self.session, &o, self.now, live)? {
            let code = ack.error.map(|e| e.code).unwrap_or_default();
            return Err(match code.as_str() {
                "conflict" => NotMade::TAKEN,
                _ => {
                    tracing::warn!(header = %h.id, kind, code, "a remap's planned edit is refused");
                    NotMade::UNPROCESSABLE
                }
            }
            .into());
        }
        ingest::store_unpacked(self.conn, o, self.now)
    }
}

/// How much one start unpacks.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub headers: usize,
    pub time: Duration,
}

impl Default for Budget {
    fn default() -> Self {
        Budget { headers: 32, time: Duration::from_secs(2) }
    }
}

/// Unpack what is due and no live write saw: a remap that folds applied since a repair, or one a stop
/// cut short. Last in start-up, over final checkpoints, a transaction for each header. Quarantined
/// accounts wait for their repair. What the budget leaves is counted in `/admin/health` ([`waiting`])
/// and is unpacked by the account's next ledger write or the next start; nothing is lost by stopping,
/// because the records in the log are the only state. Returns how many were unpacked.
pub fn catch_up(conn: &Connection, now: i64, budget: Budget) -> anyhow::Result<usize> {
    let started = Instant::now();
    let (mut done, mut folds) = (0, 0);
    let mut left: Vec<String> = Vec::new();
    for account in held::checkpoint_accounts(conn)? {
        if held::marked_quarantined(conn, &account)? {
            continue;
        }
        let open = open_headers(conn, &account)?;
        if open.is_empty() {
            continue;
        }
        // the first account is always asked, or a slow one would keep every start from getting anywhere
        let spent = |done: usize, begun: bool| done >= budget.headers || (begun && started.elapsed() >= budget.time);
        if spent(done, folds > 0) {
            left.extend(open.into_iter().map(|h| h.op_id));
            continue;
        }
        folds += 1;
        let ledger = match held::load_ledger(conn, &account) {
            Ok(Some(l)) if !l.quarantined => l,
            Ok(_) => continue,
            Err(e) => {
                tracing::error!(error = %format!("{e:#}"), "a held ledger could not be read: its remaps wait");
                left.extend(open.into_iter().map(|h| h.op_id));
                continue;
            }
        };
        for h in open {
            if !edits_due(conn, &ledger, &h)? {
                continue;
            }
            if spent(done, done > 0) {
                left.push(h.op_id);
                continue;
            }
            match unpack_apart(conn, &h, now) {
                Ok(made) => done += usize::from(made.is_some()),
                Err(e) => {
                    tracing::error!(header = %h.op_id, error = %format!("{e:#}"), "a remap's plan waits for the next start");
                    left.push(h.op_id);
                }
            }
        }
    }
    let text = serde_json::to_string(&left)?;
    if db::meta(conn, LEFT_KEY)?.unwrap_or_else(|| "[]".into()) != text {
        db::set_meta(conn, LEFT_KEY, &text)?;
    }
    if done > 0 || !left.is_empty() {
        tracing::info!(
            unpacked = done,
            left = left.len(),
            "unpacked the plans of remaps that apply since the last run"
        );
    }
    Ok(done)
}

/// How many remaps the last [`catch_up`] left and nothing has unpacked since. Of an account it had no
/// time to ask, every plan not yet unpacked counts, one that is waiting for the person included.
pub fn waiting(conn: &Connection) -> anyhow::Result<usize> {
    let left: Vec<String> =
        db::meta(conn, LEFT_KEY)?.map(|s| serde_json::from_str(&s)).transpose()?.unwrap_or_default();
    let mut n = 0;
    for header in left {
        n += usize::from(!edits_closed(conn, &header)?);
    }
    Ok(n)
}
