//! Reference projection: state as a pure function of a set of ops (SYNC.md §1.3).
//!
//! This is the executable definition of what the server's SQL projection and the clients' local
//! projections must produce. It is not fast; it is obvious. Tests project shuffled op sets and
//! compare, and the simulator compares every replica against it.

use crate::map::Map as BTreeMap;

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::front::{self, FrontOp};
use crate::hlc::Hlc;
use crate::lww::{Clocks, SetElem};
use crate::op::{self, Action, Known, Op};

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Row {
    /// A create/append op for this row has been seen.
    pub exists: bool,
    pub fields: Map<String, Value>,
    #[serde(skip)]
    pub clocks: Clocks,
    /// Number of revise ops (edits) applied, for `revision_count`.
    #[serde(skip_serializing_if = "is_zero")]
    pub edits: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Projection {
    /// table → id → row
    pub rows: BTreeMap<String, BTreeMap<String, Row>>,
    /// table → element key → present
    pub sets: BTreeMap<String, BTreeMap<String, bool>>,
    /// account id → folded front
    pub fronts: BTreeMap<String, front::FoldResult>,
    /// Configured accounts only. Current named-front state; histories are read separately.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub front_systems: BTreeMap<String, crate::front_projection::Current>,
    /// account id → concurrent-switch review cards (SYNC.md §5.7); resolutions are in
    /// `rows.front_review`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub reviews: BTreeMap<String, Vec<front::Review>>,
    /// ops that weren't projected (unknown kind / newer version / bad payload)
    pub opaque: usize,
    /// LWW element-set clocks while projecting; cleared at the end.
    #[serde(skip)]
    pub(crate) set_clocks: BTreeMap<(String, String), SetElem>,
}

impl Projection {
    pub fn row(&self, table: &str, id: &str) -> Option<&Row> {
        self.rows.get(table)?.get(id)
    }

    /// Canonical JSON for comparisons.
    pub fn canonical(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// Keep the best copy of each op: the one the server has stamped (seq) wins over a local copy.
pub fn dedupe<'a>(ops: impl IntoIterator<Item = &'a Op>) -> Vec<&'a Op> {
    let mut by_id: BTreeMap<&str, &Op> = BTreeMap::new();
    for o in ops {
        by_id
            .entry(o.id.as_str())
            .and_modify(|cur| {
                if cur.seq.is_none() && o.seq.is_some() {
                    *cur = o;
                }
            })
            .or_insert(o);
    }
    let mut v: Vec<&Op> = by_id.into_values().collect();
    crate::sort::by(&mut v, |a, b| (a.hlc, &a.id).cmp(&(b.hlc, &b.id)));
    v
}

/// A read mark: (message time, message id, op clock).
pub type ReadMark = (i64, String, Hlc);

/// The mark a `read.mark` / `read.set` op carries.
pub fn read_mark_of(o: &Op) -> ReadMark {
    let at = o.payload.get("message_at").and_then(Value::as_i64).unwrap_or(0);
    (at, str_field(o, "message_id").to_string(), o.hlc)
}

/// The furthest mark written after the manual `read.set` (all of them if there is none).
/// `read_best(prev_best ∪ new marks)` equals `read_best(all marks)`, so it can be kept running.
pub fn read_best(marks: impl IntoIterator<Item = ReadMark>, manual: Option<&ReadMark>) -> Option<ReadMark> {
    let floor = manual.map(|m| m.2);
    marks.into_iter().filter(|m| floor.is_none_or(|f| m.2 > f)).max_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)))
}

/// The effective read position: the later of the best mark and the manual set.
pub fn read_effective(best: Option<ReadMark>, manual: Option<ReadMark>) -> Option<ReadMark> {
    match (best, manual) {
        (Some(m), Some(s)) => Some(if (m.0, &m.1) > (s.0, &s.1) { m } else { s }),
        (m, s) => m.or(s),
    }
}
/// Per read-state key: all `read.mark`s, and the latest `read.set`.
pub(crate) type Reads = BTreeMap<String, (Vec<ReadMark>, Option<ReadMark>)>;

fn scope_account(op: &Op) -> Option<&str> {
    op.scope.strip_prefix("account:")
}

