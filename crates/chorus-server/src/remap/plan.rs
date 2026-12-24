//! The server unpacks a remap's plan, once, when the remap first applies (D-548, IDENTITY §3.2).
//!
//! A v2 `remap.create` (the **header**) carries its archives, handle moves and group additions, and the
//! switches it moves to Trash, as a plan (`chorus_core::identity::plan` owns the shape). This module is
//! the one place that turns plan entries into ops (D-443; `tests/guards/remap_unpack_choke_point.rs`):
//!
//! - **When** ([`parts_due`]): the held ledger says the header folds applied and it is not reversed, or,
//!   for the edits only, it was discarded with `companion_action: "release"`. [`after_ledger`] asks after
//!   every live ledger write, so an `apply`, a reversal undone or discarded and the turn-on all count
//!   without naming their kinds; [`catch_up`] asks at start-up for what no live write saw (a repair, a
//!   crash). A restore push, an import and a rebuild never unpack.
//! - **Once**: each part ends with the server's `remap.unpacked`, whose id is derived from the header. It
//!   is in the log, so a rebuild, a backup and every device have it, and it is the only state.
//! - **What**: ids `UUIDv5(header id, "<part>:<index>")` (a handle move's second op adds `:to`, a part's
//!   record is `<part>:marker`), device `server`, the header's times, and the header's stamp with the
//!   server's node, so that anything the person wrote after confirming wins.
//! - **Each entry stands alone** ([`Unpack::entry`]): judged by the checks a pushed op gets
//!   (`ingest::refusal_of`) and stored in its own savepoint, one after the other. An entry that can't be
//!   made is recorded by code and nothing else is lost; only a failure that says nothing about the entry
//!   (a full disk, a lock) fails the push, which is then sent again.
//! - **One pass**: what a part changes as a whole (the ledger, the fronts, what followers see) is worked
//!   out once, when its record is stored (`ingest::close_unpacked`): 5,000 corrections of a long history
//!   can't each fold it again.
//!
//! Every row an entry is about is read with the header's account: an id of another account answers as an
//! id that does not exist.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use chorus_core::front_history::{Action, Event};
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

/// The two parts of a plan, by the names their entries, records and ids go by.
const EDITS: &str = "edits";
const TRASH: &str = "trash";

/// `server_meta` key: the plans that are to be unpacked and are not ([`Waits`]).
const WAITS_KEY: &str = "remap_unpack_waits";

/// An account's remaps with a plan, oldest first.
const HEADERS: &str = "SELECT r.id, r.op_id, r.reversed_at IS NOT NULL FROM remap r JOIN op o ON o.id = r.op_id
     WHERE r.account_id = ?1 AND o.kind = 'remap.create' AND o.v = 2 AND o.status = 'applied' ORDER BY o.seq";

