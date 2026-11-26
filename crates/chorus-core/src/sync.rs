//! Sync protocol (SYNC.md §4–7), sans-IO.
//!
//! - [`Frame`]: the wire frames.
//! - [`Digest`]: order-independent summary of a replica's ops for a scope.
//! - [`ClientEngine`]: the device side. Pure state machine over a [`ClientStore`]; Android and
//!   web drive it through FFI and give it their database.
//! - [`MemServer`]: an in-memory reference server with the exact semantics the real server must
//!   have. The convergence simulator runs clients against it; the real server is tested against
//!   the same scenarios end to end.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::op::{self, Op, OpError, Scope};
use crate::time::{self, ClockSample};

/// Max ops per push batch.
pub const BATCH_OPS: usize = 500;
/// Batches in flight per connection.
pub const MAX_IN_FLIGHT: usize = 4;
/// Catch-up page size.
pub const PAGE_OPS: usize = 1000;

// ─── digest ──────────────────────────────────────────────────────────────────

/// `count` + XOR of truncated sha256(op id) over a set of ops (SYNC.md §6.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Digest {
    pub count: u64,
    #[serde(with = "hex16")]
    pub xor: [u8; 16],
}

impl Digest {
    /// Toggle one op id in. Call exactly once per op (adding twice removes it).
    pub fn add(&mut self, op_id: &str) {
        let h = Sha256::digest(op_id.as_bytes());
        for (x, b) in self.xor.iter_mut().zip(h.iter()) {
            *x ^= b;
        }
        self.count += 1;
    }

    /// Toggle one op id back out (the inverse of [`Digest::add`]).
    pub fn remove(&mut self, op_id: &str) {
        let h = Sha256::digest(op_id.as_bytes());
        for (x, b) in self.xor.iter_mut().zip(h.iter()) {
            *x ^= b;
        }
        self.count = self.count.wrapping_sub(1);
    }

    pub fn of<'a>(ids: impl IntoIterator<Item = &'a str>) -> Digest {
        let mut d = Digest::default();
        for id in ids {
            d.add(id);
        }
        d
    }
}

mod hex16 {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[u8; 16], s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&v.iter().map(|b| format!("{b:02x}")).collect::<String>())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 16], D::Error> {
        let s = String::deserialize(d)?;
        let mut out = [0u8; 16];
        if s.len() != 32 {
            return Err(serde::de::Error::custom("digest must be 32 hex chars"));
        }
        for (i, o) in out.iter_mut().enumerate() {
            let hex = |b: u8| match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            };
            let bytes = s.as_bytes();
            *o = hex(bytes[2 * i])
                .zip(hex(bytes[2 * i + 1]))
                .map(|(high, low)| high * 16 + low)
                .ok_or_else(|| serde::de::Error::custom("digest must contain only hex digits"))?;
        }
        Ok(out)
    }
}

// ─── frames ──────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClockReading {
    pub wall: i64,
    #[serde(default)]
    pub mono: Option<i64>,
    #[serde(default)]
    pub boot_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AckError {
    pub code: String,
    pub message: String,
    pub retry: bool,
    /// With `retry`: send it again no sooner than this many ms from now (slow mode, D-076). The
    /// device holds the op until then instead of re-sending it at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AckResult {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at: Option<i64>,
    /// Author account/device as stored (differs from the pusher for reconcile re-pushes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AckError>,
}

impl AckResult {
    pub fn ok(o: &Op) -> AckResult {
        AckResult {
            id: o.id.clone(),
            seq: o.seq,
            occurred_at: o.occurred_at,
            received_at: o.received_at,
            account_id: o.account_id.clone(),
            device_id: o.device_id.clone(),
            error: None,
        }
    }

    pub fn err(id: String, code: &str, message: String, retry: bool) -> AckResult {
        AckResult {
            id,
            seq: None,
            occurred_at: None,
            received_at: None,
            account_id: None,
            device_id: None,
            error: Some(AckError { code: code.into(), message, retry, retry_after_ms: None }),
        }
    }

    /// Refused for now: the device holds the op and sends it again after `after_ms` (D-076).
    pub fn later(id: String, code: &str, message: String, after_ms: i64) -> AckResult {
        let mut r = AckResult::err(id, code, message, true);
        if let Some(e) = r.error.as_mut() {
            e.retry_after_ms = Some(after_ms.max(0));
        }
        r
    }
}

/// Everything the server adds to an op when it accepts it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub seq: i64,
    pub occurred_at: i64,
    pub received_at: i64,
    pub account_id: String,
    pub device_id: String,
}

impl Stamp {
    pub fn apply(&self, o: &mut Op) {
        o.seq = Some(self.seq);
        o.occurred_at = Some(self.occurred_at);
        o.received_at = Some(self.received_at);
        o.account_id = Some(self.account_id.clone());
        o.device_id = Some(self.device_id.clone());
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "snake_case")]
pub enum Frame {
    Hello {
        device_id: String,
        #[serde(default)]
        token: String,
        #[serde(default)]
        epoch: Option<String>,
        cursors: BTreeMap<String, i64>,
        #[serde(default)]
        view_seq: i64,
        #[serde(default)]
        digests: BTreeMap<String, Digest>,
        clock: ClockReading,
        #[serde(default)]
        core: String,
        #[serde(default)]
        app: String,
        #[serde(default)]
        outbox: usize,
        /// A windowed replica (SYNC §6.5): message-family ops written before this time are left
        /// out of this connection's catch-up, live ops, repairs and digests; the device keeps
        /// none of them either, and reads older history over REST. `None`: everything.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<i64>,
    },
    Welcome {
        server_time: i64,
        epoch: String,
        /// The account this device belongs to (the server is the authority).
        account_id: String,
        offset_ms: i64,
        scopes: Vec<String>,
        /// Server's highest seq per granted scope (used by reconcile).
        max_seq: BTreeMap<String, i64>,
        reconcile: bool,
        core_min: String,
    },
    Push {
        batch: String,
        ops: Vec<Op>,
        /// Reconcile re-push of already-accepted ops (SYNC.md §7.3).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        restore: bool,
    },
    Ack {
        batch: String,
        results: Vec<AckResult>,
    },
    Ops {
        scope: String,
        ops: Vec<Op>,
        to: i64,
    },
    /// End of catch-up for a scope, with the server's digest of what the device should now hold.
    Caught {
        scope: String,
        to: i64,
        digest: Digest,
    },
    /// Client asks for a scope from `after` (used to repair after a digest mismatch).
    Pull {
        scope: String,
        after: i64,
    },
    Scope {
        #[serde(default)]
        add: Vec<String>,
        #[serde(default)]
        remove: Vec<String>,
    },
    Ping {
        clock: ClockReading,
    },
    Pong {
        server_time: i64,
    },
    Error {
        code: String,
        message: String,
    },
}
crate::tagged!(Frame, "t");

/// Whether a windowed replica leaves `o` out (SYNC §6.5): a message, reaction, attachment or
/// read mark the server received before `window`. Received, not written: a message written
/// offline long ago that arrived today stays on the device (it's newer than any backup, so the
/// device may be what brings it back after a restore). Channels, spaces, permissions and the
/// account scope are never left out: they're small and everything else hangs on them.
pub fn outside_window(o: &Op, window: Option<i64>) -> bool {
    let Some(w) = window else { return false };
    let k = o.kind.as_str();
    (k.starts_with("message.") || k.starts_with("reaction.") || k.starts_with("attachment.") || k.starts_with("read."))
        && o.received_at.or(o.occurred_at).unwrap_or(o.device_at) < w
}

// ─── client ──────────────────────────────────────────────────────────────────

/// What the client engine needs from the device's database. Implemented over Room (Android),
/// IndexedDB (web) and memory (tests).
pub trait ClientStore {
    fn epoch(&self) -> Option<String>;
    fn set_epoch(&mut self, epoch: &str);
    fn cursor(&self, scope: &str) -> i64;
    fn set_cursor(&mut self, scope: &str, seq: i64);
    fn scopes(&self) -> Vec<String>;
    fn set_scopes(&mut self, scopes: &[String]);
    /// Insert a server-confirmed op, replacing a local copy with the same id.
    fn put_remote(&mut self, op: Op);
    /// Mark an op confirmed with the server's stamp.
    fn ack(&mut self, id: &str, stamp: &Stamp);
    /// Move a pending op to "sync issues" (it stays out of projections and digests).
    fn reject(&mut self, id: &str, error: AckError);
    /// Pending ops excluding `skip`: new local ops in creation order (`restore == false`) or
    /// ops being restored to the server after a restore (`restore == true`).
    fn pending(&self, skip: &BTreeSet<String>, limit: usize, restore: bool) -> Vec<Op>;
    /// Put every confirmed op of a scope back into the outbox, flagged restore, keeping its
    /// stamps except `seq` (SYNC.md §7.3).
    fn demote_for_restore(&mut self, scope: &str);
    /// Digest of confirmed ops in a scope.
    fn digest(&self, scope: &str) -> Digest;
    /// Forget confirmed-state bookkeeping so the scope can be re-pulled (ops are kept).
    fn reset_scope(&mut self, scope: &str);
    /// Drop the scope's confirmed ops whose ids aren't in `keep` (the sweep that ends a repair).
    /// Pending and restoring ops stay.
    fn evict(&mut self, scope: &str, keep: &BTreeSet<String>);
    /// A scope the account no longer reads: drop its confirmed ops and the copies being restored
    /// to a restored server (the server would refuse them now, or ack ones it has, which would
    /// confirm them here again). The device's own unsent ops stay, to be refused with a reason.
    fn forget(&mut self, scope: &str);
    /// A windowed replica (SYNC §6.5): drop confirmed ops [`outside_window`] (not pending or
    /// restoring ones), reporting them as removed.
    fn trim(&mut self, window: i64);
    /// [`ClientStore::trim`] for just these ops (ones confirmed a moment ago).
    fn trim_ids(&mut self, window: i64, ids: &[String]);
    /// What this device knows about the creating op of `id`'s entity, for an `unknown_parent`
    /// ack on `id` (no default: every store must answer).
    fn parent_state(&self, id: &str) -> ParentState;
    /// Lightweight dependency metadata for pending (`restore == false`) or restoring
    /// (`restore == true`) ops, used by [`ClientEngine::pump`] without cloning payloads.
    fn pending_meta(&self, restore: bool) -> Vec<PendingMeta> {
        self.pending(&BTreeSet::new(), usize::MAX, restore).iter().map(PendingMeta::from_op).collect()
    }
}

/// Minimal per-op dependency metadata used by [`ClientEngine::pump`] without cloning payloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingMeta {
    pub id: String,
    pub creates: bool,
    pub table: Option<&'static str>,
    pub entity: Option<String>,
    pub deps: BTreeSet<Dep>,
}

impl PendingMeta {
    fn from_op(op: &Op) -> Self {
        let creates = op::creates(op);
        let (table, entity) = if creates {
            (op::spec(&op.kind).map(|s| s.table), op.entity().filter(|e| !e.is_empty()).map(str::to_string))
        } else {
            (None, None)
        };
        Self { id: op.id.clone(), creates, table, entity, deps: deps(op) }
    }
}

/// What a device knows about the op that creates an entity another op of its own depends on,
/// when the server answers that op with `unknown_parent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParentState {
    /// The device's creating op was refused for good, or dismissed from *Sync issues*: the
    /// dependent op can never be accepted.
    Rejected,
    /// The device's own creating op is still unconfirmed (held by slow mode, waiting for an
    /// upload, queued offline): the dependent op waits for it, with no time or attempt cap (the
    /// parent's own hold already bounds the wait).
    Pending,
    /// The device has the creating op confirmed, yet the server no longer knows it: the parent
    /// was erased, so waiting cannot help.
    Confirmed,
    /// The device has never had the creating op (another account's, or another device's not yet
    /// pulled): the dependent op waits, within [`UNKNOWN_PARENT_MAX_RETRIES`] and
    /// [`UNKNOWN_PARENT_MAX_HOLD_MS`].
    Unknown,
}

/// A typed entity dependency of an [`Op`]: the projection table and row id that must exist in
/// the log for the server to judge the op (ACCESS §3.1, D-443).
///
/// For `poll.vote` and `poll.nudge` (whose parent may be either a message or a post), `table` is
/// `"poll"` and [`Dep::matches_table`] matches `"message" | "post"`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Dep {
    pub table: &'static str,
    pub id: String,
}

impl Dep {
    /// Whether this dependency can be satisfied by a creating op targeting `table`.
    pub fn matches_table(&self, table: &str) -> bool {
        self.table == table || (self.table == "poll" && matches!(table, "message" | "post"))
    }
}

/// Projection table of `op.entity()` when that entity id names a row in a table (including
/// element-set / special kinds whose `op.entity()` identifies their parent row rather than
/// `spec.table`).
///
/// Payload-keyed kinds return `None`: their `entity_id` is not the row they act on
/// (`op::message_subject` / their payload keys are), so a phantom `(table, entity_id)` dependency
/// would poison `parent_state` and `pump` (Neon r2 #2).
fn entity_table(op: &Op) -> Option<&'static str> {
    let spec = op::spec(&op.kind)?;
    Some(match op.kind.as_str() {
        "reaction.add" | "reaction.remove" | "post.react" | "post.unreact" | "read.mark" | "read.set"
        | "field.set_value" | "highlight.add" | "highlight.remove" | "highlight.reorder" | "pref.set" => return None,
        "group.add_member" | "group.remove_member" => "member_group",
        "space.join"
        | "space.leave"
        | "space.set_role"
        | "space.set_roles"
        | "space.set_permission"
        | "space.set_sharing" => "space",
        "channel.set_permission" => "channel",
        "handover.ack" | "checklist.set" | "message.poll_close" | "message.poll_tally" => "message",
        "post.poll_close" | "post.poll_tally" => "post",
        "poll.vote" | "poll.nudge" => "poll",
        "list.add" | "list.remove" => "member_list",
        "bucket.assign" | "bucket.unassign" => "bucket",
        _ => spec.table,
    })
}