fn set_fields<'a>(p: &'a mut Projection, table: &str, id: &str, hlc: Hlc, fields: &Map<String, Value>) -> &'a mut Row {
    let row = p.rows.entry(table.to_string()).or_default().entry(id.to_string()).or_default();
    let won = crate::lww::apply_fields(&mut row.clocks, hlc, fields);
    for (k, v) in won {
        row.fields.insert(k, v);
    }
    row
}

fn one(k: &str, v: Value) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert(k.to_string(), v);
    m
}

fn str_field<'a>(o: &'a Op, k: &str) -> &'a str {
    o.payload.get(k).and_then(Value::as_str).unwrap_or("")
}

/// Project a set of ops. Duplicates (same id) are collapsed first.
pub fn project<'a>(ops: impl IntoIterator<Item = &'a Op>) -> Projection {
    project_indexed(ops).0
}

/// The effective channel and attribution a message row projects to after folding its ops
/// (D3 r7 Group C): shared by write-time speaker/read-only checks and projection so policy
/// always judges what will actually be stored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageFold {
    pub exists: bool,
    pub channel_id: Option<String>,
    /// One author list per attribution unit the projector stores: `authors`, plus each explicit
    /// non-empty `segments[i].authors` (when `segments` is absent or empty, the projector
    /// regenerates its single implicit segment from `authors`, already represented by unit 0).
    /// Empty strings are dropped so stored `""` reads as unattributed (`[]`).
    pub attribution: Vec<Vec<String>>,
}

/// Extract the attribution units that `project::message_rows` stores from a message's folded
/// fields. Empty strings are filtered out so stored `""` never passes as a named speaker (D-272).
pub fn message_attribution(fields: &Map<String, Value>) -> Vec<Vec<String>> {
    let clean = |v: Option<&Value>| -> Vec<String> {
        v.and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    };
    let mut units = vec![clean(fields.get("authors"))];
    if let Some(segs) = fields.get("segments").and_then(Value::as_array)
        && !segs.is_empty()
    {
        for seg in segs {
            units.push(clean(seg.get("authors")));
        }
    }
    units
}

/// Fold `existing` ops for message `id` together with `candidate` using the exact reference
/// projector (`project`), returning the resulting message's existence, `channel_id`, and
/// attribution units.
pub fn fold_message<'a>(existing: impl IntoIterator<Item = &'a Op>, candidate: &'a Op, id: &str) -> MessageFold {
    let message_ops = existing.into_iter().chain(std::iter::once(candidate)).filter(|o| {
        op::spec(&o.kind)
            .is_some_and(|s| s.table == "message" && s.action != Action::SetAdd && s.action != Action::SetRemove)
    });
    let proj = project(message_ops);
    let Some(row) = proj.row("message", id) else {
        return MessageFold::default();
    };
    let channel_id = row.fields.get("channel_id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    MessageFold { exists: row.exists, channel_id, attribution: message_attribution(&row.fields) }
}

pub(crate) type FrontSystems<'a> = BTreeMap<String, Vec<&'a Op>>;

/// Also retain the current-state append guards for a live projector's first load.
pub(crate) fn project_indexed<'a>(
    ops: impl IntoIterator<Item = &'a Op>,
) -> (Projection, BTreeMap<String, crate::front_projection::Index>) {
    project_sorted(dedupe(ops))
}

fn project_sorted(ops: Vec<&Op>) -> (Projection, BTreeMap<String, crate::front_projection::Index>) {
    let mut p = Projection::default();
    let mut front_ops: BTreeMap<String, Vec<FrontOp>> = BTreeMap::new();
    let mut front_systems = FrontSystems::new();
    // read.mark maxima and read.set, resolved after the loop
    let mut reads: Reads = BTreeMap::new();

    for o in ops {
        apply_op(&mut p, o, &mut front_ops, &mut front_systems, &mut reads);
    }

    for (acct, ops) in front_ops {
        let folded = front::fold(&ops);
        let reviews = front::reviews(&ops, &folded, front::DEFAULT_REVIEW_WINDOW_MS);
        if !reviews.is_empty() {
            p.reviews.insert(acct.clone(), reviews);
        }
        p.fronts.insert(acct, folded);
    }
    for (key, (marks, manual)) in reads {
        if let Some(row) = read_row(marks, manual) {
            p.rows.entry("read_state".into()).or_default().insert(key, row);
        }
    }
    p.set_clocks.clear();
    let mut indexes = BTreeMap::new();
    for (account, ops) in front_systems {
        if ops.iter().any(|o| crate::front_history::is_named_kind(&o.kind)) {
            let index = crate::front_projection::Index::from_ops(&account, ops);
            p.front_systems.insert(account.clone(), index.current.clone());
            indexes.insert(account, index);
        }
    }
    (p, indexes)
}