struct Header {
    remap: String,
    op_id: String,
    reversed: bool,
    /// The records of the parts not unpacked yet: (part, the id its record will have).
    open: Vec<(&'static str, String)>,
}

/// The id of what the server derives from `header`: `name` is an entry's or a record's.
fn derived_id(header: &Uuid, name: &str) -> String {
    Uuid::new_v5(header, name.as_bytes()).hyphenated().to_string()
}

fn marker_id(header: &Uuid, part: &str) -> String {
    derived_id(header, &format!("{part}:marker"))
}

/// Whether a part was closed by its record. An op of another kind under that id closes it too: the record
/// could never be stored.
fn closed(conn: &Connection, record: &str) -> anyhow::Result<bool> {
    Ok(conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM op WHERE id = ?1)")?.query_row([record], |r| r.get(0))?)
}

/// The account's headers with a part that is not unpacked, whatever the reason.
fn open_headers(conn: &Connection, account: &str) -> anyhow::Result<Vec<Header>> {
    let mut st = conn.prepare_cached(HEADERS)?;
    let rows = st.query_map([account], |r| {
        Ok(Header { remap: r.get(0)?, op_id: r.get(1)?, reversed: r.get(2)?, open: Vec::new() })
    })?;
    let mut open = Vec::new();
    for h in rows {
        let mut h = h?;
        let Ok(id) = Uuid::parse_str(&h.op_id) else { continue };
        for part in [EDITS, TRASH] {
            let record = marker_id(&id, part);
            if !closed(conn, &record)? {
                h.open.push((part, record));
            }
        }
        if !h.open.is_empty() {
            open.push(h);
        }
    }
    Ok(open)
}

/// The plans that are to be unpacked and are not, by header op: what the last [`catch_up`] had no time for,
/// and what failed as a whole since. Bookkeeping for `/admin/health` and for when to try again; whether a
/// part was made is never read from it. It holds ids only.
struct Waits {
    stored: String,
    by_header: BTreeMap<String, Wait>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Wait {
    account: String,
    /// It was tried under this [`decision`] and failed: trying again costs the whole plan, so it is not
    /// done at every switch, but at the next start or with a new decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed_under: Option<String>,
}

impl Waits {
    fn load(conn: &Connection) -> anyhow::Result<Waits> {
        let stored = db::meta(conn, WAITS_KEY)?.unwrap_or_else(|| "{}".into());
        // unreadable counts as empty: bookkeeping refuses nobody's push
        Ok(Waits { by_header: serde_json::from_str(&stored).unwrap_or_default(), stored })
    }

    fn save(&self, conn: &Connection) -> anyhow::Result<()> {
        let text = serde_json::to_string(&self.by_header)?;
        if text != self.stored {
            db::set_meta(conn, WAITS_KEY, &text)?;
        }
        Ok(())
    }

    fn failed(&mut self, h: &Header, account: &str, decision: String) {
        self.by_header.insert(h.op_id.clone(), Wait { account: account.into(), failed_under: Some(decision) });
    }
}

/// What the person's decisions about `h` are now, to tell a new one from the one an unpack failed under.
fn decision(ledger: &Ledger, h: &Header) -> String {
    let by = ledger.items.iter().filter(|i| i.op_id == h.op_id).filter_map(|i| i.resolution_op.as_deref());
    let reversed = ledger.reversed_overrides.get(&h.remap).copied().unwrap_or(h.reversed);
    format!("{reversed}:{}", by.collect::<Vec<_>>().join(","))
}

/// The open parts of `h` that are to be made now (D-548): all of them once the header folds applied and
/// participates; only the edits when the discard that won asks for them, which stands whether or not the
/// remap was reversed. Asked of the ledger alone, so a restored remap that still waits is not due, and an
/// unproven resolution counts for nothing (D-544).
fn parts_due<'h>(conn: &Connection, ledger: &Ledger, h: &'h Header) -> anyhow::Result<Vec<&'h (&'static str, String)>> {
    let folds = match ledger.outcomes.get(&h.op_id) {
        None | Some(Outcome::Applied) => !ledger.reversed_overrides.get(&h.remap).copied().unwrap_or(h.reversed),
        _ => false,
    };
    let released = || -> anyhow::Result<bool> {
        if ledger.outcomes.get(&h.op_id) != Some(&Outcome::Trash) {
            return Ok(false);
        }
        let whole = core_held::item_id(&h.op_id, &Part::Whole);
        let discard = ledger.items.iter().find(|i| i.item_id == whole && i.resolution == Some(Resolution::Discard));
        let Some(by) = discard.and_then(|i| i.resolution_op.as_deref()) else { return Ok(false) };
        Ok(oplog::by_id(conn, by)?.is_some_and(|o| o.payload["companion_action"] == "release"))
    };
    let edits = folds || released()?;
    Ok(h.open.iter().filter(|(part, _)| if *part == EDITS { edits } else { folds }).collect())
}