/// Every typed entity `op` depends on: what must already exist in the log for the server to judge it.
///
/// The one answer to "what does this op name" (ACCESS §3.1, D-443): the union of non-creating
/// `op.entity()`, [`op::message_subject`], payload references (`parent_message_id`, `reply_to`,
/// `forward_of_id`, `channel_id`, `attachments`, `post.create`'s `repost_of`/`quote.post_id`),
/// own-account member targets on `poll.vote`/`handover.ack`/`checklist.set`/`poll.nudge`/
/// `group.add_member` and the reacting `member_id` on post reactions (`reaction.add`/
/// `reaction.remove` with `target_type == "post"`, `post.react`/`post.unreact`), and a
/// `relationship.set`'s member target. Creating ops ([`op::creates`]) omit the `(table, entity)`
/// they make so a creating op's own new id never reads [`ParentState::Unknown`]. Never names `op`
/// itself.
pub fn deps(op: &Op) -> BTreeSet<Dep> {
    let creating = op::creates(op);
    let own = op.entity().filter(|id| !id.is_empty());
    let own_table = entity_table(op);
    // A dependent of a creating op names the *entity*, never the op: skip our own id.
    let mut out = BTreeSet::new();
    let add = |out: &mut BTreeSet<Dep>, table: &'static str, id: Option<&str>| {
        if let Some(id) = id.filter(|id| !id.is_empty() && *id != op.id) {
            out.insert(Dep { table, id: id.to_string() });
        }
    };
    let add_array = |out: &mut BTreeSet<Dep>, table: &'static str, key: &str| {
        for item in op.payload.get(key).and_then(serde_json::Value::as_array).into_iter().flatten() {
            add(out, table, item.as_str());
        }
    };
    if !creating && let Some(table) = own_table {
        add(&mut out, table, own);
    }
    if let Some(subj) = op::message_subject(op) {
        let subj_table = if matches!(op.kind.as_str(), "poll.vote" | "poll.nudge") { "poll" } else { "message" };
        if !creating || Some(subj) != own || own_table != Some(subj_table) {
            add(&mut out, subj_table, Some(subj));
        }
    }
    let p_str = |key: &str| op.payload.get(key).and_then(serde_json::Value::as_str);
    add(&mut out, "message", p_str("parent_message_id"));
    let reply_table = if op.kind.starts_with("post.") { "post" } else { "message" };
    add(&mut out, reply_table, p_str("reply_to"));
    add(&mut out, "message", p_str("forward_of_id"));
    add(&mut out, "channel", p_str("channel_id"));
    add_array(&mut out, "attachment", "attachments");
    match op.kind.as_str() {
        "channel.create" => add(&mut out, "space", p_str("space_id")),
        "poll.vote" | "handover.ack" | "checklist.set" | "group.add_member" => {
            add(&mut out, "member", p_str("member_id"));
        }
        "poll.nudge" => {
            add_array(&mut out, "member", "member_ids");
            add(&mut out, "member", p_str("by_member_id"));
        }
        "reaction.add" | "reaction.remove" if p_str("target_type") == Some("post") => {
            add(&mut out, "post", p_str("target_id").or_else(|| p_str("post_id")).or(own));
            add(&mut out, "member", p_str("member_id"));
        }
        "post.react" | "post.unreact" => {
            add(&mut out, "post", p_str("target_id").or_else(|| p_str("post_id")).or(own));
            add(&mut out, "member", p_str("member_id"));
        }
        "relationship.set" if p_str("to_kind") == Some("member") => {
            add(&mut out, "member", p_str("to_id"));
        }
        "post.create" => {
            add(&mut out, "post", p_str("repost_of"));
            add(
                &mut out,
                "post",
                op.payload.get("quote").and_then(|q| q.get("post_id")).and_then(serde_json::Value::as_str),
            );
        }
        _ => {}
    }
    out
}