/// The effective read position for one read-state key: the furthest mark newer than the last
/// manual `read.set`, or that set.
pub(crate) fn read_row(marks: Vec<ReadMark>, manual: Option<ReadMark>) -> Option<Row> {
    let best = read_best(marks, manual.as_ref());
    let effective = read_effective(best, manual)?;
    let mut row = Row { exists: true, ..Default::default() };
    row.fields.insert("last_read_message_id".into(), json!(effective.1));
    row.fields.insert("last_read_message_at".into(), json!(effective.0));
    Some(row)
}

/// Columns managed by the op envelope, server, or dedicated actions rather than free-form payloads.
const MANAGED_FIELDS: &[&str] = &[
    "id",
    "clocks",
    "created_at",
    "account_id",
    "updated_at",
    "deleted_at",
    "archived_at",
    "revision_count",
    "received_at",
    "device_id",
    "occurred_at",
    "occurred_local",
    "tz_offset_min",
    "edited_at",
    "owner_account_id",
    "created_by",
    "hlc",
    "seq",
    "reply_to_id",
    "repost_of_id",
    "pinned_at",
    "pinned_by_member",
    "thread_channel_id",
    "created_by_account_id",
    "deleted_by_account_id",
    "deleted_by_member_id",
    "created_seq",
    "created_hlc",
    "link_hlc",
    "link_op_id",
    "explicit_ends",
    "explicit_deleted",
    "op_id",
];

/// Structural fields set when a message or post is created and never altered by an edit. `authors`
/// and `attachments` are here because a sealed value's associated data binds them (ENCRYPTION §3.3):
/// an edit's envelopes bind the creating op's values, so the projected row must keep them.
const REVISE_IMMUTABLE_FIELDS: &[&str] = &[
    "message_id",
    "post_id",
    "channel_id",
    "visibility",
    "reply_to",
    "repost_of",
    "quote",
    "forward_of_id",
    "forward_snapshot",
    "kind",
    "sent_offline",
    "poll",
    "handover",
    "authors",
    "attachments",
];