/// Unpack what `ledger` makes due for `account`, in the caller's transaction, and return the ops made,
/// for the fan-out. Called at the end of `ingest::store_and_project` with the ledger the op made (and,
/// with I2a2c, by the activation that writes an account's first checkpoint).
pub fn after_ledger(conn: &Connection, account: &str, ledger: &Ledger, now: i64) -> anyhow::Result<Vec<Op>> {
    let mut made: Vec<Op> = Vec::new();
    if ledger.quarantined {
        return Ok(made);
    }
    let open = open_headers(conn, account)?;
    if open.is_empty() {
        return Ok(made);
    }
    let mut waits = Waits::load(conn)?;
    // `ledger` answers for every header, also after one was unpacked: whether a remap applies is decided
    // by resolutions and reversals, and no plan makes either
    for h in &open {
        let due = parts_due(conn, ledger, h)?;
        let decision = decision(ledger, h);
        let failed_under = waits.by_header.get(&h.op_id).and_then(|w| w.failed_under.as_ref());
        if !due.is_empty() && failed_under == Some(&decision) {
            continue;
        }
        waits.by_header.remove(&h.op_id);
        for (part, _) in due {
            match unpack_apart(conn, h, part, now)? {
                Unpacked::Made(ops) => made.extend(ops),
                Unpacked::NoPlan => {}
                Unpacked::Failed => waits.failed(h, account, decision.clone()),
            }
        }
    }
    waits.save(conn)?;
    Ok(made)
}

/// What became of one part of a plan.
enum Unpacked {
    Made(Vec<Op>),
    /// There is no plan to read (a purged header).
    NoPlan,
    /// Something outside its entries failed (its record can't be stored), and the part is still open.
    Failed,
}

/// [`unpack`] in a savepoint of its own. What fails outside an entry is logged and leaves the part open:
/// it says nothing about the op that made the remap apply, which must not be refused for it.
fn unpack_apart(conn: &Connection, h: &Header, part: &str, now: i64) -> anyhow::Result<Unpacked> {
    match db::savepoint(conn, "unpack_part", || unpack(conn, h, part, now)) {
        Ok(Some(ops)) => Ok(Unpacked::Made(ops)),
        Ok(None) => Ok(Unpacked::NoPlan),
        Err(e) if ingest::is_transient(&e) => Err(e),
        Err(e) => {
            tracing::error!(header = %h.op_id, part, error = %format!("{e:#}"), "a remap's plan could not be unpacked");
            Ok(Unpacked::Failed)
        }
    }
}