/// Close `skip` transitively (ACCESS §3.1, D-443): while a creating op waits for the server
/// (`skip` holds its id), every pending op — creating or non-creating — that needs the
/// `(table, entity)` it makes waits too; newly skipped creating ops continue propagating the hold
/// transitively, whereas held non-creating ops never block other ops on existing entities.
/// `skip` and `blocked` only grow, so any synthetic cycle ends instead of hanging the pump, in
/// `O(N + E)` time over `pending`.
fn close_skip(skip: &mut BTreeSet<String>, pending: &[PendingMeta]) {
    if skip.is_empty() {
        return;
    }
    let mut by_dep: HashMap<(&'static str, &str), Vec<usize>> = HashMap::new();
    let mut blocked: BTreeSet<(&'static str, &str)> = BTreeSet::new();
    let mut queue: VecDeque<(&'static str, &str)> = VecDeque::new();
    for (idx, meta) in pending.iter().enumerate() {
        if skip.contains(&meta.id) {
            if meta.creates
                && let (Some(table), Some(entity)) = (meta.table, meta.entity.as_deref())
                && blocked.insert((table, entity))
            {
                queue.push_back((table, entity));
            }
            continue;
        }
        for dep in &meta.deps {
            if dep.table == "poll" {
                by_dep.entry(("message", dep.id.as_str())).or_default().push(idx);
                by_dep.entry(("post", dep.id.as_str())).or_default().push(idx);
            } else {
                by_dep.entry((dep.table, dep.id.as_str())).or_default().push(idx);
            }
        }
    }
    while let Some((table, entity)) = queue.pop_front() {
        let Some(dependents) = by_dep.get(&(table, entity)) else { continue };
        for &idx in dependents {
            let meta = &pending[idx];
            skip.insert(meta.id.clone());
            if meta.creates
                && let (Some(dep_table), Some(dep_entity)) = (meta.table, meta.entity.as_deref())
                && blocked.insert((dep_table, dep_entity))
            {
                queue.push_back((dep_table, dep_entity));
            }
        }
    }
}

/// Maximum `unknown_parent` retry attempts before moving a held op to *Sync issues* (Opus 3 / Hydrogen 4),
/// for a parent the device has never had ([`ParentState::Unknown`]).
pub const UNKNOWN_PARENT_MAX_RETRIES: u32 = 5;
/// Maximum wall time (ms) an op may stay held on `unknown_parent` before moving to *Sync issues*,
/// for a parent the device has never had ([`ParentState::Unknown`]).
pub const UNKNOWN_PARENT_MAX_HOLD_MS: i64 = 5 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientState {
    Disconnected,
    AwaitWelcome,
    Live,
}

/// Device-side sync state machine. Feed it events; send the frames it returns.
#[derive(Debug)]
pub struct ClientEngine {
    pub device_id: String,
    pub state: ClientState,
    /// batch → (op id, scope) of the ops it carries
    in_flight: HashMap<String, Vec<(String, String)>>,
    next_batch: u64,
    pub last_offset_ms: i64,
    /// Scopes whose digest check failed and are being re-pulled.
    pub repairs: u64,
    pub account_id: Option<String>,
    /// Scopes being re-pulled after a digest mismatch, with the ids the re-pull has delivered so
    /// far: at the next `caught` for the scope, confirmed ops not among them are swept (the
    /// account may no longer see them, e.g. it lost `view` on a channel).
    repairing: HashMap<String, BTreeSet<String>>,
    /// Keep only message-family ops written since this time (SYNC §6.5), `None`: everything.
    /// Takes effect at the next connect.
    pub window: Option<i64>,
    /// Ops the server asked to get again later (slow mode, D-076): op id → device time (ms) it
    /// may be sent again. [`ClientEngine::pump`] skips them until then; `now` is the device
    /// time of the latest event, set by the caller (`Replica::on_frame`, `tick`, `create`).
    pub held: BTreeMap<String, i64>,
    /// First device time (`now`) an op received `unknown_parent`, to bound hold duration.
    unknown_parent_since: BTreeMap<String, i64>,
    /// Number of `unknown_parent` acks received per op id, to bound retry count.
    unknown_parent_retries: BTreeMap<String, u32>,
    pub now: i64,
}

impl ClientEngine {
    pub fn new(device_id: &str) -> Self {
        ClientEngine {
            device_id: device_id.into(),
            state: ClientState::Disconnected,
            in_flight: HashMap::new(),
            next_batch: 0,
            last_offset_ms: 0,
            repairs: 0,
            account_id: None,
            repairing: HashMap::new(),
            window: None,
            held: BTreeMap::new(),
            unknown_parent_since: BTreeMap::new(),
            unknown_parent_retries: BTreeMap::new(),
            now: 0,
        }
    }

    pub fn on_connect(&mut self, store: &mut dyn ClientStore, clock: ClockReading, token: &str) -> Frame {
        self.state = ClientState::AwaitWelcome;
        self.in_flight.clear();
        // what the window left behind goes before the digests are taken
        if let Some(w) = self.window {
            store.trim(w);
        }
        let scopes = store.scopes();
        Frame::Hello {
            device_id: self.device_id.clone(),
            token: token.into(),
            epoch: store.epoch(),
            cursors: crate::sort::map(scopes.iter().map(|s| (s.clone(), store.cursor(s)))),
            view_seq: 0,
            digests: crate::sort::map(scopes.iter().map(|s| (s.clone(), store.digest(s)))),
            clock,
            core: env!("CARGO_PKG_VERSION").into(),
            app: String::new(),
            outbox: store.pending(&BTreeSet::new(), usize::MAX, false).len(),
            window: self.window,
        }
    }

    pub fn on_disconnect(&mut self) {
        self.state = ClientState::Disconnected;
        self.in_flight.clear(); // unacked ops are simply re-sent next time
    }

    /// Push pending ops if there's room in the pipeline.
    pub fn pump(&mut self, store: &dyn ClientStore) -> Vec<Frame> {
        let mut out = Vec::new();
        if self.state != ClientState::Live || self.in_flight.len() >= MAX_IN_FLIGHT {
            return out;
        }
        // held ops whose time has come go out again with the rest
        let now = self.now;
        self.held.retain(|_, until| *until > now);
        // Lazy per-op metadata for held/in-flight transitive skips: only scanned if something waits.
        let mut pending_all: Option<Vec<PendingMeta>> = None;
        // Ops being restored after a server restore go first, in their own batches.
        for restore in [true, false] {
            while self.in_flight.len() < MAX_IN_FLIGHT {
                let mut skip: BTreeSet<String> = crate::sort::set(
                    self.in_flight.values().flatten().map(|(id, _)| id.clone()).chain(self.held.keys().cloned()),
                );
                if !skip.is_empty() {
                    let meta = pending_all.get_or_insert_with(|| {
                        let mut all = store.pending_meta(true);
                        all.extend(store.pending_meta(false));
                        all
                    });
                    close_skip(&mut skip, meta);
                }
                let ops = store.pending(&skip, BATCH_OPS, restore);
                if ops.is_empty() {
                    break;
                }
                self.next_batch += 1;
                let batch = format!("b{}", self.next_batch);
                self.in_flight.insert(batch.clone(), ops.iter().map(|o| (o.id.clone(), o.scope.clone())).collect());
                out.push(Frame::Push { batch, ops, restore });
            }
        }
        out
    }

    /// "Sync everything now" (CLIENTS.md §4.3): ask for every scope from where this device is.
    /// Each answer ends with the server's digest, so a scope that diverged is repaired.
    pub fn recheck(&self, store: &dyn ClientStore) -> Vec<Frame> {
        if self.state != ClientState::Live {
            return Vec::new();
        }
        store.scopes().into_iter().map(|scope| Frame::Pull { after: store.cursor(&scope), scope }).collect()
    }

    /// Scopes being re-pulled after a digest mismatch.
    pub fn repairing(&self) -> Vec<String> {
        let mut v: Vec<String> = self.repairing.keys().cloned().collect();
        crate::sort::ord(&mut v);
        v
    }

    pub fn on_frame(&mut self, store: &mut dyn ClientStore, frame: Frame) -> Vec<Frame> {
        let mut out = Vec::new();
        match frame {
            Frame::Welcome { epoch, account_id, offset_ms, scopes, max_seq, reconcile, .. } => {
                self.last_offset_ms = offset_ms;
                self.account_id = Some(account_id);
                store.set_epoch(&epoch);
                // scopes the account lost while this device was away
                for gone in store.scopes().into_iter().filter(|s| !scopes.contains(s)) {
                    store.forget(&gone);
                }
                self.repairing.clear();
                store.set_scopes(&scopes);
                self.state = ClientState::Live;
                if reconcile {
                    // The server lost ops (restored from a backup). Seqs from the old epoch mean
                    // nothing now — they get reused — so every confirmed op goes back into the
                    // outbox (flagged restore) and is retried like any pending op until the server
                    // has it; the server keeps ones it already has. Then pull from zero.
                    let _ = &max_seq;
                    for s in &scopes {
                        store.demote_for_restore(s);
                        store.reset_scope(s);
                    }
                    out.extend(self.pump(store));
                    for s in &scopes {
                        out.push(Frame::Pull { scope: s.clone(), after: 0 });
                    }
                    return out;
                }
                out.extend(self.pump(store));
            }
            Frame::Ack { batch, results } => {
                let flown = self.in_flight.remove(&batch).unwrap_or_default();
                for r in results {
                    match (r.seq, r.occurred_at, r.error) {
                        (Some(seq), Some(at), None) => {
                            self.held.remove(&r.id);
                            self.unknown_parent_since.remove(&r.id);
                            self.unknown_parent_retries.remove(&r.id);
                            let stamp = Stamp {
                                seq,
                                occurred_at: at,
                                received_at: r.received_at.unwrap_or(at),
                                account_id: r.account_id.or_else(|| self.account_id.clone()).unwrap_or_default(),
                                device_id: r.device_id.unwrap_or_else(|| self.device_id.clone()),
                            };
                            store.ack(&r.id, &stamp)
                        }
                        (_, _, Some(e)) if !e.retry => {
                            self.held.remove(&r.id);
                            self.unknown_parent_since.remove(&r.id);
                            self.unknown_parent_retries.remove(&r.id);
                            store.reject(&r.id, e);
                        }
                        (_, _, Some(mut e)) if e.code == "unknown_parent" => {
                            let expired = match store.parent_state(&r.id) {
                                ParentState::Rejected | ParentState::Confirmed => true,
                                // the device's own parent is still on its way: wait for it, uncapped
                                ParentState::Pending => {
                                    self.unknown_parent_since.remove(&r.id);
                                    self.unknown_parent_retries.remove(&r.id);
                                    false
                                }
                                ParentState::Unknown => {
                                    let first = *self.unknown_parent_since.entry(r.id.clone()).or_insert(self.now);
                                    let attempts = self
                                        .unknown_parent_retries
                                        .entry(r.id.clone())
                                        .and_modify(|n| *n += 1)
                                        .or_insert(1);
                                    *attempts >= UNKNOWN_PARENT_MAX_RETRIES
                                        || self.now.saturating_sub(first) >= UNKNOWN_PARENT_MAX_HOLD_MS
                                }
                            };
                            if expired {
                                self.held.remove(&r.id);
                                self.unknown_parent_since.remove(&r.id);
                                self.unknown_parent_retries.remove(&r.id);
                                e.retry = false;
                                e.retry_after_ms = None;
                                store.reject(&r.id, e);
                            } else if let Some(ms) = e.retry_after_ms {
                                self.held.insert(r.id.clone(), self.now.saturating_add(ms));
                            }
                        }
                        (_, _, Some(AckError { retry_after_ms: Some(ms), .. })) => {
                            self.held.insert(r.id.clone(), self.now.saturating_add(ms));
                        }
                        _ => {} // retryable: stays pending
                    }
                }
                // a scope that went away while the batch was in flight: the server acks ops it
                // already has by id (a restore push of a copy), but the device no longer reads it
                let held: BTreeSet<String> = crate::sort::set(store.scopes());
                let gone: BTreeSet<&String> =
                    crate::sort::set(flown.iter().map(|(_, s)| s).filter(|s| !held.contains(*s)));
                for scope in gone {
                    store.forget(scope);
                }
                // one written long ago (offline) and only now confirmed: outside the window
                if let Some(w) = self.window {
                    let ids: Vec<String> = flown.iter().map(|(id, _)| id.clone()).collect();
                    store.trim_ids(w, &ids);
                }
                out.extend(self.pump(store));
            }
            Frame::Ops { scope, ops, to } => {
                let repair = self.repairing.get_mut(&scope);
                if let Some(seen) = repair {
                    seen.extend(ops.iter().map(|o| o.id.clone()));
                }
                for o in ops.into_iter().filter(|o| !outside_window(o, self.window)) {
                    store.put_remote(o);
                }
                if to > store.cursor(&scope) {
                    store.set_cursor(&scope, to);
                }
            }
            Frame::Caught { scope, to, digest } => {
                if to > store.cursor(&scope) {
                    store.set_cursor(&scope, to);
                }
                if let Some(seen) = self.repairing.remove(&scope) {
                    // a re-pull ended: what it didn't deliver, the account no longer sees. If the
                    // digests still differ, stop here rather than loop; the next catch-up retries.
                    store.evict(&scope, &seen);
                } else if store.digest(&scope) != digest {
                    // Something diverged: re-pull the whole scope. Ops are idempotent.
                    self.repairs += 1;
                    store.reset_scope(&scope);
                    self.repairing.insert(scope.clone(), BTreeSet::new());
                    out.push(Frame::Pull { scope, after: 0 });
                }
            }
            Frame::Scope { add, remove } => {
                let mut s: BTreeSet<String> = crate::sort::set(store.scopes());
                for r in &remove {
                    s.remove(r);
                    self.repairing.remove(r);
                    store.forget(r);
                }
                for a in &add {
                    s.insert(a.clone());
                    out.push(Frame::Pull { scope: a.clone(), after: store.cursor(a) });
                }
                store.set_scopes(&s.into_iter().collect::<Vec<_>>());
            }
            Frame::Pong { .. } | Frame::Error { .. } => {}
            _ => {}
        }
        out
    }
}

/// In-memory client store: the simulator's store, and the replica the apps keep in memory while
/// persisting changes write-behind (see [`crate::replica`]).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MemStore {
    pub epoch: Option<String>,
    pub cursors: BTreeMap<String, i64>,
    pub scopes: Vec<String>,
    /// All ops this device knows, by id. Pending ones have `seq == None`.
    #[serde(skip)]
    pub ops: BTreeMap<String, Op>,
    /// Creation order of local ops not yet confirmed (compacted by [`MemStore::compact`]).
    pub local_order: Vec<String>,
    pub rejected: BTreeMap<String, AckError>,
    /// Ops being restored to a restored server (demoted from confirmed).
    pub restoring: Vec<String>,
    /// Op ids changed since the last [`MemStore::take_dirty`].
    #[serde(skip)]
    pub dirty: BTreeSet<String>,
    /// Cursors/epoch/scopes/queues changed since the last take.
    #[serde(skip)]
    pub meta_dirty: bool,
    /// Op ids whose visible copy may have changed since the projector last looked
    /// ([`MemStore::take_touched`]); every op mutation below records here.
    #[serde(skip)]
    pub touched: BTreeSet<String>,
    /// Op ids evicted since the last [`MemStore::take_dirty`] (to delete from storage).
    #[serde(skip)]
    pub removed: BTreeSet<String>,
    /// Entities whose rejected creating op was dismissed from *Sync issues*, keyed by
    /// `(table, entity_id)`, so sibling ops (`message.edit`, `poll.vote`, …) still know their
    /// parent was rejected even after dismissal without colliding across tables.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty", deserialize_with = "de_dismissed_parents")]
    pub(crate) dismissed_parents: BTreeSet<(String, String)>,
}

fn de_dismissed_parents<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeSet<(String, String)>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Entry {
        Pair(String, String),
        Legacy(String),
    }
    let entries = Vec::<Entry>::deserialize(deserializer)?;
    Ok(entries
        .into_iter()
        .filter_map(|e| match e {
            Entry::Pair(table, id) if !table.is_empty() && !id.is_empty() => Some((table, id)),
            Entry::Pair(..) => None,
            Entry::Legacy(id) if !id.is_empty() => Some(("*".to_string(), id)),
            Entry::Legacy(_) => None,
        })
        .collect())
}

impl MemStore {
    pub fn add_local(&mut self, op: Op) {
        self.touched.insert(op.id.clone());
        self.local_order.push(op.id.clone());
        self.dirty.insert(op.id.clone());
        self.meta_dirty = true;
        self.ops.insert(op.id.clone(), op);
    }

    /// Drop confirmed ids from the local order queue.
    pub fn compact(&mut self) {
        let ops = &self.ops;
        let before = self.local_order.len();
        self.local_order.retain(|id| ops.get(id).is_some_and(|o| o.seq.is_none()));
        if self.local_order.len() != before {
            self.meta_dirty = true;
        }
    }

    /// Op ids that may look different to the projection since the last call.
    pub fn take_touched(&mut self) -> BTreeSet<String> {
        std::mem::take(&mut self.touched)
    }

    /// Changed ops (current versions) and whether the meta changed, clearing the flags.
    pub fn take_dirty(&mut self) -> (Vec<Op>, bool) {
        let ids = std::mem::take(&mut self.dirty);
        let meta = std::mem::replace(&mut self.meta_dirty, false);
        (ids.iter().filter_map(|id| self.ops.get(id).cloned()).collect(), meta)
    }

    /// Confirmed ops for projection/comparison.
    pub fn confirmed(&self) -> impl Iterator<Item = &Op> {
        self.ops.values().filter(|o| o.seq.is_some())
    }

    /// What the UI would project: confirmed + pending, minus rejected.
    pub fn visible(&self) -> impl Iterator<Item = &Op> {
        self.ops.values().filter(|o| !self.rejected.contains_key(&o.id))
    }

    fn pending_ops(&self, restore: bool) -> impl Iterator<Item = &Op> {
        let order = if restore { &self.restoring } else { &self.local_order };
        order
            .iter()
            .filter(|id| !self.rejected.contains_key(*id))
            .filter(move |id| restore || !self.restoring.contains(id))
            .filter_map(|id| self.ops.get(id))
            .filter(|o| o.seq.is_none())
    }
}

impl ClientStore for MemStore {
    fn epoch(&self) -> Option<String> {
        self.epoch.clone()
    }
    fn set_epoch(&mut self, epoch: &str) {
        self.epoch = Some(epoch.into());
        self.meta_dirty = true;
    }
    fn cursor(&self, scope: &str) -> i64 {
        *self.cursors.get(scope).unwrap_or(&0)
    }
    fn set_cursor(&mut self, scope: &str, seq: i64) {
        self.cursors.insert(scope.into(), seq);
        self.meta_dirty = true;
    }
    fn scopes(&self) -> Vec<String> {
        self.scopes.clone()
    }
    fn set_scopes(&mut self, scopes: &[String]) {
        self.scopes = scopes.to_vec();
        self.meta_dirty = true;
    }
    fn put_remote(&mut self, op: Op) {
        if self.rejected.remove(&op.id).is_some() || self.restoring.contains(&op.id) {
            self.restoring.retain(|id| *id != op.id);
            self.meta_dirty = true;
        }
        self.dirty.insert(op.id.clone());
        self.touched.insert(op.id.clone());
        self.ops.insert(op.id.clone(), op);
    }
    fn ack(&mut self, id: &str, stamp: &Stamp) {
        if let Some(o) = self.ops.get_mut(id) {
            stamp.apply(o);
            self.dirty.insert(id.into());
            self.touched.insert(id.into());
        }
        if self.restoring.iter().any(|x| x == id) {
            self.restoring.retain(|x| x != id);
            self.meta_dirty = true;
        }
    }
    fn reject(&mut self, id: &str, error: AckError) {
        if self.ops.get(id).is_some_and(|o| o.seq.is_none()) {
            self.rejected.insert(id.into(), error);
            self.touched.insert(id.into());
            self.meta_dirty = true;
        }
    }
    fn pending(&self, skip: &BTreeSet<String>, limit: usize, restore: bool) -> Vec<Op> {
        self.pending_ops(restore).filter(|o| !skip.contains(&o.id)).take(limit).cloned().collect()
    }
    fn pending_meta(&self, restore: bool) -> Vec<PendingMeta> {
        self.pending_ops(restore).map(PendingMeta::from_op).collect()
    }
    fn demote_for_restore(&mut self, scope: &str) {
        let mut ids: Vec<(i64, String)> = self
            .ops
            .values()
            .filter(|o| o.scope == scope && o.seq.is_some())
            .map(|o| (o.seq.unwrap_or(0), o.id.clone()))
            .collect();
        crate::sort::ord(&mut ids);
        for (_, id) in ids {
            if let Some(o) = self.ops.get_mut(&id) {
                o.seq = None;
            }
            self.dirty.insert(id.clone());
            self.touched.insert(id.clone());
            self.restoring.push(id);
        }
        self.meta_dirty = true;
    }
    fn digest(&self, scope: &str) -> Digest {
        Digest::of(self.ops.values().filter(|o| o.scope == scope && o.seq.is_some()).map(|o| o.id.as_str()))
    }
    fn reset_scope(&mut self, scope: &str) {
        self.cursors.insert(scope.into(), 0);
        self.meta_dirty = true;
    }
    fn trim(&mut self, window: i64) {
        let gone: Vec<String> = self
            .ops
            .values()
            .filter(|o| o.seq.is_some() && outside_window(o, Some(window)) && !self.restoring.contains(&o.id))
            .map(|o| o.id.clone())
            .collect();
        for id in gone {
            self.ops.remove(&id);
            self.dirty.remove(&id);
            self.touched.insert(id.clone());
            self.removed.insert(id);
        }
    }
    fn trim_ids(&mut self, window: i64, ids: &[String]) {
        for id in ids {
            let out = self
                .ops
                .get(id)
                .is_some_and(|o| o.seq.is_some() && outside_window(o, Some(window)) && !self.restoring.contains(id));
            if out {
                self.ops.remove(id);
                self.dirty.remove(id);
                self.touched.insert(id.clone());
                self.removed.insert(id.clone());
            }
        }
    }
    fn forget(&mut self, scope: &str) {
        self.evict(scope, &BTreeSet::new());
        let restoring: Vec<String> =
            self.restoring.iter().filter(|id| self.ops.get(*id).is_some_and(|o| o.scope == scope)).cloned().collect();
        if restoring.is_empty() {
            return;
        }
        self.restoring.retain(|id| !restoring.contains(id));
        self.meta_dirty = true;
        for id in restoring {
            self.ops.remove(&id);
            self.dirty.remove(&id);
            self.touched.insert(id.clone());
            self.removed.insert(id);
        }
    }
    fn evict(&mut self, scope: &str, keep: &BTreeSet<String>) {
        let gone: Vec<String> = self
            .ops
            .values()
            .filter(|o| o.scope == scope && o.seq.is_some() && !keep.contains(&o.id) && !self.restoring.contains(&o.id))
            .map(|o| o.id.clone())
            .collect();
        for id in gone {
            self.ops.remove(&id);
            self.dirty.remove(&id);
            self.touched.insert(id.clone());
            self.removed.insert(id);
        }
    }
    fn parent_state(&self, id: &str) -> ParentState {
        let Some(op) = self.ops.get(id) else { return ParentState::Unknown };
        // `Rejected > Pending > Unknown > Confirmed` over every dependency (ACCESS §3.1).
        let dependencies = deps(op);
        if dependencies.is_empty() {
            return ParentState::Unknown;
        }
        let mut state = ParentState::Confirmed;
        for dep in &dependencies {
            state = strictest(state, self.dep_state(dep, id));
            if state == ParentState::Rejected {
                break;
            }
        }
        state
    }
}

/// The worse of two [`ParentState`]s: `Rejected > Pending > Unknown > Confirmed`.
fn strictest(a: ParentState, b: ParentState) -> ParentState {
    match (a, b) {
        (ParentState::Rejected, _) | (_, ParentState::Rejected) => ParentState::Rejected,
        (ParentState::Pending, _) | (_, ParentState::Pending) => ParentState::Pending,
        (ParentState::Unknown, _) | (_, ParentState::Unknown) => ParentState::Unknown,
        (ParentState::Confirmed, ParentState::Confirmed) => ParentState::Confirmed,
    }
}

impl MemStore {
    /// What this device knows about `dep_id` within one projection `table`, ignoring `skip_op_id`.
    /// Within one `(table, id)`, an already-confirmed non-restoring creating op wins over a
    /// rejected duplicate create (e.g., two-device `channel.create` race).
    fn table_dep_state(&self, table: &str, dep_id: &str, skip_op_id: &str) -> ParentState {
        let mut confirmed = false;
        let mut rejected = self.dismissed_parents.contains(&(table.to_string(), dep_id.to_string()))
            || self.dismissed_parents.contains(&("*".to_string(), dep_id.to_string()));
        let mut pending = false;
        for o in self.ops.values().filter(|o| {
            o.id != skip_op_id
                && o.entity() == Some(dep_id)
                && op::creates(o)
                && op::spec(&o.kind).is_some_and(|s| s.table == table)
        }) {
            if o.seq.is_some() && !self.restoring.contains(&o.id) {
                confirmed = true;
                break;
            }
            if self.rejected.contains_key(&o.id) {
                rejected = true;
            } else {
                // a copy being restored to a restored server is on its way again, like a new one
                pending = true;
            }
        }
        if confirmed {
            ParentState::Confirmed
        } else if rejected {
            ParentState::Rejected
        } else if pending {
            ParentState::Pending
        } else {
            ParentState::Unknown
        }
    }

    /// What this device knows about one dependency `dep` of op `id`: the strictest known state
    /// among matching `(table, id)` creating ops, and [`ParentState::Unknown`] when it holds none.
    fn dep_state(&self, dep: &Dep, id: &str) -> ParentState {
        let tables: &[&str] = if dep.table == "poll" { &["message", "post"] } else { &[dep.table] };
        let mut best: Option<ParentState> = None;
        for table in tables {
            let s = self.table_dep_state(table, &dep.id, id);
            if s == ParentState::Unknown {
                continue;
            }
            best = Some(match best {
                None => s,
                Some(prev) => strictest(prev, s),
            });
        }
        best.unwrap_or(ParentState::Unknown)
    }
}

// ─── reference server ────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
struct Conn {
    account: String,
    sample: ClockSample,
    /// Scopes the connection receives live ops for.
    scopes: BTreeSet<String>,
    /// Its window (SYNC §6.5), from its hello.
    window: Option<i64>,
}

/// In-memory reference server.
#[derive(Clone, Debug)]
pub struct MemServer {
    pub instance: String,
    pub epoch: u64,
    /// The op log; `log[i].seq == i + 1`.
    pub log: Vec<Op>,
    by_id: HashMap<String, usize>,
    /// account → scopes it may read/write
    pub access: BTreeMap<String, BTreeSet<String>>,
    /// device → account
    pub devices: BTreeMap<String, String>,
    conns: BTreeMap<String, Conn>,
    pub rejected: Vec<(String, OpError)>,
    /// After a restore, devices may re-push ops with their original stamps (SYNC.md §7.3).
    /// Closed by an admin once every device has reconciled.
    pub restore_open: bool,
}

impl MemServer {
    pub fn new(instance: &str) -> Self {
        MemServer {
            instance: instance.into(),
            epoch: 1,
            log: Vec::new(),
            by_id: HashMap::new(),
            access: BTreeMap::new(),
            devices: BTreeMap::new(),
            conns: BTreeMap::new(),
            rejected: Vec::new(),
            restore_open: false,
        }
    }

    pub fn epoch_str(&self) -> String {
        format!("{}:{}", self.instance, self.epoch)
    }

    pub fn grant(&mut self, account: &str, scope: &str) {
        self.access.entry(account.into()).or_default().insert(scope.into());
    }

    /// Give or take away an account's scope while it may be connected (joining or leaving a
    /// space, a guest gaining or losing a channel): its connected devices get a `scope` frame,
    /// like the server's fan-out sends one (SYNC.md §4.2, §6.5).
    pub fn set_access(&mut self, account: &str, scope: &str, on: bool) -> Vec<(String, Frame)> {
        let set = self.access.entry(account.into()).or_default();
        let changed = if on { set.insert(scope.into()) } else { set.remove(scope) };
        let mut out = Vec::new();
        if !changed {
            return out;
        }
        for (device, c) in self.conns.iter_mut().filter(|(_, c)| c.account == account) {
            let (add, remove) = if on {
                c.scopes.insert(scope.into());
                (vec![scope.to_string()], vec![])
            } else {
                c.scopes.remove(scope);
                (vec![], vec![scope.to_string()])
            };
            out.push((device.clone(), Frame::Scope { add, remove }));
        }
        out
    }

    fn scope_ops(&self, scope: &str, after: i64) -> impl Iterator<Item = &Op> {
        self.log.iter().filter(move |o| o.scope == scope && o.seq.unwrap_or(0) > after)
    }

    pub fn max_seq(&self, scope: &str) -> i64 {
        self.log.iter().rev().find(|o| o.scope == scope).and_then(|o| o.seq).unwrap_or(0)
    }

    pub fn digest(&self, scope: &str) -> Digest {
        self.digest_in(scope, None)
    }

    /// The digest a windowed device holds (SYNC §6.5).
    pub fn digest_in(&self, scope: &str, window: Option<i64>) -> Digest {
        Digest::of(self.scope_ops(scope, 0).filter(|o| !outside_window(o, window)).map(|o| o.id.as_str()))
    }

    pub fn disconnect(&mut self, device: &str) {
        self.conns.remove(device);
    }

    pub fn disconnect_all(&mut self) {
        self.conns.clear();
    }

    /// Simulate restoring a backup taken when the log had `keep` ops: later ops are gone and the
    /// epoch changes (SYNC.md §7.3).
    pub fn restore(&mut self, keep: usize) {
        self.log.truncate(keep);
        self.by_id = self.log.iter().enumerate().map(|(i, o)| (o.id.clone(), i)).collect();
        self.epoch += 1;
        self.restore_open = true;
        self.conns.clear();
    }

    fn catch_up(&self, scope: &str, after: i64, window: Option<i64>) -> Vec<Frame> {
        let ops: Vec<Op> = self.scope_ops(scope, after).filter(|o| !outside_window(o, window)).cloned().collect();
        let to = self.max_seq(scope);
        let mut out: Vec<Frame> = ops
            .chunks(PAGE_OPS)
            .map(|c| Frame::Ops {
                scope: scope.into(),
                ops: c.to_vec(),
                to: c.last().and_then(|o| o.seq).unwrap_or(to),
            })
            .collect();
        out.push(Frame::Caught { scope: scope.into(), to, digest: self.digest_in(scope, window) });
        out
    }

    /// Accept one op from a device. Idempotent by id.
    ///
    /// `restore` marks a reconcile re-push (SYNC.md §7.3): the op was already accepted in an
    /// earlier epoch, so its original author and times are kept and only `seq` is new.
    fn accept(&mut self, device: &str, mut o: Op, now: i64, restore: bool) -> (AckResult, Option<Op>) {
        let conn = self.conns.get(device).cloned();
        let Some(conn) = conn else {
            return (AckResult::err(o.id, "unauthenticated", "no session".into(), true), None);
        };
        if let Some(&i) = self.by_id.get(&o.id) {
            return (AckResult::ok(&self.log[i]), None);
        }
        if let Err(e) = op::validate_new(&o) {
            self.rejected.push((o.id.clone(), e.clone()));
            return (AckResult::err(o.id, e.code(), e.to_string(), false), None);
        }
        let can = |acct: &str| self.access.get(acct).is_some_and(|s| s.contains(&o.scope));
        let preserved = restore && o.account_id.is_some() && o.occurred_at.is_some();
        // Authorship: a fresh op is the pusher's; a restored op keeps its author, who must
        // still have access, and the pusher must be able to read the scope too.
        let author = if preserved { o.account_id.clone().unwrap_or_default() } else { conn.account.clone() };
        let allowed = Scope::parse(&o.scope).is_some() && can(&author) && can(&conn.account);
        if !allowed {
            let e = OpError::BadScope(format!("{} not writable", o.scope));
            self.rejected.push((o.id.clone(), e.clone()));
            return (AckResult::err(o.id, "forbidden", e.to_string(), false), None);
        }
        if !preserved
            && o.kind.ends_with(".restore")
            && !crate::restore::allowed(&o.kind, &o.scope, o.entity().unwrap_or_default(), &author, self.log.iter())
        {
            return (
                AckResult::err(
                    o.id,
                    "forbidden",
                    "only the creator or deleting account may restore this item".into(),
                    false,
                ),
                None,
            );
        }
        o.seq = Some(self.log.len() as i64 + 1);
        if !preserved {
            let t = time::OpTime {
                device_at: o.device_at,
                mono: o.mono,
                boot_id: o.boot_id.clone(),
                time_source: o.time_source,
            };
            o.occurred_at = Some(time::correct(&t, &conn.sample, now).occurred_at);
            o.account_id = Some(conn.account.clone());
            o.device_id = Some(device.into());
            o.received_at = Some(now);
        }
        self.by_id.insert(o.id.clone(), self.log.len());
        self.log.push(o.clone());
        (AckResult::ok(&o), Some(o))
    }

    /// Handle a frame from `device`. Returns frames to deliver: `(device, frame)`.
    pub fn on_frame(&mut self, device: &str, frame: Frame, now: i64) -> Vec<(String, Frame)> {
        let mut out = Vec::new();
        match frame {
            Frame::Hello { epoch, cursors, clock, window, .. } => {
                let Some(account) = self.devices.get(device).cloned() else {
                    out.push((
                        device.into(),
                        Frame::Error { code: "unauthenticated".into(), message: "unknown device".into() },
                    ));
                    return out;
                };
                let scopes: Vec<String> =
                    self.access.get(&account).map(|s| s.iter().cloned().collect()).unwrap_or_default();
                let offset = now - clock.wall;
                let sample = ClockSample {
                    server_time: now,
                    mono: clock.mono,
                    boot_id: clock.boot_id.clone(),
                    offset_ms: offset,
                };
                let max_seq: BTreeMap<String, i64> = scopes.iter().map(|s| (s.clone(), self.max_seq(s))).collect();
                let reconcile = epoch.as_ref().is_some_and(|e| *e != self.epoch_str())
                    || cursors.iter().any(|(s, c)| *c > *max_seq.get(s).unwrap_or(&0));
                self.conns
                    .insert(device.into(), Conn { account, sample, scopes: scopes.iter().cloned().collect(), window });
                out.push((
                    device.into(),
                    Frame::Welcome {
                        server_time: now,
                        epoch: self.epoch_str(),
                        account_id: self.devices.get(device).cloned().unwrap_or_default(),
                        offset_ms: offset,
                        scopes: scopes.clone(),
                        max_seq,
                        reconcile,
                        core_min: "0.1.0".into(),
                    },
                ));
                if !reconcile {
                    for s in &scopes {
                        let after = *cursors.get(s).unwrap_or(&0);
                        out.extend(self.catch_up(s, after, window).into_iter().map(|f| (device.to_string(), f)));
                    }
                }
            }
            Frame::Push { batch, ops, restore } => {
                let restore = restore && self.restore_open;
                if !self.conns.contains_key(device) {
                    return out;
                }
                let mut results = Vec::new();
                let mut fresh: Vec<Op> = Vec::new();
                for o in ops {
                    let (r, new) = self.accept(device, o, now, restore);
                    results.push(r);
                    fresh.extend(new);
                }
                out.push((device.into(), Frame::Ack { batch, results }));
                // fan out to every other connected device that reads the scope
                for o in fresh {
                    for (d, c) in &self.conns {
                        if d != device && c.scopes.contains(&o.scope) && !outside_window(&o, c.window) {
                            let seq = o.seq.unwrap_or(0);
                            out.push((d.clone(), Frame::Ops { scope: o.scope.clone(), ops: vec![o.clone()], to: seq }));
                        }
                    }
                }
            }
            Frame::Pull { scope, after } => {
                if let Some(c) = self.conns.get(device).filter(|c| c.scopes.contains(&scope)) {
                    let window = c.window;
                    out.extend(self.catch_up(&scope, after, window).into_iter().map(|f| (device.to_string(), f)));
                }
            }
            Frame::Ping { .. } => out.push((device.into(), Frame::Pong { server_time: now })),
            _ => {}
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_is_order_independent_and_serializes() {
        let a = Digest::of(["x", "y", "z"]);
        let b = Digest::of(["z", "x", "y"]);
        assert_eq!(a, b);
        assert_ne!(a, Digest::of(["x", "y"]));
        let j = serde_json::to_string(&a).unwrap();
        assert_eq!(serde_json::from_str::<Digest>(&j).unwrap(), a);
    }

    fn confirmed(n: i64, scope: &str) -> Op {
        Op {
            id: crate::id::new_id(n as u64, [n as u8; 10]),
            kind: "message.send".into(),
            v: 1,
            scope: scope.into(),
            entity_id: None,
            hlc: crate::hlc::Hlc::new(n as u64, 0, 1),
            device_at: n,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: time::TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload: serde_json::json!({}),
            seq: Some(n),
            account_id: Some("a".into()),
            device_id: Some("d".into()),
            occurred_at: Some(n),
            received_at: Some(n),
        }
    }

    /// Losing sight of ops (a channel's `view` taken away, SYNC.md §4.2): the mismatch starts a
    /// re-pull, and what the re-pull doesn't deliver is swept, once — never a pull loop.
    #[test]
    fn a_repair_sweeps_what_the_account_no_longer_sees() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = ClientEngine::new("d");
        let ops: Vec<Op> = (1..=3).map(|n| confirmed(n, scope)).collect();
        for o in &ops {
            store.put_remote(o.clone());
        }
        let kept = Digest::of([ops[0].id.as_str(), ops[2].id.as_str()]);
        let caught = |d: Digest| Frame::Caught { scope: scope.into(), to: 3, digest: d };
        let out = engine.on_frame(&mut store, caught(kept));
        assert!(matches!(&out[..], [Frame::Pull { after: 0, .. }]), "a mismatch re-pulls");
        let redelivered = Frame::Ops { scope: scope.into(), ops: vec![ops[0].clone(), ops[2].clone()], to: 3 };
        assert!(engine.on_frame(&mut store, redelivered).is_empty());
        assert!(engine.on_frame(&mut store, caught(kept)).is_empty());
        assert_eq!(store.digest(scope), kept, "swept down to what the server sends");
        assert!(!store.ops.contains_key(&ops[1].id));
        assert_eq!(store.removed, BTreeSet::from([ops[1].id.clone()]), "and told to storage");
        // a digest that still differs after a sweep ends the repair instead of looping
        let out = engine.on_frame(&mut store, caught(Digest::of(["other"])));
        assert_eq!(out.len(), 1, "one new repair");
        assert!(engine.on_frame(&mut store, caught(Digest::of(["other"]))).is_empty(), "and it ends");
        assert_eq!(engine.repairs, 2);
    }

    #[test]
    fn a_removed_scope_is_evicted_but_pending_ops_stay() {
        let mut store = MemStore::default();
        let mut engine = ClientEngine::new("d");
        store.put_remote(confirmed(1, "space:s"));
        store.put_remote(confirmed(2, "space:t"));
        let mut pending = confirmed(3, "space:s");
        pending.seq = None;
        store.add_local(pending.clone());
        store.set_scopes(&["space:s".into(), "space:t".into()]);
        engine.on_frame(&mut store, Frame::Scope { add: vec![], remove: vec!["space:s".into()] });
        assert_eq!(
            store.ops.keys().cloned().collect::<BTreeSet<_>>(),
            BTreeSet::from([confirmed(2, "").id, pending.id])
        );
    }

    /// After a restore, copies of other accounts' ops are pushed back (restoring). If the
    /// scope goes away meanwhile, they go with it, and an ack still in flight for one (the
    /// server acks an op it already has by id) doesn't bring it back as confirmed.
    #[test]
    fn a_lost_scope_takes_its_restoring_copies_along() {
        let mut store = MemStore::default();
        let mut engine = ClientEngine::new("d");
        let scopes = vec!["space:s".to_string(), "space:t".to_string()];
        store.set_scopes(&scopes);
        for n in 1..=3 {
            store.put_remote(confirmed(n, if n == 3 { "space:t" } else { "space:s" }));
        }
        // and one of its own, sent before but never acked (the server has it)
        let mut own = confirmed(4, "space:s");
        own.seq = None;
        store.add_local(own.clone());
        let welcome = |reconcile| Frame::Welcome {
            server_time: 0,
            epoch: "e2".into(),
            account_id: "a".into(),
            offset_ms: 0,
            scopes: scopes.clone(),
            max_seq: BTreeMap::new(),
            reconcile,
            core_min: String::new(),
        };
        let out = engine.on_frame(&mut store, welcome(true));
        let pushed: Vec<(String, Vec<Op>)> = out
            .into_iter()
            .filter_map(|f| match f {
                Frame::Push { batch, ops, .. } => Some((batch, ops)),
                _ => None,
            })
            .collect();
        assert_eq!(pushed.iter().map(|(_, ops)| ops.len()).sum::<usize>(), 4, "all go back, and the unsent one");
        engine.on_frame(&mut store, Frame::Scope { add: vec![], remove: vec!["space:s".into()] });
        assert_eq!(store.restoring, vec![confirmed(3, "").id], "space:s's copies are gone");
        assert!(store.ops.contains_key(&own.id), "its own unsent op stays, to be refused with a reason");
        // the server had them and acks them all
        for (batch, ops) in pushed {
            let results = ops
                .iter()
                .map(|o| AckResult { seq: Some(o.seq.unwrap_or(0) + 10), ..AckResult::ok(&confirmed(1, "")) })
                .zip(&ops)
                .map(|(r, o)| AckResult { id: o.id.clone(), ..r })
                .collect();
            engine.on_frame(&mut store, Frame::Ack { batch, results });
        }
        let held: Vec<&str> = store.confirmed().map(|o| o.scope.as_str()).collect();
        assert_eq!(held, vec!["space:t"], "nothing of space:s is confirmed again");
        assert!(store.pending(&BTreeSet::new(), usize::MAX, false).is_empty());
    }

    /// SYNC §6.5: turning a window on drops, at the next connect, the confirmed message-family
    /// ops that arrived before it (reported as removed), keeps everything else, and says so in
    /// the hello so the server leaves them out too.
    #[test]
    fn a_window_trims_at_connect() {
        let mut store = MemStore::default();
        let mut old = confirmed(1, "space:s");
        old.received_at = Some(100);
        let mut new = confirmed(2, "space:s");
        new.received_at = Some(300);
        let mut channel = confirmed(3, "space:s");
        channel.kind = "channel.create".into();
        channel.received_at = Some(50);
        let mut pending = confirmed(4, "space:s");
        pending.seq = None;
        pending.received_at = Some(10);
        for o in [&old, &new, &channel] {
            store.put_remote((*o).clone());
        }
        store.add_local(pending.clone());
        let mut engine = ClientEngine::new("d");
        engine.window = Some(200);
        let hello = engine.on_connect(&mut store, ClockReading { wall: 0, mono: None, boot_id: None }, "t");
        assert!(matches!(hello, Frame::Hello { window: Some(200), .. }));
        let kept: BTreeSet<String> = store.ops.keys().cloned().collect();
        assert_eq!(kept, BTreeSet::from([new.id, channel.id, pending.id]));
        assert_eq!(store.removed, BTreeSet::from([old.id]));
    }

    #[test]
    fn recheck_asks_for_every_scope_from_its_cursor_once_live() {
        let mut store = MemStore::default();
        let mut engine = ClientEngine::new("d");
        assert!(engine.recheck(&store).is_empty(), "not before the server answers");
        let scopes = vec!["account:a".to_string(), "space:s".to_string()];
        let welcome = Frame::Welcome {
            server_time: 0,
            epoch: "1".into(),
            account_id: "a".into(),
            offset_ms: 0,
            scopes: scopes.clone(),
            max_seq: BTreeMap::new(),
            reconcile: false,
            core_min: String::new(),
        };
        engine.on_frame(&mut store, welcome);
        store.set_cursor("space:s", 7);
        let frames = engine.recheck(&store);
        assert_eq!(
            frames,
            vec![
                Frame::Pull { scope: "account:a".into(), after: 0 },
                Frame::Pull { scope: "space:s".into(), after: 7 }
            ]
        );
        assert!(engine.repairing().is_empty());
    }

    #[test]
    fn frames_are_tagged() {
        let f = Frame::Pull { scope: "space:x".into(), after: 3 };
        assert_eq!(serde_json::to_string(&f).unwrap(), r#"{"t":"pull","scope":"space:x","after":3}"#);
    }

    #[test]
    fn unknown_parent_stops_retrying_once_creating_op_was_rejected() {
        let mut store = MemStore::default();
        let mut engine = ClientEngine::new("d");
        engine.on_frame(
            &mut store,
            Frame::Welcome {
                server_time: 0,
                epoch: "1".into(),
                account_id: "a".into(),
                offset_ms: 0,
                scopes: vec!["space:s".into()],
                max_seq: BTreeMap::new(),
                reconcile: false,
                core_min: String::new(),
            },
        );
        let entity = crate::id::new_id(10, [9; 10]);
        let mut send = confirmed(1, "space:s");
        send.seq = None;
        send.kind = "message.send".into();
        send.entity_id = Some(entity.clone());
        let mut edit = confirmed(2, "space:s");
        edit.seq = None;
        edit.kind = "message.edit".into();
        edit.entity_id = Some(entity.clone());
        let mut orphan_edit = confirmed(3, "space:s");
        orphan_edit.seq = None;
        orphan_edit.kind = "message.edit".into();
        orphan_edit.entity_id = Some(crate::id::new_id(11, [8; 10]));

        store.add_local(send.clone());
        store.add_local(edit.clone());
        store.add_local(orphan_edit.clone());
        let _ = engine.pump(&store);

        // `send` is permanently rejected, `edit` (same entity) and `orphan_edit` (late parent) get `unknown_parent`.
        engine.on_frame(
            &mut store,
            Frame::Ack {
                batch: "b1".into(),
                results: vec![
                    AckResult::err(send.id.clone(), "chat_read_only", "This channel was archived".into(), false),
                    AckResult::later(edit.id.clone(), "unknown_parent", "that message isn't here yet".into(), 30_000),
                    AckResult::later(
                        orphan_edit.id.clone(),
                        "unknown_parent",
                        "that message isn't here yet".into(),
                        30_000,
                    ),
                ],
            },
        );
        assert!(store.rejected.contains_key(&send.id));
        assert!(
            store.rejected.contains_key(&edit.id),
            "edit whose local message.send was rejected must move to rejected, not retry forever"
        );
        assert!(!engine.held.contains_key(&edit.id));
        assert!(
            !store.rejected.contains_key(&orphan_edit.id) && engine.held.contains_key(&orphan_edit.id),
            "edit whose parent may still arrive stays held for retry"
        );
    }

    fn live_engine(store: &mut MemStore) -> ClientEngine {
        let mut engine = ClientEngine::new("d");
        engine.on_frame(
            store,
            Frame::Welcome {
                server_time: 0,
                epoch: "1".into(),
                account_id: "a".into(),
                offset_ms: 0,
                scopes: vec!["space:s".into()],
                max_seq: BTreeMap::new(),
                reconcile: false,
                core_min: String::new(),
            },
        );
        engine
    }

    fn batch_of(frames: &[Frame]) -> Option<(String, Vec<String>)> {
        frames.iter().find_map(|f| match f {
            Frame::Push { batch, ops, .. } => Some((batch.clone(), ops.iter().map(|o| o.id.clone()).collect())),
            _ => None,
        })
    }

    fn accepted(o: &Op, seq: i64) -> AckResult {
        AckResult { seq: Some(seq), occurred_at: Some(o.device_at), received_at: Some(o.device_at), ..AckResult::ok(o) }
    }

    /// D3 r9 item 3: an edit of the device's own message, which slow mode (D-076) holds for ten
    /// minutes, waits for it without a time or attempt cap, and goes out once the send is accepted.
    #[test]
    fn an_edit_behind_a_slow_mode_send_is_not_rejected() {
        let mut store = MemStore::default();
        let mut engine = live_engine(&mut store);
        let entity = crate::id::new_id(30, [5; 10]);
        let mut send = confirmed(30, "space:s");
        send.seq = None;
        send.entity_id = Some(entity.clone());
        let mut edit = confirmed(31, "space:s");
        edit.seq = None;
        edit.kind = "message.edit".into();
        edit.entity_id = Some(entity);
        store.add_local(send.clone());

        // the send goes first and is held by slow mode
        engine.now = 0;
        let (batch, ids) = batch_of(&engine.pump(&store)).expect("the send goes out");
        assert_eq!(ids, vec![send.id.clone()]);
        engine.on_frame(
            &mut store,
            Frame::Ack {
                batch,
                results: vec![AckResult::later(send.id.clone(), "slow_mode", "Slow mode".into(), 600_000)],
            },
        );
        // the user edits it while it waits; every push of the edit alone meets `unknown_parent`
        store.add_local(edit.clone());
        for minute in 0..10 {
            engine.now = minute * 60_000 + 1;
            let Some((batch, ids)) = batch_of(&engine.pump(&store)) else { continue };
            assert_eq!(ids, vec![edit.id.clone()], "the held send stays out until its time");
            engine.on_frame(
                &mut store,
                Frame::Ack {
                    batch,
                    results: vec![AckResult::later(
                        edit.id.clone(),
                        "unknown_parent",
                        "that message isn't here yet".into(),
                        30_000,
                    )],
                },
            );
            assert!(!store.rejected.contains_key(&edit.id), "minute {minute}: a valid edit of a held send was refused");
        }
        // slow mode lets the send go; the edit follows and both are confirmed
        engine.now = 600_001;
        let (batch, ids) = batch_of(&engine.pump(&store)).expect("both go out");
        assert!(ids.contains(&send.id) && ids.contains(&edit.id), "{ids:?}");
        engine.on_frame(&mut store, Frame::Ack { batch, results: vec![accepted(&send, 1), accepted(&edit, 2)] });
        assert!(store.rejected.is_empty(), "{:?}", store.rejected);
        assert!(store.ops[&edit.id].seq.is_some(), "the edit is confirmed");
    }

    /// The device once had the parent confirmed, yet the server answers `unknown_parent`: the
    /// parent was erased, so the op goes to *Sync issues* at once instead of retrying.
    #[test]
    fn unknown_parent_for_a_confirmed_parent_is_rejected_at_once() {
        let mut store = MemStore::default();
        let mut engine = live_engine(&mut store);
        let entity = crate::id::new_id(40, [6; 10]);
        let mut send = confirmed(40, "space:s");
        send.entity_id = Some(entity.clone());
        store.put_remote(send);
        let mut edit = confirmed(41, "space:s");
        edit.seq = None;
        edit.kind = "message.edit".into();
        edit.entity_id = Some(entity);
        store.add_local(edit.clone());
        let (batch, _) = batch_of(&engine.pump(&store)).expect("the edit goes out");
        engine.on_frame(
            &mut store,
            Frame::Ack {
                batch,
                results: vec![AckResult::later(edit.id.clone(), "unknown_parent", "gone".into(), 30_000)],
            },
        );
        assert!(store.rejected.contains_key(&edit.id), "an erased parent never comes back");
        assert!(!engine.held.contains_key(&edit.id));
    }

    #[test]
    fn unknown_parent_stops_after_hold_cap_and_after_parent_dismissed() {
        let mut store = MemStore::default();
        let mut engine = ClientEngine::new("d");
        engine.on_frame(
            &mut store,
            Frame::Welcome {
                server_time: 0,
                epoch: "1".into(),
                account_id: "a".into(),
                offset_ms: 0,
                scopes: vec!["space:s".into()],
                max_seq: BTreeMap::new(),
                reconcile: false,
                core_min: String::new(),
            },
        );
        // 1. Orphan edit whose parent never arrives must move to `rejected` (Sync issues) after hold cap.
        let orphan_entity = crate::id::new_id(20, [7; 10]);
        let mut orphan_edit = confirmed(10, "space:s");
        orphan_edit.seq = None;
        orphan_edit.kind = "message.edit".into();
        orphan_edit.entity_id = Some(orphan_entity);
        store.add_local(orphan_edit.clone());

        for step in 0..10 {
            engine.now = step * 60_000;
            let frames = engine.pump(&store);
            if frames.is_empty() {
                break;
            }
            let batch = match &frames[0] {
                Frame::Push { batch, .. } => batch.clone(),
                other => panic!("expected Push, got {other:?}"),
            };
            engine.on_frame(
                &mut store,
                Frame::Ack {
                    batch,
                    results: vec![AckResult::later(
                        orphan_edit.id.clone(),
                        "unknown_parent",
                        "that message isn't here yet".into(),
                        30_000,
                    )],
                },
            );
        }
        assert!(
            store.rejected.contains_key(&orphan_edit.id),
            "unknown_parent hold must expire to rejected (Sync issues), never retry forever"
        );
        assert!(!engine.held.contains_key(&orphan_edit.id));

        // 2. Replica::dismiss_issue on a rejected `message.send` must not leave a sibling edit held forever.
        let mut replica = crate::replica::Replica::new("d2", 1);
        replica.on_frame(
            Frame::Welcome {
                server_time: 0,
                epoch: "1".into(),
                account_id: "a".into(),
                offset_ms: 0,
                scopes: vec!["space:s".into()],
                max_seq: BTreeMap::new(),
                reconcile: false,
                core_min: String::new(),
            },
            1000,
        );
        let msg_entity = crate::id::new_id(21, [6; 10]);
        let mut send = confirmed(11, "space:s");
        send.seq = None;
        send.kind = "message.send".into();
        send.entity_id = Some(msg_entity.clone());
        let mut edit = confirmed(12, "space:s");
        edit.seq = None;
        edit.kind = "message.edit".into();
        edit.entity_id = Some(msg_entity);
        replica.store.add_local(send.clone());
        replica.store.add_local(edit.clone());
        let pushed = replica.engine.pump(&replica.store);
        let batch = match &pushed[0] {
            Frame::Push { batch, .. } => batch.clone(),
            other => panic!("expected Push, got {other:?}"),
        };
        // First reject `send` (its Ack pumps `edit` into a second batch `b2` in-flight),
        // then user dismisses `send` from Sync issues BEFORE `b2`'s `unknown_parent` arrives.
        let out = replica.on_frame(
            Frame::Ack {
                batch: batch.clone(),
                results: vec![AckResult::err(send.id.clone(), "forbidden", "excluded".into(), false)],
            },
            1000,
        );
        let batch2 = match &out[0] {
            Frame::Push { batch, .. } => batch.clone(),
            other => panic!("expected Push for edit, got {other:?}"),
        };
        assert!(replica.dismiss_issue(&send.id), "dismiss_issue removes rejected send");
        // Now `edit` gets `unknown_parent` -> must move to Sync issues immediately, not loop forever!
        replica.on_frame(
            Frame::Ack {
                batch: batch2,
                results: vec![AckResult::later(
                    edit.id.clone(),
                    "unknown_parent",
                    "that message isn't here yet".into(),
                    30_000,
                )],
            },
            2000,
        );
        assert!(
            replica.store.rejected.contains_key(&edit.id),
            "edit whose rejected parent was dismissed from Sync issues must move to rejected"
        );
    }

    #[test]
    fn unknown_parent_waits_uncapped_while_creating_parent_is_pending() {
        let mut store = MemStore::default();
        let mut engine = live_engine(&mut store);
        let msg_entity = crate::id::new_id(580, [45; 10]);
        let mut m1 = confirmed(91, "space:s");
        m1.seq = None;
        m1.kind = "message.send".into();
        m1.entity_id = Some(msg_entity.clone());
        let mut edit = confirmed(92, "space:s");
        edit.seq = None;
        edit.kind = "message.edit".into();
        edit.entity_id = Some(msg_entity);
        store.add_local(m1.clone());
        store.add_local(edit.clone());
        // Keep `m1` held beyond UNKNOWN_PARENT_MAX_RETRIES and UNKNOWN_PARENT_MAX_HOLD_MS.
        engine.held.insert(m1.id.clone(), i64::MAX);
        assert_eq!(store.parent_state(&edit.id), ParentState::Pending);

        for step in 0..=(UNKNOWN_PARENT_MAX_RETRIES as i64 + 2) {
            engine.now = step * UNKNOWN_PARENT_MAX_HOLD_MS;
            engine.on_frame(
                &mut store,
                Frame::Ack {
                    batch: format!("b{step}"),
                    results: vec![AckResult::later(edit.id.clone(), "unknown_parent", "waiting".into(), 30_000)],
                },
            );
            assert!(
                !store.rejected.contains_key(&edit.id),
                "edit must NOT expire to rejected while parent is still Pending (step {step})"
            );
            assert!(engine.held.contains_key(&edit.id));
        }
    }

    /// ACCESS §3.1 `reg_id3c_transitive_hold_3op` (core half): the server holds `M1` (slow mode),
    /// so the thread `T1` on it and the send `M3` into that thread stay home. Once the hold ends
    /// the whole chain goes out, and nothing was pushed ahead of its parent.
    #[test]
    fn a_held_parent_holds_its_dependents_transitively() {
        let mut store = MemStore::default();
        let mut engine = live_engine(&mut store);
        let channel = crate::id::new_id(500, [30; 10]);
        let m1 = local_op(
            51,
            "message.send",
            "space:s",
            Some(&crate::id::new_id(501, [31; 10])),
            serde_json::json!({"channel_id": channel, "text": "hi"}),
        );
        store.add_local(m1.clone());
        engine.now = 0;
        let (batch, ids) = batch_of(&engine.pump(&store)).expect("the send goes out");
        assert_eq!(ids, vec![m1.id.clone()]);
        engine.on_frame(
            &mut store,
            Frame::Ack {
                batch,
                results: vec![AckResult::later(m1.id.clone(), "slow_mode", "Slow mode".into(), 30_000)],
            },
        );
        assert!(engine.held.contains_key(&m1.id), "the server holds it");

        let t1_entity = crate::id::new_id(502, [32; 10]);
        let t1 = local_op(
            52,
            "channel.create",
            "space:s",
            Some(&t1_entity),
            serde_json::json!({"kind": "thread", "parent_message_id": m1.entity().unwrap()}),
        );
        let m3 = local_op(
            53,
            "message.send",
            "space:s",
            Some(&crate::id::new_id(503, [33; 10])),
            serde_json::json!({"channel_id": t1_entity, "text": "in the thread"}),
        );
        store.add_local(t1.clone());
        store.add_local(m3.clone());
        assert!(engine.pump(&store).is_empty(), "T1 waits for the held M1, and M3 waits for T1");

        engine.now = 30_001;
        let (batch, ids) = batch_of(&engine.pump(&store)).expect("the chain goes out once the hold ends");
        assert_eq!(ids, vec![m1.id.clone(), t1.id.clone(), m3.id.clone()]);
        engine.on_frame(
            &mut store,
            Frame::Ack { batch, results: vec![accepted(&m1, 1), accepted(&t1, 2), accepted(&m3, 3)] },
        );
        assert!(store.rejected.is_empty(), "{:?}", store.rejected);
        for o in [&m1, &t1, &m3] {
            assert!(store.ops[&o.id].seq.is_some(), "{} should be confirmed", o.kind);
        }
    }

    /// Group 2: ALL non-creating ops targeting a held or in-flight creating parent stay home, while
    /// a held non-creating op NEVER blocks other ops on the same existing entity.
    #[test]
    fn non_creating_dependents_wait_for_held_or_in_flight_creating_parents() {
        let mut store = MemStore::default();
        let mut engine = live_engine(&mut store);
        let acct = "account:0192f8c2-0000-7000-8000-000000000002";
        let space_id = crate::id::new_id(600, [50; 10]);
        let space = format!("space:{space_id}");
        let mut op_space =
            local_op(100, "space.create", &space, Some(&space_id), serde_json::json!({"kind": "shared"}));
        op_space.seq = Some(1);
        store.put_remote(op_space);
        let general = crate::id::new_id(601, [51; 10]);
        let mut op_gen = local_op(
            101,
            "channel.create",
            &space,
            Some(&general),
            serde_json::json!({"space_id": space_id, "kind": "text"}),
        );
        op_gen.seq = Some(2);
        store.put_remote(op_gen);
        let kai = crate::id::new_id(602, [52; 10]);
        let mut op_kai = local_op(102, "member.create", acct, Some(&kai), serde_json::json!({"name": "Kai"}));
        op_kai.seq = Some(3);
        store.put_remote(op_kai);

        // 1. M1 (a poll message) is pushed and held with slow_mode; T1 (thread on M1) and att1 (uploading)
        //    create pending parents too; poll_existing is already confirmed.
        let m1_id = crate::id::new_id(603, [53; 10]);
        let att_id = crate::id::new_id(604, [54; 10]);
        let poll_existing_id = crate::id::new_id(605, [55; 10]);
        let mut poll_existing = local_op(
            103,
            "message.send",
            &space,
            Some(&poll_existing_id),
            serde_json::json!({"channel_id": general, "text": "existing poll"}),
        );
        poll_existing.seq = Some(4);
        store.put_remote(poll_existing);

        let m1 = local_op(
            104,
            "message.send",
            &space,
            Some(&m1_id),
            serde_json::json!({"channel_id": general, "text": "slow poll"}),
        );
        let att =
            local_op(105, "attachment.create", &space, Some(&att_id), serde_json::json!({"blob_hash": "b".repeat(64)}));
        store.add_local(m1.clone());
        store.add_local(att.clone());
        engine.now = 0;
        let (batch_held, ids_held) = batch_of(&engine.pump(&store)).expect("m1 and att go out");
        assert_eq!(ids_held, vec![m1.id.clone(), att.id.clone()]);
        engine.on_frame(
            &mut store,
            Frame::Ack {
                batch: batch_held,
                results: vec![
                    AckResult::later(m1.id.clone(), "slow_mode", "Slow mode".into(), 30_000),
                    AckResult::later(att.id.clone(), "missing_blob", "Upload first".into(), 30_000),
                ],
            },
        );
        assert!(engine.held.contains_key(&m1.id));
        assert!(engine.held.contains_key(&att.id));

        // Enqueue T1 (creating thread on M1) + every non-creating dependent targeting M1, T1, or att.
        let t1_id = crate::id::new_id(606, [56; 10]);
        let t1 = local_op(
            106,
            "channel.create",
            &space,
            Some(&t1_id),
            serde_json::json!({"space_id": space_id, "kind": "thread", "parent_message_id": m1_id}),
        );
        let ch_set = local_op(107, "channel.set", &space, Some(&t1_id), serde_json::json!({"name": "topic"}));
        let ch_perm = local_op(
            108,
            "channel.set_permission",
            &space,
            Some(&t1_id),
            serde_json::json!({"target_type": "role", "target_id": "everyone", "allow": ["view"], "deny": []}),
        );
        let ch_arch = local_op(109, "channel.archive", &space, Some(&t1_id), serde_json::json!({}));
        let read_m1 = local_op(
            110,
            "read.mark",
            &space,
            Some(&t1_id),
            serde_json::json!({"channel_id": general, "message_id": m1_id, "reader_member_id": kai}),
        );
        let react_m1 = local_op(
            111,
            "reaction.add",
            &space,
            Some(&m1_id),
            serde_json::json!({"target_type": "message", "target_id": m1_id, "member_id": kai, "emoji": "+1"}),
        );
        let pin_m1 = local_op(112, "message.pin", &space, Some(&m1_id), serde_json::json!({"pinned": true}));
        let ack_m1 =
            local_op(113, "handover.ack", &space, Some(&m1_id), serde_json::json!({"member_id": kai, "acked_at": 100}));
        let chk_m1 = local_op(
            114,
            "checklist.set",
            &space,
            Some(&m1_id),
            serde_json::json!({"item_id": "i1", "done": true, "member_id": kai}),
        );
        let edit_m1 = local_op(115, "message.edit", &space, Some(&m1_id), serde_json::json!({"text": "edited"}));
        let vote_m1 =
            local_op(116, "poll.vote", acct, Some(&m1_id), serde_json::json!({"member_id": kai, "choices": ["a"]}));
        let att_set = local_op(117, "attachment.set", &space, Some(&att_id), serde_json::json!({"alt_text": "alt"}));

        for o in [
            &t1, &ch_set, &ch_perm, &ch_arch, &read_m1, &react_m1, &pin_m1, &ack_m1, &chk_m1, &edit_m1, &vote_m1,
            &att_set,
        ] {
            store.add_local(o.clone());
        }
        assert!(
            engine.pump(&store).is_empty(),
            "all non-creating dependents (and transitive T1 dependents) must wait while M1/att are held"
        );

        // 2. Also test an IN-FLIGHT creating parent M2 (not held): its non-creating dependents must wait in batch 2!
        let m2_id = crate::id::new_id(607, [57; 10]);
        let m2 = local_op(
            118,
            "message.send",
            &space,
            Some(&m2_id),
            serde_json::json!({"channel_id": general, "text": "in-flight parent"}),
        );
        let pin_m2 = local_op(119, "message.pin", &space, Some(&m2_id), serde_json::json!({"pinned": true}));
        store.add_local(m2.clone());
        let (batch_m2, ids_m2) = batch_of(&engine.pump(&store)).expect("m2 goes out");
        assert_eq!(ids_m2, vec![m2.id.clone()]);
        store.add_local(pin_m2.clone());
        assert!(engine.pump(&store).is_empty(), "pin_m2 must wait while m2 is in flight");
        let pushed_after_m2 =
            engine.on_frame(&mut store, Frame::Ack { batch: batch_m2, results: vec![accepted(&m2, 5)] });
        let (batch_pin, ids_pin) = batch_of(&pushed_after_m2).expect("pin_m2 releases after m2 acks");
        assert_eq!(ids_pin, vec![pin_m2.id.clone()]);
        engine.on_frame(&mut store, Frame::Ack { batch: batch_pin, results: vec![accepted(&pin_m2, 6)] });

        // 3. A HELD NON-CREATING op (e.g. poll.nudge on cooldown) on an existing poll MUST NOT block
        //    other ops (creating OR non-creating) targeting that same existing poll!
        let nudge =
            local_op(120, "poll.nudge", acct, Some(&poll_existing_id), serde_json::json!({"member_ids": [kai]}));
        store.add_local(nudge.clone());
        let (batch_nudge, ids_nudge) = batch_of(&engine.pump(&store)).expect("nudge goes out");
        assert_eq!(ids_nudge, vec![nudge.id.clone()]);
        engine.on_frame(
            &mut store,
            Frame::Ack {
                batch: batch_nudge,
                results: vec![AckResult::later(nudge.id.clone(), "nudge_cooldown", "cooldown".into(), 60_000)],
            },
        );
        assert!(engine.held.contains_key(&nudge.id));

        let vote_existing = local_op(
            121,
            "poll.vote",
            acct,
            Some(&poll_existing_id),
            serde_json::json!({"member_id": kai, "choices": ["a"]}),
        );
        let edit_existing =
            local_op(122, "message.edit", &space, Some(&poll_existing_id), serde_json::json!({"text": "clarified"}));
        let thread_existing = local_op(
            123,
            "channel.create",
            &space,
            Some(&crate::id::new_id(608, [58; 10])),
            serde_json::json!({"space_id": space_id, "kind": "thread", "parent_message_id": poll_existing_id}),
        );
        store.add_local(vote_existing.clone());
        store.add_local(edit_existing.clone());
        store.add_local(thread_existing.clone());
        let (_, unblocked_ids) =
            batch_of(&engine.pump(&store)).expect("held non-creating op must NOT hold ops on existing poll");
        assert_eq!(unblocked_ids, vec![vote_existing.id, edit_existing.id, thread_existing.id]);
    }

    /// A parent still in flight in another pipelined batch (up to `MAX_IN_FLIGHT`) holds its
    /// dependents back the same way, and the ack releases the next step of the chain.
    #[test]
    fn a_dependent_waits_for_a_parent_in_another_pipelined_batch() {
        let mut store = MemStore::default();
        let mut engine = live_engine(&mut store);
        let channel = crate::id::new_id(520, [40; 10]);
        // The channel and the message `M1` are already on the server.
        let mut m1 = local_op(
            54,
            "message.send",
            "space:s",
            Some(&crate::id::new_id(521, [41; 10])),
            serde_json::json!({"channel_id": channel, "text": "hi"}),
        );
        m1.seq = Some(1);
        store.put_remote(m1.clone());

        let t1_entity = crate::id::new_id(522, [42; 10]);
        let t1 = local_op(
            55,
            "channel.create",
            "space:s",
            Some(&t1_entity),
            serde_json::json!({"kind": "thread", "parent_message_id": m1.entity().unwrap()}),
        );
        store.add_local(t1.clone());
        let (b1, ids) = batch_of(&engine.pump(&store)).expect("the thread goes out");
        assert_eq!(ids, vec![t1.id.clone()]);

        // The user writes in the new thread while the thread itself is still in flight.
        let m3 = local_op(
            56,
            "message.send",
            "space:s",
            Some(&crate::id::new_id(523, [43; 10])),
            serde_json::json!({"channel_id": t1_entity, "text": "in the thread"}),
        );
        store.add_local(m3.clone());
        assert!(engine.pump(&store).is_empty(), "M3 would name a thread the server has not stored");

        let out = engine.on_frame(&mut store, Frame::Ack { batch: b1, results: vec![accepted(&t1, 2)] });
        let (_, ids) = batch_of(&out).expect("M3 follows its accepted thread");
        assert_eq!(ids, vec![m3.id.clone()]);
    }

    /// A rejected parent leaves the in-flight and held sets, so its dependents are sent and fail
    /// on their own via `parent_state` (Rejected) instead of waiting for a parent that never comes.
    #[test]
    fn a_dependent_of_a_rejected_parent_is_sent_and_rejected_at_once() {
        let mut store = MemStore::default();
        let mut engine = live_engine(&mut store);
        let channel = crate::id::new_id(530, [50; 10]);
        let m1 = local_op(
            57,
            "message.send",
            "space:s",
            Some(&crate::id::new_id(531, [51; 10])),
            serde_json::json!({"channel_id": channel, "text": "hi"}),
        );
        store.add_local(m1.clone());
        let (b1, _) = batch_of(&engine.pump(&store)).expect("M1 goes out");
        engine.on_frame(
            &mut store,
            Frame::Ack { batch: b1, results: vec![AckResult::err(m1.id.clone(), "forbidden", "no".into(), false)] },
        );
        assert!(store.rejected.contains_key(&m1.id));

        let t1 = local_op(
            58,
            "channel.create",
            "space:s",
            Some(&crate::id::new_id(532, [52; 10])),
            serde_json::json!({"kind": "thread", "parent_message_id": m1.entity().unwrap()}),
        );
        store.add_local(t1.clone());
        let (b2, ids) = batch_of(&engine.pump(&store)).expect("a rejected parent does not block its dependent");
        assert_eq!(ids, vec![t1.id.clone()]);
        engine.on_frame(
            &mut store,
            Frame::Ack {
                batch: b2,
                results: vec![AckResult::later(t1.id.clone(), "unknown_parent", "gone".into(), 30_000)],
            },
        );
        assert!(store.rejected.contains_key(&t1.id), "its parent is rejected, so it fails now");
        assert!(!engine.held.contains_key(&t1.id));
    }

    /// A synthetic cycle in the outbox (a message inside a thread whose parent is that message)
    /// must end: `skip` only grows, so the closure cannot loop.
    #[test]
    fn a_cycle_of_local_creating_ops_does_not_hang_the_pump() {
        let a_entity = crate::id::new_id(540, [60; 10]);
        let b_entity = crate::id::new_id(541, [61; 10]);
        let a = local_op(
            59,
            "channel.create",
            "space:s",
            Some(&a_entity),
            serde_json::json!({"kind": "thread", "parent_message_id": b_entity}),
        );
        let b = local_op(
            60,
            "message.send",
            "space:s",
            Some(&b_entity),
            serde_json::json!({"channel_id": a_entity, "text": "cycle"}),
        );
        // No seed: neither is blocked, so neither is skipped and the loop still ends.
        let creating = vec![PendingMeta::from_op(&a), PendingMeta::from_op(&b)];
        let mut skip = BTreeSet::new();
        close_skip(&mut skip, &creating);
        assert!(skip.is_empty(), "{skip:?}");

        let mut store = MemStore::default();
        let mut engine = live_engine(&mut store);
        store.add_local(a.clone());
        store.add_local(b.clone());
        // Both held: the closure walks a cycle and must return with nothing to send.
        engine.held.insert(a.id.clone(), engine.now + 60_000);
        engine.held.insert(b.id.clone(), engine.now + 60_000);
        assert!(engine.pump(&store).is_empty());
    }

    fn local_op(n: u64, kind: &str, scope: &str, entity: Option<&str>, payload: serde_json::Value) -> Op {
        Op {
            id: crate::id::new_id(n, [n as u8; 10]),
            kind: kind.into(),
            v: 1,
            scope: scope.into(),
            entity_id: entity.map(str::to_string),
            hlc: crate::hlc::Hlc::new(n, 0, 1),
            device_at: n as i64,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: time::TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
        }
    }

    #[test]
    fn parent_state_evaluates_lattice_across_multiple_dependencies() {
        let mut store = MemStore::default();
        let space_scope = "space:0192f8c2-0000-7000-8000-000000000001";
        let t_conf = crate::id::new_id(100, [1; 10]);
        let t_pend = crate::id::new_id(101, [2; 10]);
        let m_conf = crate::id::new_id(102, [3; 10]);
        let m_pend = crate::id::new_id(103, [4; 10]);
        let m_rest = crate::id::new_id(104, [5; 10]);
        let m_rej = crate::id::new_id(105, [6; 10]);
        let m_dis = crate::id::new_id(106, [7; 10]);
        let m_unk = crate::id::new_id(107, [8; 10]);

        let mut op_t_conf =
            local_op(1, "channel.create", space_scope, Some(&t_conf), serde_json::json!({"kind": "text"}));
        op_t_conf.seq = Some(1);
        store.put_remote(op_t_conf);

        let op_t_pend = local_op(2, "channel.create", space_scope, Some(&t_pend), serde_json::json!({"kind": "text"}));
        store.add_local(op_t_pend);

        let mut op_m_conf =
            local_op(3, "message.send", space_scope, Some(&m_conf), serde_json::json!({"channel_id": t_conf}));
        op_m_conf.seq = Some(2);
        store.put_remote(op_m_conf);

        let op_m_pend =
            local_op(4, "message.send", space_scope, Some(&m_pend), serde_json::json!({"channel_id": t_conf}));
        store.add_local(op_m_pend);

        let mut op_m_rest =
            local_op(5, "message.send", space_scope, Some(&m_rest), serde_json::json!({"channel_id": t_conf}));
        op_m_rest.seq = Some(3);
        store.put_remote(op_m_rest);
        store.demote_for_restore(space_scope);
        // re-confirm op_t_conf and op_m_conf so only op_m_rest remains restoring
        for mut o in [
            local_op(1, "channel.create", space_scope, Some(&t_conf), serde_json::json!({"kind": "text"})),
            local_op(3, "message.send", space_scope, Some(&m_conf), serde_json::json!({"channel_id": t_conf})),
        ] {
            o.seq = Some(10);
            store.put_remote(o);
        }

        let op_m_rej =
            local_op(6, "message.send", space_scope, Some(&m_rej), serde_json::json!({"channel_id": t_conf}));
        store.add_local(op_m_rej.clone());
        store.reject(
            &op_m_rej.id,
            AckError { code: "forbidden".into(), message: "denied".into(), retry: false, retry_after_ms: None },
        );

        store.dismissed_parents.insert(("message".into(), m_dis.clone()));

        let send_pending = local_op(
            10,
            "message.send",
            space_scope,
            Some(&crate::id::new_id(200, [10; 10])),
            serde_json::json!({"channel_id": t_conf, "reply_to": m_pend}),
        );
        let send_restoring = local_op(
            11,
            "message.send",
            space_scope,
            Some(&crate::id::new_id(201, [11; 10])),
            serde_json::json!({"channel_id": t_conf, "forward_of_id": m_rest}),
        );
        let send_unknown = local_op(
            12,
            "message.send",
            space_scope,
            Some(&crate::id::new_id(202, [12; 10])),
            serde_json::json!({"channel_id": t_conf, "reply_to": m_unk}),
        );
        let send_pending_plus_unknown = local_op(
            13,
            "message.send",
            space_scope,
            Some(&crate::id::new_id(203, [13; 10])),
            serde_json::json!({"channel_id": t_pend, "reply_to": m_unk}),
        );
        let send_rejected = local_op(
            14,
            "message.send",
            space_scope,
            Some(&crate::id::new_id(204, [14; 10])),
            serde_json::json!({"channel_id": t_conf, "reply_to": m_rej}),
        );
        let send_pending_plus_rejected = local_op(
            15,
            "message.send",
            space_scope,
            Some(&crate::id::new_id(205, [15; 10])),
            serde_json::json!({"channel_id": t_pend, "reply_to": m_rej}),
        );
        let send_dismissed = local_op(
            16,
            "message.send",
            space_scope,
            Some(&crate::id::new_id(206, [16; 10])),
            serde_json::json!({"channel_id": t_conf, "reply_to": m_dis}),
        );
        let send_all_confirmed = local_op(
            17,
            "message.send",
            space_scope,
            Some(&crate::id::new_id(207, [17; 10])),
            serde_json::json!({"channel_id": t_conf, "reply_to": m_conf}),
        );
        let poll_close_unknown_chan =
            local_op(18, "message.poll_close", space_scope, Some(&m_conf), serde_json::json!({"channel_id": m_unk}));

        for o in [
            &send_pending,
            &send_restoring,
            &send_unknown,
            &send_pending_plus_unknown,
            &send_rejected,
            &send_pending_plus_rejected,
            &send_dismissed,
            &send_all_confirmed,
            &poll_close_unknown_chan,
        ] {
            store.add_local(o.clone());
        }

        assert_eq!(store.parent_state(&send_pending.id), ParentState::Pending);
        assert_eq!(store.parent_state(&send_restoring.id), ParentState::Pending);
        assert_eq!(store.parent_state(&send_unknown.id), ParentState::Unknown);
        assert_eq!(store.parent_state(&send_pending_plus_unknown.id), ParentState::Pending);
        assert_eq!(store.parent_state(&send_rejected.id), ParentState::Rejected);
        assert_eq!(store.parent_state(&send_pending_plus_rejected.id), ParentState::Rejected);
        assert_eq!(store.parent_state(&send_dismissed.id), ParentState::Rejected);
        assert_eq!(store.parent_state(&send_all_confirmed.id), ParentState::Confirmed);
        assert_eq!(store.parent_state(&poll_close_unknown_chan.id), ParentState::Unknown);
    }

    #[test]
    fn non_creating_ops_track_entity_and_creating_ops_exclude_own_entity() {
        let mut store = MemStore::default();
        let acct = "account:0192f8c2-0000-7000-8000-000000000002";
        let space = "space:0192f8c2-0000-7000-8000-000000000001";

        let ch = crate::id::new_id(300, [20; 10]);
        let post = crate::id::new_id(301, [21; 10]);
        let member = crate::id::new_id(302, [22; 10]);
        let group = crate::id::new_id(303, [23; 10]);
        let att = crate::id::new_id(304, [24; 10]);
        let msg = crate::id::new_id(307, [27; 10]);

        let op_ch = local_op(20, "channel.create", space, Some(&ch), serde_json::json!({"kind": "text"}));
        let op_post = local_op(21, "post.create", acct, Some(&post), serde_json::json!({"text": "hi"}));
        let mut op_member = local_op(22, "member.create", acct, Some(&member), serde_json::json!({"name": "Kai"}));
        let op_group = local_op(23, "group.create", acct, Some(&group), serde_json::json!({"name": "Sys"}));
        let op_att =
            local_op(24, "attachment.create", space, Some(&att), serde_json::json!({"blob_hash": "a".repeat(64)}));
        let op_msg = local_op(25, "message.send", space, Some(&msg), serde_json::json!({"text": "parent"}));
        for o in [&op_ch, &op_post, &op_member, &op_group, &op_att, &op_msg] {
            store.add_local(o.clone());
        }

        // Creating ops do not include their own entity in deps; with no other deps, they read Unknown (never self-match Pending).
        assert_eq!(store.parent_state(&op_ch.id), ParentState::Unknown);
        assert_eq!(store.parent_state(&op_post.id), ParentState::Unknown);
        assert_eq!(store.parent_state(&op_member.id), ParentState::Unknown);
        assert_eq!(store.parent_state(&op_group.id), ParentState::Unknown);
        assert_eq!(store.parent_state(&op_att.id), ParentState::Unknown);
        assert_eq!(store.parent_state(&op_msg.id), ParentState::Unknown);

        // Non-creating ops track op.entity().
        let ch_set = local_op(30, "channel.set", space, Some(&ch), serde_json::json!({"name": "renamed"}));
        let ch_arch = local_op(31, "channel.archive", space, Some(&ch), serde_json::json!({}));
        let ch_del = local_op(32, "channel.delete", space, Some(&ch), serde_json::json!({}));
        let ch_perm = local_op(
            33,
            "channel.set_permission",
            space,
            Some(&ch),
            serde_json::json!({"target_type": "role", "target_id": "everyone", "allow": ["view"], "deny": []}),
        );
        let post_edit = local_op(34, "post.edit", acct, Some(&post), serde_json::json!({"text": "edited"}));
        let post_del = local_op(35, "post.delete", acct, Some(&post), serde_json::json!({}));
        let member_set = local_op(36, "member.set", acct, Some(&member), serde_json::json!({"name": "Kai2"}));
        let group_add = local_op(37, "group.add_member", acct, Some(&group), serde_json::json!({"member_id": member}));
        let att_set = local_op(38, "attachment.set", space, Some(&att), serde_json::json!({"alt_text": "alt"}));
        // Creating thread op tracks parent_message_id (excluding its own entity id).
        let thread = local_op(
            39,
            "channel.create",
            space,
            Some(&crate::id::new_id(305, [25; 10])),
            serde_json::json!({"kind": "thread", "parent_message_id": msg}),
        );
        // Creating message in channel `ch` omits its own entity and tracks `ch`.
        let msg_in_ch = local_op(
            40,
            "message.send",
            space,
            Some(&crate::id::new_id(306, [26; 10])),
            serde_json::json!({"channel_id": ch, "text": "hello"}),
        );

        for o in [
            &ch_set,
            &ch_arch,
            &ch_del,
            &ch_perm,
            &post_edit,
            &post_del,
            &member_set,
            &group_add,
            &att_set,
            &thread,
            &msg_in_ch,
        ] {
            store.add_local(o.clone());
            assert_eq!(store.parent_state(&o.id), ParentState::Pending, "while creating op pending: {}", o.kind);
        }

        // Confirm op_group BEFORE op_member: group_add depends on BOTH group AND member_id,
        // so it must remain Pending until op_member is also confirmed.
        for (idx, mut o) in [op_ch, op_post, op_group, op_att, op_msg].into_iter().enumerate() {
            o.seq = Some(idx as i64 + 1);
            store.put_remote(o);
        }
        assert_eq!(
            store.parent_state(&group_add.id),
            ParentState::Pending,
            "group.add_member must stay Pending after group confirms until member confirms"
        );
        op_member.seq = Some(10);
        store.put_remote(op_member);

        for o in [
            &ch_set,
            &ch_arch,
            &ch_del,
            &ch_perm,
            &post_edit,
            &post_del,
            &member_set,
            &group_add,
            &att_set,
            &thread,
            &msg_in_ch,
        ] {
            assert_eq!(store.parent_state(&o.id), ParentState::Confirmed, "once creating op confirmed: {}", o.kind);
        }
    }

    #[test]
    fn thread_sharing_parent_message_id_does_not_collide_in_parent_state() {
        let mut store = MemStore::default();
        let space_id = crate::id::new_id(400, [1; 10]);
        let space_scope = format!("space:{space_id}");
        let mut op_space =
            local_op(1, "space.create", &space_scope, Some(&space_id), serde_json::json!({"kind": "shared"}));
        op_space.seq = Some(1);
        store.put_remote(op_space);

        let general = crate::id::new_id(401, [2; 10]);
        let mut op_general = local_op(
            2,
            "channel.create",
            &space_scope,
            Some(&general),
            serde_json::json!({"space_id": space_id, "kind": "text"}),
        );
        op_general.seq = Some(2);
        store.put_remote(op_general);

        // Parent message M1 has entity_id = shared_id and is confirmed.
        let shared_id = crate::id::new_id(402, [3; 10]);
        let mut m1 = local_op(
            3,
            "message.send",
            &space_scope,
            Some(&shared_id),
            serde_json::json!({"channel_id": general, "text": "parent"}),
        );
        m1.seq = Some(3);
        store.put_remote(m1);

        // 1. Thread T1 (`channel.create`, entity_id = shared_id) has NOT arrived on this device yet.
        //    A message naming `channel_id = shared_id` must read Unknown (not Confirmed from M1).
        let m_in_thread = local_op(
            4,
            "message.send",
            &space_scope,
            Some(&crate::id::new_id(403, [4; 10])),
            serde_json::json!({"channel_id": shared_id, "text": "inside unarrived thread"}),
        );
        store.add_local(m_in_thread.clone());
        assert_eq!(
            store.parent_state(&m_in_thread.id),
            ParentState::Unknown,
            "confirmed message M1 must not mask unarrived thread T1 sharing the same UUID"
        );

        // 2. Rejected thread T1 (`entity_id = shared_id`) must NOT poison confirmed message M1 (`entity_id = shared_id`).
        let t1_rej = local_op(
            5,
            "channel.create",
            &space_scope,
            Some(&shared_id),
            serde_json::json!({"space_id": space_id, "kind": "thread", "parent_message_id": shared_id}),
        );
        store.add_local(t1_rej.clone());
        store.reject(
            &t1_rej.id,
            AckError { code: "forbidden".into(), message: "no thread perm".into(), retry: false, retry_after_ms: None },
        );
        let y_pending = crate::id::new_id(404, [5; 10]);
        let m_pending = local_op(
            6,
            "message.send",
            &space_scope,
            Some(&y_pending),
            serde_json::json!({"channel_id": general, "text": "uploading"}),
        );
        store.add_local(m_pending);
        let m_fwd = local_op(
            7,
            "message.forward",
            &space_scope,
            Some(&crate::id::new_id(405, [6; 10])),
            serde_json::json!({"channel_id": general, "reply_to": shared_id, "forward_of_id": y_pending}),
        );
        store.add_local(m_fwd.clone());
        assert_eq!(
            store.parent_state(&m_fwd.id),
            ParentState::Pending,
            "rejected thread T1 must not poison reply_to=M1 sharing the same UUID"
        );

        // 3. Two-device duplicate `channel.create` race on another shared thread ID `race_id`:
        //    Device A's T_A is confirmed (seq=10), Device B's duplicate T_B is rejected (create-only).
        let race_id = crate::id::new_id(406, [7; 10]);
        let mut t_a = local_op(
            8,
            "channel.create",
            &space_scope,
            Some(&race_id),
            serde_json::json!({"space_id": space_id, "kind": "thread", "parent_message_id": shared_id}),
        );
        t_a.seq = Some(10);
        store.put_remote(t_a);
        let t_b = local_op(
            9,
            "channel.create",
            &space_scope,
            Some(&race_id),
            serde_json::json!({"space_id": space_id, "kind": "thread", "parent_message_id": shared_id}),
        );
        store.add_local(t_b.clone());
        store.reject(
            &t_b.id,
            AckError { code: "forbidden".into(), message: "already exists".into(), retry: false, retry_after_ms: None },
        );
        let in_race = local_op(
            10,
            "message.send",
            &space_scope,
            Some(&crate::id::new_id(407, [8; 10])),
            serde_json::json!({"channel_id": race_id, "text": "in raced thread"}),
        );
        store.add_local(in_race.clone());
        assert_eq!(
            store.parent_state(&in_race.id),
            ParentState::Confirmed,
            "confirmed T_A must win over rejected duplicate T_B for the same (channel, id)"
        );
    }

    #[test]
    fn deps_cover_attachments_own_members_channel_space_and_post_reactions() {
        let mut store = MemStore::default();
        let acct = crate::id::new_id(420, [1; 10]);
        let acct_scope = format!("account:{acct}");
        let space_id = crate::id::new_id(421, [2; 10]);
        let space_scope = format!("space:{space_id}");
        let ch_id = crate::id::new_id(422, [3; 10]);
        let msg_id = crate::id::new_id(423, [4; 10]);
        let post_id = crate::id::new_id(424, [5; 10]);
        let att_id = crate::id::new_id(425, [6; 10]);
        let mem1 = crate::id::new_id(426, [7; 10]);
        let mem2 = crate::id::new_id(427, [8; 10]);

        let op_space =
            local_op(1, "space.create", &space_scope, Some(&space_id), serde_json::json!({"kind": "shared"}));
        let mut op_ch = local_op(
            2,
            "channel.create",
            &space_scope,
            Some(&ch_id),
            serde_json::json!({"space_id": space_id, "kind": "text"}),
        );
        let mut op_msg = local_op(
            3,
            "message.send",
            &space_scope,
            Some(&msg_id),
            serde_json::json!({"channel_id": ch_id, "text": "poll"}),
        );
        let op_post = local_op(4, "post.create", &acct_scope, Some(&post_id), serde_json::json!({"text": "journal"}));
        let op_att = local_op(
            5,
            "attachment.create",
            &space_scope,
            Some(&att_id),
            serde_json::json!({"blob_hash": "a".repeat(64)}),
        );
        let op_mem1 = local_op(6, "member.create", &acct_scope, Some(&mem1), serde_json::json!({"name": "One"}));
        let op_mem2 = local_op(7, "member.create", &acct_scope, Some(&mem2), serde_json::json!({"name": "Two"}));

        // Confirmed channel, message; pending space, attachment, post, members.
        op_ch.seq = Some(2);
        op_msg.seq = Some(3);
        store.put_remote(op_ch);
        store.put_remote(op_msg);
        for o in [&op_space, &op_post, &op_att, &op_mem1, &op_mem2] {
            store.add_local(o.clone());
        }

        // 1. channel.create tracks space_id.
        let ch_in_pending_space = local_op(
            8,
            "channel.create",
            &space_scope,
            Some(&crate::id::new_id(428, [9; 10])),
            serde_json::json!({"space_id": space_id, "kind": "text"}),
        );
        store.add_local(ch_in_pending_space.clone());
        assert_eq!(store.parent_state(&ch_in_pending_space.id), ParentState::Pending);

        // 2. Attachments on message.send, message.forward, message.edit, post.create, post.edit.
        let send_att = local_op(
            9,
            "message.send",
            &space_scope,
            Some(&crate::id::new_id(429, [10; 10])),
            serde_json::json!({"channel_id": ch_id, "attachments": [att_id], "text": "pic"}),
        );
        let fwd_att = local_op(
            10,
            "message.forward",
            &space_scope,
            Some(&crate::id::new_id(430, [11; 10])),
            serde_json::json!({"channel_id": ch_id, "forward_of_id": msg_id, "attachments": [att_id]}),
        );
        let edit_att = local_op(
            11,
            "message.edit",
            &space_scope,
            Some(&msg_id),
            serde_json::json!({"attachments": [att_id], "text": "edited"}),
        );
        let post_att = local_op(
            23,
            "post.create",
            &acct_scope,
            Some(&crate::id::new_id(442, [23; 10])),
            serde_json::json!({"attachments": [att_id], "text": "post pic"}),
        );
        let post_edit_att = local_op(
            24,
            "post.edit",
            &acct_scope,
            Some(&post_id),
            serde_json::json!({"attachments": [att_id], "text": "post edit"}),
        );
        for o in [&send_att, &fwd_att, &edit_att, &post_att, &post_edit_att] {
            store.add_local(o.clone());
            assert_eq!(store.parent_state(&o.id), ParentState::Pending, "attachment dep: {}", o.kind);
        }

        // 3. Own-account member deps on poll.vote, handover.ack, checklist.set, poll.nudge.
        let vote = local_op(
            12,
            "poll.vote",
            &acct_scope,
            Some(&msg_id),
            serde_json::json!({"member_id": mem1, "choices": ["a"]}),
        );
        let ack = local_op(
            13,
            "handover.ack",
            &space_scope,
            Some(&msg_id),
            serde_json::json!({"message_id": msg_id, "member_id": mem1}),
        );
        let check = local_op(
            14,
            "checklist.set",
            &space_scope,
            Some(&msg_id),
            serde_json::json!({"message_id": msg_id, "member_id": mem1, "item_id": "k", "done": true}),
        );
        let nudge_mem =
            local_op(15, "poll.nudge", &acct_scope, Some(&msg_id), serde_json::json!({"member_ids": [mem1]}));
        let nudge_by = local_op(
            16,
            "poll.nudge",
            &acct_scope,
            Some(&msg_id),
            serde_json::json!({"member_ids": [mem1], "by_member_id": mem2}),
        );
        for o in [&vote, &ack, &check, &nudge_mem, &nudge_by] {
            store.add_local(o.clone());
            assert_eq!(store.parent_state(&o.id), ParentState::Pending, "own member dep: {}", o.kind);
        }

        // 4. Post reactions track target_id / post_id in table "post".
        let mut react_post_add = local_op(
            17,
            "reaction.add",
            &space_scope,
            None,
            serde_json::json!({"target_type": "post", "target_id": post_id, "emoji": "💜", "member_id": mem1}),
        );
        react_post_add.entity_id = None;
        let post_react = local_op(
            18,
            "post.react",
            &acct_scope,
            Some(&post_id),
            serde_json::json!({"target_type": "post", "target_id": post_id, "emoji": "💜", "member_id": mem1}),
        );
        let mut post_unreact_post_id = local_op(
            19,
            "post.unreact",
            &acct_scope,
            None,
            serde_json::json!({"post_id": post_id, "emoji": "💜", "member_id": mem1}),
        );
        post_unreact_post_id.entity_id = None;
        for o in [&react_post_add, &post_react, &post_unreact_post_id] {
            store.add_local(o.clone());
            assert_eq!(store.parent_state(&o.id), ParentState::Pending, "post reaction dep: {}", o.kind);
        }
        // 5. `relationship.set(to_kind: "member")` tracks the member it names (Neon r2 #1).
        let rel_member = local_op(
            25,
            "relationship.set",
            &acct_scope,
            Some(&crate::id::new_id(443, [25; 10])),
            serde_json::json!({
                "from_member_id": mem2,
                "to_kind": "member",
                "to_id": mem1,
                "type_id": crate::id::new_id(444, [26; 10]),
            }),
        );
        store.add_local(rel_member.clone());
        assert_eq!(store.parent_state(&rel_member.id), ParentState::Pending, "relationship target member dep");

        // Confirm space, attachment and post but leave mem1 pending: post reactions name mem1 on the
        // server (`visibility::related_write_allowed`), so they are still Pending, not Confirmed.
        for (seq, mut o) in [op_space, op_post, op_att].into_iter().enumerate() {
            o.seq = Some(seq as i64 + 10);
            store.put_remote(o);
        }
        assert_eq!(store.parent_state(&ch_in_pending_space.id), ParentState::Confirmed);
        assert_eq!(
            store.parent_state(&react_post_add.id),
            ParentState::Pending,
            "post reaction must wait for its held member, not only its post"
        );
        assert_eq!(store.parent_state(&post_react.id), ParentState::Pending, "post.react must wait for its member");
        assert_eq!(
            store.parent_state(&post_unreact_post_id.id),
            ParentState::Pending,
            "post.unreact must wait for its member"
        );
        assert_eq!(store.parent_state(&rel_member.id), ParentState::Pending, "relationship still waits for mem1");

        let mut op_mem1 = op_mem1;
        op_mem1.seq = Some(13);
        store.put_remote(op_mem1);
        for o in [
            &send_att,
            &fwd_att,
            &edit_att,
            &post_att,
            &post_edit_att,
            &vote,
            &ack,
            &check,
            &nudge_mem,
            &react_post_add,
            &post_react,
            &post_unreact_post_id,
        ] {
            assert_eq!(store.parent_state(&o.id), ParentState::Confirmed, "confirmed deps: {}", o.kind);
        }
        assert_eq!(store.parent_state(&nudge_by.id), ParentState::Pending, "by_member_id still pending");

        // DM channel.create / channel.set member_ids can name another account's members and must NOT be tracked.
        let other_member = crate::id::new_id(440, [99; 10]);
        let dm_create = local_op(
            20,
            "channel.create",
            &space_scope,
            Some(&crate::id::new_id(441, [20; 10])),
            serde_json::json!({"space_id": space_id, "kind": "member_dm", "member_ids": [other_member]}),
        );
        let dm_set =
            local_op(21, "channel.set", &space_scope, Some(&ch_id), serde_json::json!({"member_ids": [other_member]}));
        store.add_local(dm_create.clone());
        store.add_local(dm_set.clone());
        assert_eq!(store.parent_state(&dm_create.id), ParentState::Confirmed);
        assert_eq!(store.parent_state(&dm_set.id), ParentState::Confirmed);

        // Poll vote / nudge on a confirmed post poll resolves Confirmed (poll matches "message" | "post").
        let vote_post = local_op(
            22,
            "poll.vote",
            &acct_scope,
            Some(&post_id),
            serde_json::json!({"member_id": mem1, "choices": ["a"]}),
        );
        store.add_local(vote_post.clone());
        assert_eq!(store.parent_state(&vote_post.id), ParentState::Confirmed);

        // 6. `pump` keeps a post reaction and a member relationship home while `member.create(mem1)`
        //    is held by the server, and sends both once it is confirmed (Neon r2 #1).
        {
            let mut pump_store = MemStore::default();
            let mut engine = live_engine(&mut pump_store);
            let held_member =
                local_op(26, "member.create", &acct_scope, Some(&mem1), serde_json::json!({"name": "One"}));
            pump_store.add_local(held_member.clone());
            let home_react = local_op(
                27,
                "post.react",
                &acct_scope,
                Some(&post_id),
                serde_json::json!({"target_type": "post", "target_id": post_id, "emoji": "💜", "member_id": mem1}),
            );
            let home_rel = local_op(
                28,
                "relationship.set",
                &acct_scope,
                Some(&crate::id::new_id(445, [27; 10])),
                serde_json::json!({
                    "from_member_id": mem2,
                    "to_kind": "member",
                    "to_id": mem1,
                    "type_id": crate::id::new_id(446, [28; 10]),
                }),
            );
            pump_store.add_local(home_react.clone());
            pump_store.add_local(home_rel.clone());
            engine.held.insert(held_member.id.clone(), i64::MAX);
            assert!(
                engine.pump(&pump_store).is_empty(),
                "post.react and relationship.set must stay home while member.create(mem1) is held"
            );

            let mut landed = held_member.clone();
            landed.seq = Some(100);
            pump_store.put_remote(landed);
            let (_, ids) = batch_of(&engine.pump(&pump_store)).expect("both go out once mem1 confirms");
            assert_eq!(ids, vec![home_react.id.clone(), home_rel.id.clone()]);
            assert!(pump_store.rejected.is_empty());
        }
    }

    /// Neon r2 #2: a `reaction.add` / `read.mark` whose `entity_id` is an unrelated fresh id follows
    /// its payload subject (`op::message_subject`), never that entity id, so `parent_state` agrees
    /// with the server about which message it touches.
    #[test]
    fn reaction_and_read_deps_follow_payload_subject_not_unrelated_entity_id() {
        let mut store = MemStore::default();
        let space_scope = "space:0192f8c2-0000-7000-8000-000000000001";
        let ch = crate::id::new_id(700, [1; 10]);
        let m1 = crate::id::new_id(701, [2; 10]);
        let mut op_ch = local_op(700, "channel.create", space_scope, Some(&ch), serde_json::json!({"kind": "text"}));
        op_ch.seq = Some(1);
        store.put_remote(op_ch);
        let mut op_m1 =
            local_op(701, "message.send", space_scope, Some(&m1), serde_json::json!({"channel_id": ch, "text": "hi"}));
        op_m1.seq = Some(2);
        store.put_remote(op_m1);

        let unrelated = crate::id::new_id(702, [3; 10]);
        let r1 = local_op(
            702,
            "reaction.add",
            space_scope,
            Some(&unrelated),
            serde_json::json!({"target_type": "message", "target_id": m1, "emoji": "👍"}),
        );
        store.add_local(r1.clone());
        let rm1 = local_op(
            703,
            "read.mark",
            space_scope,
            Some(&unrelated),
            serde_json::json!({"channel_id": ch, "message_id": m1}),
        );
        store.add_local(rm1.clone());

        assert_eq!(
            store.parent_state(&r1.id),
            ParentState::Confirmed,
            "reaction.add follows payload.target_id, not an unrelated entity_id"
        );
        assert_eq!(
            store.parent_state(&rm1.id),
            ParentState::Confirmed,
            "read.mark follows payload.message_id, not an unrelated entity_id"
        );
    }

    /// Neon r2 #3: a repost or quote `post.create` names the post it references, so it stays home
    /// while that `post.create` is held and only goes out once it confirms.
    #[test]
    fn post_create_repost_and_quote_wait_for_their_referenced_post() {
        let mut store = MemStore::default();
        let mut engine = live_engine(&mut store);
        let acct_scope = "account:0192f8c2-0000-7000-8000-000000000002";
        let p1 = local_op(
            710,
            "post.create",
            acct_scope,
            Some(&crate::id::new_id(710, [4; 10])),
            serde_json::json!({"text": "original"}),
        );
        store.add_local(p1.clone());
        let repost = local_op(
            711,
            "post.create",
            acct_scope,
            Some(&crate::id::new_id(711, [5; 10])),
            serde_json::json!({"text": "", "repost_of": p1.entity().unwrap()}),
        );
        store.add_local(repost.clone());
        let quote = local_op(
            712,
            "post.create",
            acct_scope,
            Some(&crate::id::new_id(712, [6; 10])),
            serde_json::json!({"text": "look", "quote": {"post_id": p1.entity().unwrap()}}),
        );
        store.add_local(quote.clone());

        assert_eq!(store.parent_state(&repost.id), ParentState::Pending, "repost waits for the post it reposts");
        assert_eq!(store.parent_state(&quote.id), ParentState::Pending, "quote waits for the post it quotes");

        engine.held.insert(p1.id.clone(), i64::MAX);
        assert!(engine.pump(&store).is_empty(), "repost and quote stay home while their post.create is held");

        let mut landed = p1.clone();
        landed.seq = Some(100);
        store.put_remote(landed);
        let (_, ids) = batch_of(&engine.pump(&store)).expect("repost and quote go out once p1 confirms");
        assert_eq!(ids, vec![repost.id.clone(), quote.id.clone()]);
    }

    #[test]
    fn dismissed_parents_serde_compat_and_table_namespacing() {
        let legacy: MemStore = serde_json::from_value(serde_json::json!({"dismissed_parents": ["legacy-id"]})).unwrap();
        assert_eq!(legacy.dismissed_parents, BTreeSet::from([("*".into(), "legacy-id".into())]));

        let mut store = MemStore::default();
        store.dismissed_parents.insert(("channel".into(), "shared-id".into()));
        let json = serde_json::to_value(&store).unwrap();
        let round: MemStore = serde_json::from_value(json).unwrap();
        assert_eq!(round.dismissed_parents, store.dismissed_parents);

        // Dismissing a thread ("channel", shared_id) in Replica::dismiss_issue must NOT poison
        // confirmed parent message ("message", shared_id) on the same UUID.
        let mut replica = crate::replica::Replica::new("d", 1);
        let space_id = crate::id::new_id(450, [1; 10]);
        let space_scope = format!("space:{space_id}");
        let general = crate::id::new_id(451, [2; 10]);
        let shared_id = crate::id::new_id(452, [3; 10]);
        let mut op_ch =
            local_op(1, "channel.create", &space_scope, Some(&general), serde_json::json!({"kind": "text"}));
        op_ch.seq = Some(1);
        replica.store.put_remote(op_ch);
        let mut op_msg = local_op(
            2,
            "message.send",
            &space_scope,
            Some(&shared_id),
            serde_json::json!({"channel_id": general, "text": "parent"}),
        );
        op_msg.seq = Some(2);
        replica.store.put_remote(op_msg);
        let t_rej = local_op(
            3,
            "channel.create",
            &space_scope,
            Some(&shared_id),
            serde_json::json!({"space_id": space_id, "kind": "thread", "parent_message_id": shared_id}),
        );
        replica.store.add_local(t_rej.clone());
        replica.store.reject(
            &t_rej.id,
            AckError { code: "forbidden".into(), message: "denied".into(), retry: false, retry_after_ms: None },
        );
        assert!(replica.dismiss_issue(&t_rej.id));
        assert!(replica.store.dismissed_parents.contains(&("channel".into(), shared_id.clone())));

        let edit_msg = local_op(4, "message.edit", &space_scope, Some(&shared_id), serde_json::json!({"text": "ok"}));
        replica.store.add_local(edit_msg.clone());
        assert_eq!(replica.store.parent_state(&edit_msg.id), ParentState::Confirmed);
    }
}