/// Apply one op to a projection (the body of [`project`]; also used by the incremental
/// [`crate::projector::Projector`], so both share exactly one definition of every op's effect).
pub(crate) fn apply_op<'a>(
    p: &mut Projection,
    o: &'a Op,
    front_ops: &mut BTreeMap<String, Vec<FrontOp>>,
    front_systems: &mut FrontSystems<'a>,
    reads: &mut Reads,
) {
    let Ok(Known::Yes(spec)) = op::validate(o) else {
        p.opaque += 1;
        return;
    };
    let entity = o.entity().unwrap_or("");
    let payload = o.payload_obj().cloned().unwrap_or_default();
    // IDENTITY §3.3 (I3a): a remap's rows are its own shape, not the payload's keys
    if spec.table == "remap" {
        remap_rows(p, o, &payload);
        return;
    }
    let trash_item = matches!(spec.table, "message" | "post" | "member" | "member_group" | "channel");
    match spec.action {
        Action::Create | Action::Append => {
            let mut fields = payload.clone();
            for k in MANAGED_FIELDS {
                fields.remove(*k);
            }
            // a space's creator is its owner, as the server's `space.owner_account_id` (first create)
            if trash_item || spec.table == "space" {
                fields.insert("created_by_account_id".into(), json!(o.account_id));
            }
            if spec.action == Action::Append {
                fields.insert("occurred_at".into(), json!(o.time()));
                fields.insert("account_id".into(), json!(o.account_id));
            }
            let row = set_fields(p, spec.table, entity, o.hlc, &fields);
            row.exists = true;
        }
        Action::Set => {
            let mut fields = payload.clone();
            if spec.table == "system" {
                let row = p.rows.entry("system".into()).or_default().entry(entity.into()).or_default();
                crate::identity::condition::project_time_rules(row, o);
                fields.remove("time_rules");
            }
            for k in MANAGED_FIELDS {
                fields.remove(*k);
            }
            let row = set_fields(p, spec.table, entity, o.hlc, &fields);
            if op::set_upserts(spec.table) {
                row.exists = true;
            }
            if spec.table == "relationship" {
                let mut prov = crate::identity::RelationshipProvenance::from_fields(&row.fields);
                prov.observe(o);
                prov.write_to_fields(&mut row.fields);
            }
        }
        Action::Revise => {
            let mut fields = payload.clone();
            for k in MANAGED_FIELDS.iter().chain(REVISE_IMMUTABLE_FIELDS.iter()) {
                fields.remove(*k);
            }
            fields.insert("edited_at".into(), json!(o.time()));
            let row = set_fields(p, spec.table, entity, o.hlc, &fields);
            row.edits += 1;
        }
        Action::Delete => {
            let mut fields = one("deleted_at", json!(o.time()));
            if trash_item {
                fields.insert("deleted_by_account_id".into(), json!(o.account_id));
                // the acting member, for Trash's "Deleted by" (F9.5); null when none was named
                fields.insert("deleted_by_member_id".into(), json!(o.member_id));
            }
            let row = set_fields(p, spec.table, entity, o.hlc, &fields);
            if spec.table == "relationship" {
                let mut prov = crate::identity::RelationshipProvenance::from_fields(&row.fields);
                prov.observe(o);
                prov.write_to_fields(&mut row.fields);
            }
        }
        Action::Restore => {
            let mut fields = one("deleted_at", Value::Null);
            if trash_item {
                fields.insert("deleted_by_account_id".into(), Value::Null);
                fields.insert("deleted_by_member_id".into(), Value::Null);
            }
            let row = set_fields(p, spec.table, entity, o.hlc, &fields);
            if spec.table == "relationship" {
                let mut prov = crate::identity::RelationshipProvenance::from_fields(&row.fields);
                prov.observe(o);
                prov.write_to_fields(&mut row.fields);
            }
        }
        Action::Archive => {
            set_fields(p, spec.table, entity, o.hlc, &one("archived_at", json!(o.time())));
        }
        Action::Unarchive => {
            set_fields(p, spec.table, entity, o.hlc, &one("archived_at", Value::Null));
        }
        Action::SetAdd | Action::SetRemove => {
            // element key: entity + canonical payload (serde_json maps are sorted)
            let key = format!("{entity}|{}", Value::Object(payload.clone()));
            let elem = p.set_clocks.entry((spec.table.to_string(), key.clone())).or_default();
            if spec.action == Action::SetAdd {
                elem.add(o.hlc);
            } else {
                elem.remove(o.hlc);
            }
            let present = elem.is_present();
            // when it was written (D-564): the time of the add that wins, whatever came in between
            if spec.table == "reaction" && spec.action == Action::SetAdd {
                set_fields(p, "reaction_at", &key, o.hlc, &one("at", json!(o.time()))).exists = true;
            }
            p.sets.entry(spec.table.to_string()).or_default().insert(key, present);
        }
        Action::Front => {
            if let (Some(acct), Ok(f)) = (scope_account(o), FrontOp::from_op(o)) {
                front_ops.entry(acct.to_string()).or_default().push(f);
                front_systems.entry(acct.to_string()).or_default().push(o);
            } else {
                p.opaque += 1;
            }
        }
        Action::NamedFront => {
            if let Some(account) = scope_account(o)
                && let Ok(Some(_)) = crate::front_history::Event::from_op(account, o)
            {
                front_systems.entry(account.into()).or_default().push(o);
            } else {
                p.opaque += 1;
            }
        }
        Action::Special => special(p, o, &payload, reads),
        Action::Admin => p.opaque += 1,
    }
}