/// Make every entry of one part of a header's plan and close the part. `None`: there is no plan to read (a
/// purged header).
fn unpack(conn: &Connection, h: &Header, part: &str, now: i64) -> anyhow::Result<Option<Vec<Op>>> {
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
    let entries = |part: &str| plan[part].as_array().map(Vec::as_slice).unwrap_or_default();
    // One stamp for all: above the header by its node, and below whatever the device writes next, which counts
    // one up at least. Entries need no order among themselves: no two write one field, but for handle moves.
    let at = Hlc { node: SERVER_NODE, ..header.hlc };
    let mut made = Vec::new();
    let mut not_made: BTreeMap<NotMade, Vec<usize>> = BTreeMap::new();
    for (index, entry) in entries(part).iter().enumerate() {
        let make = || if part == EDITS { u.edit(index, entry, at) } else { u.trash(index, entry, at) };
        match db::savepoint(conn, "unpack_entry", make) {
            Ok(ops) => made.extend(ops),
            Err(e) if ingest::is_transient(&e) => return Err(e),
            Err(e) => {
                let why = e.downcast_ref::<NotMade>().copied().unwrap_or_else(|| {
                    tracing::warn!(header = %header.id, index, error = %format!("{e:#}"), "a remap's planned change can't be applied");
                    NotMade::UNPROCESSABLE
                });
                not_made.entry(why).or_default().push(index);
            }
        }
    }
    let outcomes: Vec<Value> = not_made.iter().map(|(why, indexes)| why.outcome(indexes)).collect();
    let record = json!({"remap_op_id": header.id, "part": part, "outcomes": outcomes});
    let mut record = u.judged(marker_id(&id, part), "remap.unpacked", None, record, at)?;
    ingest::close_unpacked(conn, &made, &mut record, now)?;
    made.push(record);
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
    /// The member, group or switch is unknown to the account.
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
    /// Make one edit, stamped `at`: the ops stored, or [`NotMade`]. What an earlier, interrupted or
    /// restored unpack already made is left as it is.
    fn edit(&self, index: usize, entry: &Value, at: Hlc) -> anyhow::Result<Vec<Op>> {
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
                Ok(vec![self.write(id, kind, Some(&entity), json!({}), at)?])
            }
            kind @ "group.add_member" => {
                if self.made_before(&id, kind, &entity)? {
                    return Ok(Vec::new());
                }
                let member = text(&payload["member_id"]);
                self.live_group(&entity)?;
                self.live_member(&member)?;
                self.not_superseded(self.membership_clock(&entity, &member)?, at)?;
                Ok(vec![self.write(id, kind, Some(&entity), json!({"member_id": member}), at)?])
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
    /// another handle of either member is kept. A list that was edited at `at` or later is stamped just
    /// after that edit, or the row's per-field clock would drop it. Both ops have one stamp.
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
        // of the lists that are written: a half that is there already has the stamp the other one had, so
        // what a restore lost comes back with it
        let half = if off { oplog::by_id(self.conn, &id)? } else { oplog::by_id(self.conn, &to_id)? };
        let at = half.map_or(at, |o| o.hlc);
        let written = [(!off, &giver), (!on, &heir)].into_iter().filter_map(|(w, m)| m.as_ref().filter(|_| w));
        let at = match written.filter_map(|m| m.clock("handles")).max() {
            Some(edited) if edited >= at => HlcClock::resume(SERVER_NODE, edited).tick(0),
            _ => at,
        };
        let mut made = Vec::new();
        if let Some(m) = giver.filter(|_| !off && holds) {
            let left: Vec<_> = m.handles.into_iter().filter(|h| h != handle).collect();
            made.push(self.write(id, SET, Some(from), json!({"handles": left}), at)?);
        }
        if !on {
            let mut handles = heir.filter(|m| !m.deleted).ok_or(NotMade::GONE)?.handles;
            if !handles.iter().any(|h| h == handle) {
                handles.push(handle.into());
            }
            made.push(self.write(to_id, SET, Some(to), json!({"handles": handles}), at)?);
        }
        Ok(made)
    }

    /// Move one switch to Trash, as undoing it by hand would: `front.change` on the front it was made on,
    /// or `front.retract` for a switch from before named fronts.
    fn trash(&self, index: usize, target: &Value, at: Hlc) -> anyhow::Result<Vec<Op>> {
        const CHANGE: &str = "front.change";
        const RETRACT: &str = "front.retract";
        let (id, target) = (derived_id(&self.id, &format!("{TRASH}:{index}")), target.as_str().unwrap_or_default());
        if let Some(o) = oplog::by_id(self.conn, &id)? {
            let ours = self.is_ours(&o) && [CHANGE, RETRACT].contains(&o.kind.as_str());
            return if ours && o.payload["target_op_id"] == target {
                Ok(Vec::new())
            } else {
                Err(NotMade::ID_TAKEN.into())
            };
        }
        // purged, of another account, or nothing that puts somebody in front: no switch to move
        let switch = oplog::by_id(self.conn, target)?;
        let event = switch.as_ref().and_then(|o| Event::from_op(self.account, o).ok().flatten());
        let Some((o, Action::Change(change))) = switch.as_ref().zip(event.map(|e| e.action)) else {
            return Err(NotMade::GONE.into());
        };
        if !change.is_presence() {
            return Err(NotMade::GONE.into());
        }
        self.not_superseded(self.corrected(target)?, at)?;
        let op = if o.kind == CHANGE {
            self.write(id, CHANGE, o.entity(), json!({"action": "retract", "target_op_id": target}), at)?
        } else {
            self.write(id.clone(), RETRACT, Some(&id), json!({"target_op_id": target}), at)?
        };
        Ok(vec![op])
    }

    /// When the person last corrected the switch: moved it to Trash, took it out, or amended it. What a
    /// restore brought back unconfirmed doesn't count: the switch is moved rather than left for followers
    /// to see.
    fn corrected(&self, target: &str) -> anyhow::Result<Option<Hlc>> {
        let mut st = self.conn.prepare_cached(
            "SELECT hlc FROM op WHERE json_extract(payload, '$.target_op_id') = ?1 AND status = 'applied'
               AND kind GLOB 'front.*' AND json_extract(payload, '$.target_op_id') IS NOT NULL
               AND scope = ?2 AND restored = 0 AND unproven = 0
               AND (kind IN ('front.retract', 'front.unretract', 'front.amend')
                    OR json_extract(payload, '$.action') IN ('retract', 'unretract', 'amend'))",
        )?;
        let stamps = st.query_map([target, &self.header.scope], |r| r.get::<_, String>(0))?;
        let stamps = stamps.collect::<Result<Vec<_>, _>>()?;
        Ok(stamps.iter().filter_map(|h| h.parse().ok()).max())
    }

    /// Whether the op this unpack would write is in the log already, as the server's own. Any other op
    /// under the id is not touched and says so.
    fn made_before(&self, id: &str, kind: &str, entity: &str) -> anyhow::Result<bool> {
        match oplog::by_id(self.conn, id)? {
            None => Ok(false),
            Some(o) if self.is_ours(&o) && (o.kind.as_str(), o.entity()) == (kind, Some(entity)) => Ok(true),
            Some(_) => Err(NotMade::ID_TAKEN.into()),
        }
    }

    /// An op the server wrote for this account.
    fn is_ours(&self, o: &Op) -> bool {
        o.device_id.as_deref() == Some(SERVER_DEVICE)
            && o.account_id.as_deref() == Some(self.account)
            && o.scope == self.header.scope
    }

    /// An edit has a later stamp than `at`. One with the same stamp is another plan's (two devices can
    /// confirm at one time and counter) and did the same: two ops never write a field with one stamp.
    fn not_superseded(&self, edited: Option<Hlc>, at: Hlc) -> anyhow::Result<()> {
        if edited.is_some_and(|e| e >= at) { Err(NotMade::Superseded.into()) } else { Ok(()) }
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

    /// Judge one op as a pushed one is and store it, before the next is judged (a handle is free for the
    /// heir only once it is off the member who had it).
    fn write(&self, id: String, kind: &str, entity: Option<&str>, payload: Value, hlc: Hlc) -> anyhow::Result<Op> {
        let mut o = self.judged(id, kind, entity, payload, hlc)?;
        ingest::store_unpacked(self.conn, &mut o, self.now)?;
        Ok(o)
    }

    /// The op an entry or a record becomes, if the server would take it from a device.
    fn judged(&self, id: String, kind: &str, entity: Option<&str>, payload: Value, hlc: Hlc) -> anyhow::Result<Op> {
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
                    tracing::warn!(header = %h.id, kind, code, "a remap's planned change is refused");
                    NotMade::UNPROCESSABLE
                }
            }
            .into());
        }
        Ok(o)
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
/// cut short, and what failed before, once more. Last in start-up, over final checkpoints, a transaction
/// for each header. Quarantined accounts wait for their repair. What the budget leaves is counted in
/// `/admin/health` ([`waiting`]) and is unpacked by the account's next ledger write or the next start;
/// nothing is lost by stopping, because the records in the log are the only state. A failure uses the
/// budget as a success does. The accounts the last start left go first: one whose plans never come due
/// is folded at every start, and would keep the ones after it waiting. So do the plans it left, before
/// the ones that failed. Returns how many were unpacked.
pub fn catch_up(conn: &Connection, now: i64, budget: Budget) -> anyhow::Result<usize> {
    let started = Instant::now();
    let (mut done, mut tried, mut folds) = (0, 0, 0);
    let mut waits = Waits::load(conn)?;
    let before = std::mem::take(&mut waits.by_header);
    let mut accounts = held::checkpoint_accounts(conn)?;
    accounts.sort_by_key(|a| !before.values().any(|w| w.account == *a && w.failed_under.is_none()));
    for account in accounts {
        if held::marked_quarantined(conn, &account)? {
            continue;
        }
        let mut open = open_headers(conn, &account)?;
        if open.is_empty() {
            continue;
        }
        open.sort_by_key(|h| before.get(&h.op_id).is_some_and(|w| w.failed_under.is_some()));
        let still =
            |h: &Header| before.get(&h.op_id).cloned().unwrap_or(Wait { account: account.clone(), failed_under: None });
        // Which of an account's plans are due is not known without its ledger. One whose edits are made and
        // whose switches are not is a released one, as a rule, and not waiting.
        let unasked = |waits: &mut Waits| {
            for h in &open {
                if before.contains_key(&h.op_id) || h.open.iter().any(|(part, _)| *part == EDITS) {
                    waits.by_header.insert(h.op_id.clone(), still(h));
                }
            }
        };
        // the first account is always asked, or a slow one would keep every start from getting anywhere
        let spent = |tried: usize, begun: bool| tried >= budget.headers || (begun && started.elapsed() >= budget.time);
        if spent(tried, folds > 0) {
            unasked(&mut waits);
            continue;
        }
        folds += 1;
        let ledger = match held::load_ledger(conn, &account) {
            Ok(Some(l)) if !l.quarantined => l,
            Ok(_) => continue,
            Err(e) => {
                tracing::error!(error = %format!("{e:#}"), "a held ledger could not be read: its remaps wait");
                unasked(&mut waits);
                continue;
            }
        };
        for h in &open {
            let due = parts_due(conn, &ledger, h)?;
            if due.is_empty() {
                continue;
            }
            if spent(tried, tried > 0) {
                waits.by_header.insert(h.op_id.clone(), still(h));
                continue;
            }
            let parts = db::savepoint(conn, "unpack_header", || {
                due.iter().map(|(part, _)| unpack_apart(conn, h, part, now)).collect::<anyhow::Result<Vec<_>>>()
            });
            match parts {
                Ok(parts) if parts.iter().any(|p| matches!(p, Unpacked::Failed)) => {
                    tried += 1;
                    waits.failed(h, &account, decision(&ledger, h));
                }
                Ok(parts) => {
                    let made = usize::from(parts.iter().any(|p| matches!(p, Unpacked::Made(_))));
                    (tried, done) = (tried + made, done + made);
                }
                Err(e) => {
                    tracing::error!(header = %h.op_id, error = %format!("{e:#}"), "a remap's plan waits for the next write or start");
                    tried += 1;
                    waits.by_header.insert(h.op_id.clone(), still(h));
                }
            }
        }
    }
    waits.save(conn)?;
    if done > 0 || !waits.by_header.is_empty() {
        tracing::info!(
            unpacked = done,
            left = waits.by_header.len(),
            "unpacked the plans of remaps that apply since the last run"
        );
    }
    Ok(done)
}

/// How many remaps are to be unpacked and are not: what the last [`catch_up`] left, and what failed. Of an
/// account it had no time to ask, every plan whose edits are not made counts, one that is waiting for the
/// person included.
pub fn waiting(conn: &Connection) -> anyhow::Result<usize> {
    Ok(Waits::load(conn)?.by_header.len())
}