/// IDENTITY §3.2/§3.3 (I3a). A `remap.create` writes its `remap` row, one `remap_entry` row per
/// entry (`<remap>|<entry>`) and one `remap_member` row per id on each side
/// (`<remap>|<entry>|<from or to>|<position>`), every field LWW like a message's (the server refuses
/// a second create, so the fold never meets one). A `remap.reverse` sets the remap row's
/// `reversed_at` (its time, or null for `reversed: false`), LWW by canonical (HLC, id): each row
/// depends only on the ops that write it, as the incremental projector needs. The one reader is
/// `identity::lineage::from_projection` (D-443).
fn remap_rows(p: &mut Projection, o: &Op, payload: &Map<String, Value>) {
    let id = o.entity().unwrap_or("");
    if o.kind == "remap.reverse" {
        let reversed = payload.get("reversed").and_then(Value::as_bool).unwrap_or(false);
        let at = if reversed { json!(o.time()) } else { Value::Null };
        set_fields(p, "remap", id, o.hlc, &one("reversed_at", at));
        return;
    }
    let Ok(r) = crate::json::from_value::<crate::identity::lineage::Remap>(Value::Object(payload.clone())) else {
        p.opaque += 1;
        return;
    };
    let mut f = Map::new();
    f.insert("account_id".into(), json!(scope_account(o)));
    f.insert("effective_at".into(), json!(r.effective_at));
    f.insert("until_at".into(), json!(r.until_at));
    f.insert("scope".into(), json!(r.scope));
    f.insert("root_id".into(), json!(r.root));
    f.insert("maintainer_id".into(), json!(r.maintainer));
    f.insert("visibility".into(), r.visibility.clone().unwrap_or(Value::Null));
    f.insert("companion_ids".into(), json!(r.companion_ids));
    f.insert("created_at".into(), json!(o.time()));
    f.insert("hlc".into(), json!(o.hlc));
    f.insert("op_id".into(), json!(o.id));
    set_fields(p, "remap", id, o.hlc, &f).exists = true;
    for (position, e) in r.entries.iter().enumerate() {
        let mut f = Map::new();
        f.insert("remap_id".into(), json!(id));
        f.insert("entry_id".into(), json!(e.id));
        f.insert("position".into(), json!(position));
        f.insert("mode".into(), json!(e.mode));
        f.insert("past".into(), json!(e.past));
        f.insert("counts".into(), json!(e.counts));
        f.insert("handles".into(), json!(e.handles));
        set_fields(p, "remap_entry", &format!("{id}|{}", e.id), o.hlc, &f).exists = true;
        for (side, ids) in [("from", &e.from), ("to", &e.to)] {
            for (position, member) in ids.iter().enumerate() {
                let mut f = Map::new();
                f.insert("remap_id".into(), json!(id));
                f.insert("entry_id".into(), json!(e.id));
                f.insert("side".into(), json!(side));
                f.insert("member_id".into(), json!(member));
                f.insert("position".into(), json!(position));
                let key = format!("{id}|{}|{side}|{position}", e.id);
                set_fields(p, "remap_member", &key, o.hlc, &f).exists = true;
            }
        }
    }
}

fn special(p: &mut Projection, o: &Op, payload: &Map<String, Value>, reads: &mut Reads) {
    let entity = o.entity().unwrap_or("");
    let acct = o.account_id.clone().unwrap_or_default();
    match o.kind.as_str() {
        "field.set_value" => {
            let id = format!("{}|{}", str_field(o, "member_id"), str_field(o, "field_id"));
            let v = payload.get("value").cloned().unwrap_or(Value::Null);
            set_fields(p, "field_value", &id, o.hlc, &one("value", v)).exists = true;
        }
        // one vote per (poll, member), keyed `<poll>|<member>`; the payload is `{member_id, choices}`
        "poll.vote" => {
            let id = format!("{entity}|{}", str_field(o, "member_id"));
            set_fields(p, "poll_vote", &id, o.hlc, payload).exists = true;
        }
        "message.poll_tally" | "post.poll_tally" => set_fields(p, "poll_tally", entity, o.hlc, payload).exists = true,
        // the first close wins whatever order the ops arrive in (D-136): the earliest time, not LWW
        "message.poll_close" | "post.poll_close" => {
            let at = o.time();
            let row = p.rows.entry("poll_close".into()).or_default().entry(entity.to_string()).or_default();
            if row.fields.get("closed_at").and_then(Value::as_i64).is_none_or(|t| at < t) {
                row.fields.insert("closed_at".into(), Value::from(at));
            }
            row.exists = true;
        }
        // LWW per (poll, member): when each of our members was last reminded to vote (D-136)
        "poll.nudge" => {
            for member in payload.get("member_ids").and_then(Value::as_array).into_iter().flatten() {
                let id = format!("{entity}|{}", member.as_str().unwrap_or_default());
                set_fields(p, "poll_nudge", &id, o.hlc, &one("nudged_at", Value::from(o.time()))).exists = true;
            }
        }
        // D-132: who took a handover, LWW per (message, member), keyed `<message>|<member>`
        "handover.ack" => {
            let member = str_field(o, "member_id");
            let mut f = Map::new();
            f.insert("message_id".into(), json!(entity));
            f.insert("member_id".into(), json!(member));
            f.insert("acked_at".into(), json!(o.time()));
            set_fields(p, "handover_ack", &format!("{entity}|{member}"), o.hlc, &f).exists = true;
        }
        // D-132: a tick on a handover's checklist, LWW per (message, item), keyed `<message>|<item>`
        "checklist.set" => {
            let item = str_field(o, "item_id");
            let mut f = Map::new();
            f.insert("message_id".into(), json!(entity));
            f.insert("item_id".into(), json!(item));
            f.insert("done".into(), json!(payload.get("done").and_then(Value::as_bool).unwrap_or(false)));
            f.insert("member_id".into(), json!(str_field(o, "member_id")));
            set_fields(p, "checklist_item_state", &format!("{entity}|{item}"), o.hlc, &f).exists = true;
        }
        "front.review_resolve" => {
            if let Some((id, resolution)) = front::review_resolution(o) {
                set_fields(p, "front_review", id, o.hlc, &one("resolution", Value::String(resolution.into())));
            }
        }
        "space.set_role" => {
            let id = format!("{entity}|{}", str_field(o, "account_id"));
            let v = payload.get("role").cloned().unwrap_or(Value::Null);
            set_fields(p, "space_member", &id, o.hlc, &one("role", v));
        }
        "space.set_roles" => {
            let v = payload.get("roles").cloned().unwrap_or(Value::Null);
            set_fields(p, "space", entity, o.hlc, &one("roles", v));
        }
        // a channel's or (D-133) the whole space's overrides, keyed `<channel or space>|<type>|<target>`
        "channel.set_permission" | "space.set_permission" => {
            let table = if o.kind == "channel.set_permission" { "channel_permission" } else { "space_permission" };
            let id = format!("{entity}|{}|{}", str_field(o, "target_type"), str_field(o, "target_id"));
            let mut f = Map::new();
            f.insert("allow".into(), payload.get("allow").cloned().unwrap_or(json!([])));
            f.insert("deny".into(), payload.get("deny").cloned().unwrap_or(json!([])));
            set_fields(p, table, &id, o.hlc, &f).exists = true;
        }
        // what the writing account shares in the space (D-133), keyed `<space>|<account>`, LWW per field
        "space.set_sharing" => {
            let id = format!("{entity}|{acct}");
            let f: Map<String, Value> = payload
                .iter()
                .filter(|(k, _)| op::SHARING_FIELDS.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            set_fields(p, "space_sharing", &id, o.hlc, &f).exists = true;
        }
        "message.pin" | "message.unpin" => {
            let pin = o.kind == "message.pin";
            let mut f = Map::new();
            f.insert("pinned_at".into(), if pin { json!(o.time()) } else { Value::Null });
            f.insert("pinned_by_member".into(), if pin { json!(o.member_id) } else { Value::Null });
            set_fields(p, "message", entity, o.hlc, &f);
        }
        "read.mark" | "read.set" => {
            let key = format!("{}|{acct}|{}", str_field(o, "channel_id"), str_field(o, "reader_member_id"));
            let v = read_mark_of(o);
            let e = reads.entry(key).or_default();
            if o.kind == "read.mark" {
                e.0.push(v);
            } else if e.1.as_ref().is_none_or(|cur| v.2 > cur.2) {
                e.1 = Some(v);
            }
        }
        "highlight.reorder" => {
            let id = format!("{}|{}", str_field(o, "profile_member_id"), str_field(o, "post_id"));
            let v = payload.get("sort_key").cloned().unwrap_or(Value::Null);
            set_fields(p, "highlight_order", &id, o.hlc, &one("sort_key", v));
        }
        "follow.request" => {
            // Written by the server into the *target's* scope on the follower's behalf
            // (POST /follows), so the follower comes from the payload; the author otherwise.
            let mut f = payload.clone();
            if !f.get("follower_account_id").is_some_and(Value::is_string) {
                f.insert("follower_account_id".into(), json!(acct));
            }
            f.insert("status".into(), json!("requested"));
            set_fields(p, "follow", entity, o.hlc, &f).exists = true;
        }
        "follow.accept" => {
            set_fields(p, "follow", entity, o.hlc, &one("status", json!("active")));
        }
        "follow.end" => {
            set_fields(p, "follow", entity, o.hlc, &one("status", json!("ended")));
        }
        "follow.set_ceiling" => {
            let v = payload.get("ceiling").cloned().unwrap_or(json!({}));
            set_fields(p, "follow", entity, o.hlc, &one("ceiling", v));
        }
        "follow.set_prefs" => {
            let v = payload.get("prefs").cloned().unwrap_or(json!({}));
            set_fields(p, "follow", entity, o.hlc, &one("prefs", v));
        }
        "pref.set" => {
            let id = format!("{acct}|{}|{}", str_field(o, "device"), str_field(o, "key"));
            let v = payload.get("value").cloned().unwrap_or(Value::Null);
            let mut f = one("value", v);
            f.insert("hlc".into(), json!(o.hlc.to_string()));
            f.insert("op_id".into(), json!(o.id));
            set_fields(p, "pref", &id, o.hlc, &f).exists = true;
        }
        // D-548: known, and nothing to project: the log holds the record
        "remap.unpacked" => {}
        _ => p.opaque += 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hlc::Hlc;
    use crate::id::new_id;
    use crate::op::Op;
    use crate::time::TimeSource;

    fn op(kind: &str, scope: &str, entity: &str, payload: Value) -> Op {
        Op {
            id: new_id(1_790_000_000_000, [1; 10]),
            kind: kind.into(),
            v: 1,
            scope: scope.into(),
            entity_id: Some(entity.into()),
            hlc: Hlc::new(1, 0, 1),
            device_at: 1_790_000_000_000,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: Some("acc".into()),
            device_id: Some("dev".into()),
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        }
    }

    /// ENCRYPTION §3.3: an edit's envelopes bind the creating op's values, so an edit can never
    /// change `authors` or `attachments`; the projected row keeps the create's.
    #[test]
    fn an_edit_cannot_change_authors_or_attachments() {
        let scope = format!("space:{}", new_id(1_790_000_000_000, [9; 10]));
        let message = new_id(1_790_000_000_000, [3; 10]);
        let sent = op(
            "message.send",
            &scope,
            &message,
            json!({"channel_id": "ch1", "authors": ["a1"], "attachments": ["att1"], "text": "hi", "entities": []}),
        );
        let mut edit = op(
            "message.edit",
            &scope,
            &message,
            json!({"message_id": message.clone(), "authors": ["a2"], "attachments": ["att2"], "text": "hi!", "entities": []}),
        );
        edit.id = new_id(1_790_000_000_001, [2; 10]);
        edit.hlc = Hlc::new(2, 0, 1);
        let p = project([&sent, &edit]);
        let row = p.row("message", &message).unwrap();
        assert_eq!(row.fields["authors"], json!(["a1"]));
        assert_eq!(row.fields["attachments"], json!(["att1"]));
        assert_eq!(row.fields["text"], json!("hi!"), "the words still change");
    }
}
