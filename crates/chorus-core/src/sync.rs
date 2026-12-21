//! Sync protocol (SYNC.md §4–7), sans-IO.
//!
//! - [`Frame`]: the wire frames.
//! - [`Digest`]: order-independent summary of a replica's ops for a scope.
//! - [`ClientEngine`]: the device side. Pure state machine over a [`ClientStore`]; Android and
//!   web drive it through FFI and give it their database.
//! - [`MemServer`]: an in-memory reference server with the exact semantics the real server must
//!   have. The convergence simulator runs clients against it; the real server is tested against
//!   the same scenarios end to end.

use crate::map::{Map as BTreeMap, Set as BTreeSet};
use std::borrow::Borrow;
use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest as _, Sha256};

use crate::op::{self, Op, OpError, Scope};
use crate::server_auth::Record;
use crate::time::{self, ClockSample};

/// Max ops per push batch.
pub const BATCH_OPS: usize = 500;
/// Batches in flight per connection.
pub const MAX_IN_FLIGHT: usize = 4;
/// How many pending ops one batch may look at (see `ClientEngine::fill_batch`): enough to step
/// past a head of ops blocked by an unaccepted parent and still fill [`BATCH_OPS`], and small
/// enough for the local send budget (CLIENTS.md §4.3: 50 ms). A step is an id lookup in the store's
/// pending list plus, for a candidate, a small payload scan; asking again costs one more pass of
/// that list, and one `pump` sends at most [`MAX_IN_FLIGHT`] batches, so a call is a small constant
/// number of passes over the outbox — linear in its size, never quadratic. The bound holds while a
/// batch is in flight (its ack resumes the walk); with nothing in flight a pump walks on past it,
/// since no event would resume it (SYNC §6.5, "the pump always resumes").
pub const PUMP_SCAN: usize = BATCH_OPS * 4;
/// How many repairs in a row one scope may start on one connection without its digests agreeing
/// (the first check plus two more): a repair that ends with the digests still differing tries
/// again, so an op a repair could not settle (a live op recorded as delivered that its snapshot did
/// not have) leaves the sweep waiting and the next one settles it; past this the scope is left to the next connect rather than
/// pulling in a loop. A check that agrees starts the count again: a later mismatch is a new one (a
/// restore copy checked when the restore window closed, SYNC §6.5).
pub const REPAIR_ATTEMPTS: u8 = 3;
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
        self.add_hash(&Sha256::digest(op_id.as_bytes()).into());
    }

    /// Toggle one op id back out (the inverse of [`Digest::add`]).
    pub fn remove(&mut self, op_id: &str) {
        self.remove_hash(&Sha256::digest(op_id.as_bytes()).into());
    }

    /// [`Digest::add`] of a member its caller has hashed already (the projection snapshot's copy
    /// hash, `projector::copy_hash`).
    pub(crate) fn add_hash(&mut self, h: &[u8; 32]) {
        self.toggle(h);
        self.count += 1;
    }

    /// The inverse of [`Digest::add_hash`].
    pub(crate) fn remove_hash(&mut self, h: &[u8; 32]) {
        self.toggle(h);
        self.count = self.count.wrapping_sub(1);
    }

    fn toggle(&mut self, h: &[u8; 32]) {
        for (x, b) in self.xor.iter_mut().zip(h.iter()) {
            *x ^= b;
        }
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
        // a unit (D-547) is how a device sent it, never part of the stored op
        o.unit.clear();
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
        /// A web tab's lock generation (D-481, SYNC §6.5 fencing): the server keeps the newest it
        /// has seen for this device and refuses pushes from, and closes, a socket of an older one
        /// (`stale_tab`). `None` (Android, one process): not fenced.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fence: Option<u64>,
        /// What this device's core can read and write (ENCRYPTION §9.1, D-178, D-185): `seal1`
        /// ([`CAP_SEAL1`]) once it opens and makes envelopes v1; track I adds its own. The server
        /// compares it with what the device's account needs ([`gates_met`]). Empty: nothing.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        caps: Vec<String>,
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
        /// The account may not write over this connection: `"suspended"` (D-167) or
        /// `"upgrade_required"` (a device below what the account needs; track E sends it). Absent
        /// when it may write; a client that does not know a value treats it as read-only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        read_only: Option<String>,
        /// Sorted exact capability names this server release enables (D-536, IDENTITY §11.1,
        /// SYNC §6.2). The server's explicit welcome acknowledgement; absent on an older server
        /// means the empty set. Clients never infer it from `read_only` or a release list.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        enabled_caps: Vec<String>,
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

/// Which rows a client pump may put on the wire (D-488 phase 2C).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Egress {
    /// The legacy contract: only rows that travel as a bare [`Op`] ([`ClientStore::pending`]). A
    /// receipt-bearing restore copy stays parked, and every push becomes a [`Frame::Push`].
    Unsigned,
    /// Whole records ([`ClientStore::pending_record_page`]): a receipt-bearing restore copy goes with
    /// its receipt, in a [`RecordPush`].
    Records,
}

/// A push batch as the record-aware pump chose it: the complete records, frozen when the batch
/// was filled. The engine keeps the same records in flight, so a later change to a stored row
/// (a receipt refresh, a canonical replacement) never joins a newer body or receipt to this
/// batch by id. A retry after a disconnect freezes the stored record again as one unit.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordPush {
    pub batch: String,
    pub records: Arc<[Record]>,
    /// Reconcile re-push of already-accepted ops (SYNC.md §7.3).
    pub restore: bool,
}

impl Serialize for RecordPush {
    /// The [`Frame::Push`] wire shape, with each op as its whole record: `{"t":"push","batch",
    /// "ops":[…],"restore":true}`. An unsigned record is written exactly as its bare op.
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = s.serialize_map(Some(3 + usize::from(self.restore)))?;
        map.serialize_entry("t", "push")?;
        map.serialize_entry("batch", &self.batch)?;
        map.serialize_entry("ops", &*self.records)?;
        if self.restore {
            map.serialize_entry("restore", &true)?;
        }
        map.end()
    }
}

/// One frame a record-aware client sends, in the order it must go: a control frame, or a push of
/// frozen records. [`Outgoing::to_wire`] writes it once, in Rust, so no host number or object
/// conversion touches a record on its way out.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // a list of these replaces a list of `Frame`s, already that size
pub enum Outgoing {
    Frame(Frame),
    Push(RecordPush),
}

impl From<Frame> for Outgoing {
    fn from(frame: Frame) -> Self {
        Outgoing::Frame(frame)
    }
}

impl Outgoing {
    /// The complete wire text of this frame.
    pub fn to_wire(&self) -> String {
        let text = match self {
            Outgoing::Frame(frame) => serde_json::to_string(frame),
            Outgoing::Push(push) => serde_json::to_string(push),
        };
        // Ops, receipts and control frames have string keys and finite numbers only.
        text.expect("an outgoing frame serializes")
    }

    /// The legacy frame of an [`Egress::Unsigned`] output: its pushes are plain [`Frame::Push`]es.
    fn into_legacy(self) -> Frame {
        match self {
            Outgoing::Frame(frame) => frame,
            Outgoing::Push(_) => unreachable!("an unsigned pump writes Frame::Push"),
        }
    }
}

/// The legacy frames of an [`Egress::Unsigned`] output.
pub(crate) fn legacy(out: Vec<Outgoing>) -> Vec<Frame> {
    out.into_iter().map(Outgoing::into_legacy).collect()
}

/// One page of a pending queue as the pump's `egress` may send it.
fn pending_page(
    store: &dyn ClientStore,
    skip: &BTreeSet<String>,
    limit: usize,
    restore: bool,
    egress: Egress,
) -> Vec<Record> {
    match egress {
        Egress::Unsigned => store.pending(skip, limit, restore).into_iter().map(Record::Unsigned).collect(),
        Egress::Records => store.pending_record_page(skip, limit, restore),
    }
}

/// The capability of a core that opens and makes envelopes v1 (ENCRYPTION §9.1): what a sealed
/// account's devices must state in `hello.caps` to write, and to be sent ops holding envelopes.
pub const CAP_SEAL1: &str = "seal1";

/// Per-subsystem switches, extra Contains rows, `identity.limit`, narrower `identity.fronting_layers`
/// (IDENTITY §11.1, S1a).
pub const CAP_IDENT1: &str = "ident1";

/// The identity level of a core that reads remaps and their selectors (IDENTITY §11.1, D-520: I3
/// ships before I2, so remaps are level 2). An account needs it from its first applied remap; hosts
/// state it with the remap screens (I3b, I3c, one deploy), never before.
pub const CAP_IDENT2: &str = "ident2";

/// Held changes: `front.review_resolve` v2, `identity.holds_on = true`, `front.change` v2 (I2).
pub const CAP_IDENT3: &str = "ident3";

/// Acting custom relations & templates, `see_messages`, v3 `"inherit"`, Contains edits/timing/
/// conditions/priority, `chat_exclude:*`, `time_rules` (IDENTITY §11.1, D-536, R2).
pub const CAP_IDENT4: &str = "ident4";

/// Maintainer for ended remaps: `remap.create` with non-null `maintainer` (IDENTITY §4.5, D-536, I3m).
pub const CAP_IDENT4M: &str = "ident4m";

/// Blends: `composition` on `member.set` / `state.set` (IDENTITY §11.1, I5).
pub const CAP_IDENT5: &str = "ident5";

/// Multi-layer `front.change` v3, `front.lock`, `front.define` v2, `identity.hold_late`, `state` ends (I6).
pub const CAP_IDENT6: &str = "ident6";

/// Capabilities activated for this release (D-536, IDENTITY_STEP2 §3): R2a1 shipped the single
/// `needs_for` choke point without activating `ident4`; R2a2 adds `CAP_IDENT4` atomically with its
/// server loader and the startup backfill (`accounts::ensure_release_needs`); S1a adds
/// `CAP_IDENT1`, I2a2c adds `CAP_IDENT3`, I3m adds `CAP_IDENT4M`.
pub const ENABLED_CAPS_FOR_RELEASE: &[&str] = &[CAP_SEAL1, CAP_IDENT2, CAP_IDENT4];

/// Sorted exact capability names a server running this release acknowledges in `welcome` (D-536,
/// IDENTITY §11.1, SYNC §6.2). The one canonical source for server emission, so no host or server
/// keeps its own copy of the release's enabled set.
pub fn release_enabled_caps() -> Vec<String> {
    let mut caps: Vec<String> = ENABLED_CAPS_FOR_RELEASE.iter().map(|c| (*c).to_string()).collect();
    caps.sort();
    caps.dedup();
    caps
}

/// Every defined capability name (used by `Subject::owner` in the access reference).
pub const ALL_CAPS: &[&str] =
    &[CAP_SEAL1, CAP_IDENT1, CAP_IDENT2, CAP_IDENT3, CAP_IDENT4, CAP_IDENT4M, CAP_IDENT5, CAP_IDENT6];

/// Single choke point deriving the sorted capability set an account needs from `ops_with_prefix`,
/// filtered to `enabled_caps` (IDENTITY §11.1, D-536, D-443).
///
/// Callers pass the candidate/applied ops together with any relevant prefix ops for the same
/// entities (so sparse `relationship.set` overrides without `type_id` or split `reltype.set`
/// Contains patches evaluate identically across live projection, rebuilds, backfills, the access
/// reference evaluator, and device upgrade warnings). Purged ops are ignored.
pub fn needs_for<'a>(ops_with_prefix: impl IntoIterator<Item = &'a Op>, enabled_caps: &[&str]) -> Vec<String> {
    if enabled_caps.is_empty() {
        return Vec::new();
    }
    // A relation patch or time schedule this core does not recognise projects nothing (`model::apply_op` asks
    // `op::validate` the same), so it neither derives a capability nor lends prefix context: a
    // retained malformed v2 patch, an unknown version (R2a1 r2, Astra M3).
    let recognised = |o: &Op| {
        !matches!(o.kind.as_str(), "relationship.set" | "reltype.set" | "system.set")
            || matches!(op::validate(o), Ok(op::Known::Yes(_)))
    };
    let ops: Vec<&Op> = ops_with_prefix.into_iter().filter(|o| !op::is_purged(&o.payload) && recognised(o)).collect();
    if ops.is_empty() {
        return Vec::new();
    }

    // Pass 1: fold entity prefix context in canonical `(hlc, id)` order (order-independent).
    let mut sorted = ops.clone();
    crate::sort::by(&mut sorted, |a, b| (a.hlc, &a.id).cmp(&(b.hlc, &b.id)));

    // (scope, entity_id) -> folded fields via strict-`>` LWW (smallest id wins equal HLC).
    type RowKey<'b> = (&'b str, &'b str);
    let mut rel_clocks: BTreeMap<RowKey<'_>, crate::lww::Clocks> = BTreeMap::new();
    let mut rel_type_ids: BTreeMap<RowKey<'_>, String> = BTreeMap::new();
    let mut rel_ends: BTreeMap<RowKey<'_>, serde_json::Value> = BTreeMap::new();

    let mut type_ever_functional: BTreeSet<RowKey<'_>> = BTreeSet::new();

    for &o in &sorted {
        let Some(entity) = o.entity() else { continue };
        let Some(payload) = o.payload_obj() else { continue };
        let key = (o.scope.as_str(), entity);
        match o.kind.as_str() {
            "relationship.set" => {
                let clocks = rel_clocks.entry(key).or_default();
                let mut subset = serde_json::Map::new();
                if let Some(t) = payload.get("type_id").filter(|v| v.is_string()) {
                    subset.insert("type_id".into(), t.clone());
                }
                if let Some(e) = payload.get("ends").filter(|v| v.is_array()) {
                    subset.insert("ends".into(), e.clone());
                }
                for (k, v) in crate::lww::apply_fields(clocks, o.hlc, &subset) {
                    if k == "type_id"
                        && let Some(s) = v.as_str()
                    {
                        rel_type_ids.insert(key, s.to_string());
                    } else if k == "ends" {
                        rel_ends.insert(key, v);
                    }
                }
            }
            "reltype.set" if crate::identity::reltype_fields_are_functional(payload) => {
                type_ever_functional.insert(key);
            }
            _ => {}
        }
    }

    // Pass 2: derive capabilities per IDENTITY §11.1.
    let mut needed: BTreeSet<&'static str> = BTreeSet::new();
    let mut add = |cap: &'static str| {
        if enabled_caps.contains(&cap) {
            needed.insert(cap);
        }
    };

    for &o in &sorted {
        let acct = o.scope.strip_prefix("account:");
        let payload = o.payload_obj();
        match o.kind.as_str() {
            "key.root" => add(CAP_SEAL1),
            "remap.create" => {
                add(CAP_IDENT2);
                if payload.and_then(|p| p.get("maintainer")).is_some_and(|v| !v.is_null()) {
                    add(CAP_IDENT4M);
                }
            }
            "remap.reverse" => add(CAP_IDENT2),
            "card.set" => {
                if payload.and_then(|p| p.get("selector")).is_some_and(|v| !v.is_null()) {
                    add(CAP_IDENT2);
                }
            }
            "front.review_resolve" => {
                if o.v >= 2 {
                    add(CAP_IDENT3);
                }
            }
            "front.change" => {
                if o.v >= 3 {
                    add(CAP_IDENT6);
                } else if o.v == 2 || payload.and_then(|p| p.get("replaces")).is_some_and(|v| !v.is_null()) {
                    add(CAP_IDENT3);
                }
            }
            "front.lock" => add(CAP_IDENT6),
            "front.define" => {
                if o.v >= 2 {
                    add(CAP_IDENT6);
                }
            }
            "system.set" => {
                if payload.and_then(|p| p.get("time_rules")).is_some_and(|v| !v.is_null()) {
                    add(CAP_IDENT4);
                }
            }
            "member.set" | "member.create" | "state.set" | "state.create" => {
                if payload.and_then(|p| p.get("composition")).is_some_and(|v| !v.is_null()) {
                    add(CAP_IDENT5);
                }
            }
            "pref.set" => {
                let Some(p) = payload else { continue };
                let key = p.get("key").and_then(serde_json::Value::as_str).unwrap_or("");
                let device = p.get("device").and_then(serde_json::Value::as_str).unwrap_or("");
                let val = p.get("value");
                if key == "identity.limit" && val.is_some_and(|v| !v.is_null()) {
                    add(CAP_IDENT1);
                } else if key == "identity.fronting_layers" {
                    // D-260: narrower than default (omits "front" or "cocon") sets ident1;
                    // wider or null sets no capability.
                    if let Some(arr) = val.and_then(serde_json::Value::as_array) {
                        let has_front = arr.iter().any(|x| x.as_str() == Some("front"));
                        let has_cocon = arr.iter().any(|x| x.as_str() == Some("cocon"));
                        if !has_front || !has_cocon {
                            add(CAP_IDENT1);
                        }
                    }
                } else if key == "identity.holds_on" && device.is_empty() && val.is_some_and(|v| *v == true) {
                    add(CAP_IDENT3);
                } else if key == "identity.hold_late" && val.is_some_and(|v| *v == true) {
                    add(CAP_IDENT6);
                } else if key.starts_with("chat_exclude:")
                    && val.is_some_and(|v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
                {
                    add(CAP_IDENT4);
                }
            }
            "reltype.set" => {
                let (Some(acct), Some(entity), Some(p)) = (acct, o.entity(), payload) else { continue };
                // I6: a `state` end on reltype.set sets ident6.
                if let Some(ends_obj) = p.get("ends").and_then(serde_json::Value::as_object)
                    && ends_obj.values().any(|kinds| {
                        kinds.as_array().is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some("state")))
                    })
                {
                    add(CAP_IDENT6);
                }
                if crate::identity::payload_enables_see_messages(p, true) {
                    add(CAP_IDENT4);
                }
                if crate::identity::is_contains_type(acct, entity) {
                    // Every accepted patch, not the final fold: a change to the Contains template
                    // needs ident4 even once it is reverted, so live prefixes, backfill and replay
                    // all agree (R2a1 r2, Astra M2). Split patches of the template itself match.
                    if !crate::identity::contains_type_matches_template(p) {
                        add(CAP_IDENT4);
                    }
                } else if crate::identity::reltype_fields_are_functional(p) {
                    add(CAP_IDENT4);
                }
            }
            "relationship.set" => {
                let (Some(acct), Some(entity), Some(p)) = (acct, o.entity(), payload) else { continue };
                let row_key = (o.scope.as_str(), entity);
                // I6: a `state` end on relationship.set sets ident6.
                if p.get("ends")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|arr| arr.iter().any(|e| e.get("kind").and_then(|v| v.as_str()) == Some("state")))
                {
                    add(CAP_IDENT6);
                }
                // D-536: relationship.set v3 (`"inherit"`) sets ident4.
                if o.v >= 3 || crate::identity::payload_has_inherit(&o.payload) {
                    add(CAP_IDENT4);
                }
                if crate::identity::payload_enables_see_messages(p, false) {
                    add(CAP_IDENT4);
                }
                let type_id = p
                    .get("type_id")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| rel_type_ids.get(&row_key).map(String::as_str));
                let has_effect_key = crate::identity::EFFECT_KEYS.iter().any(|k| p.contains_key(*k));
                let has_non_see_msg_effect =
                    crate::identity::EFFECT_KEYS.iter().filter(|k| **k != "see_messages").any(|k| p.contains_key(*k));
                let has_ident4_row_field = ["since_at", "until_at", "condition", "priority", "supersedes"]
                    .iter()
                    .any(|k| p.get(*k).is_some_and(|v| !v.is_null()));

                if let Some(tid) = type_id {
                    if crate::identity::is_contains_type(acct, tid) {
                        if has_non_see_msg_effect {
                            add(CAP_IDENT1);
                        }
                        if has_ident4_row_field {
                            add(CAP_IDENT4);
                        }
                        // Only the stable bridge is what a pref-only reader sees: any other Contains
                        // row, at any id or of any other shape, needs ident1 (R2a1 r2, Astra H3;
                        // r4, Astra High).
                        let ends = p.get("ends").or_else(|| rel_ends.get(&row_key));
                        if ends.is_some()
                            && !crate::identity::is_stable_bridge(
                                acct,
                                entity,
                                Some(tid),
                                crate::identity::RowEnds::Raw(ends),
                            )
                        {
                            add(CAP_IDENT1);
                        }
                        // A sourced write that is no pref copy is a link control in projection
                        // and the resolver: it can point the bridge away from the pref, which a
                        // pref-only reader would still follow (R2a1 r5, Astra).
                        if crate::identity::is_sourced_link_control(o) {
                            add(CAP_IDENT1);
                        }
                    } else {
                        let ty_functional = crate::identity::is_functional_template(acct, tid)
                            || type_ever_functional.contains(&(o.scope.as_str(), tid));
                        if has_effect_key || has_ident4_row_field || ty_functional {
                            add(CAP_IDENT4);
                        }
                    }
                } else {
                    // Sparse patch whose prefix lacked `type_id`: fail safe on ident4 fields/effects.
                    if has_effect_key || has_ident4_row_field {
                        add(CAP_IDENT4);
                    }
                }
            }
            _ => {}
        }
    }

    needed.into_iter().map(str::to_string).collect()
}

/// The code of a refusal, and the `welcome.read_only` value, of a device below what its account
/// needs (ENCRYPTION §9.1, IDENTITY §11.2).
pub const UPGRADE_REQUIRED: &str = "upgrade_required";

/// The text of an `upgrade_required` refusal (ENCRYPTION §9.1: what today's clients show in Sync
/// issues). One text, so the server and the access reference say the same.
pub const UPGRADE_REQUIRED_TEXT: &str = "Update Chorus to keep syncing this chat";

/// The same for a device that only lacks its account's identity level (IDENTITY §11.2): it still
/// receives everything.
pub const UPGRADE_LEVEL_TEXT: &str = "Update Chorus to keep switching and posting";

/// Whether a device stating `caps` meets every capability `needs` names (`needs ⊆ caps`, §9.1):
/// the one answer to "is this device below its account's gate". Exact names, no ordering.
pub fn gates_met<C: AsRef<str>, N: AsRef<str>>(caps: &[C], needs: &[N]) -> bool {
    needs.iter().all(|n| caps.iter().any(|c| c.as_ref() == n.as_ref()))
}

/// The one `welcome.read_only` value: `"upgrade_required"` wins over `"suspended"` when both apply,
/// and `None` means the account may write. One function, so every welcome builder agrees.
pub fn read_only_value(upgrade_required: bool, suspended: bool) -> Option<&'static str> {
    if upgrade_required {
        Some(UPGRADE_REQUIRED)
    } else if suspended {
        Some("suspended")
    } else {
        None
    }
}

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
    /// The account the server says this device syncs as (each `welcome`).
    fn set_account(&mut self, _account: &str) {}
    /// Insert a server-confirmed op, replacing a local copy with the same id.
    fn put_remote(&mut self, op: Op);
    /// Mark an op confirmed with the server's stamp. An ack that names no batch this connection
    /// has in flight: it never settles a protected restore copy ([`ClientStore::ack_sent`]).
    fn ack(&mut self, id: &str, stamp: &Stamp);
    /// Move a pending op to "sync issues" (it stays out of projections and digests). Like
    /// [`ClientStore::ack`], it never answers a protected restore copy.
    fn reject(&mut self, id: &str, error: AckError);
    /// Upgrade recovery (IDENTITY §11.2, D-185): every op refused [`UPGRADE_REQUIRED`] is on its way
    /// again, by `(HLC, id)`, as it was made: same id, payload, time and `seen_seq`. No other refusal is
    /// touched, and nothing the person dismissed comes back (its op is gone and its tombstone stands).
    /// Refusals an older build saved are the same rows. Called when a welcome says the device may write.
    fn relist_upgraded(&mut self) {}
    /// [`ClientStore::ack`] from the ack of a batch: `sent` is how this connection's in-flight batch
    /// carried `id` (`None`: the batch is not in flight here, or does not carry `id` — a stale,
    /// replayed or unsolicited answer). A protected restore copy (D-488) takes only the ack of the
    /// restore batch that carried exactly the record it holds, and then awaits the canonical
    /// record ([`MemStore::awaiting_canonical`]); a store without receipts keeps the default.
    fn ack_sent(&mut self, id: &str, stamp: &Stamp, _sent: Option<Sent<'_>>) {
        self.ack(id, stamp)
    }
    /// [`ClientStore::reject`] from the ack of a batch, under [`ClientStore::ack_sent`]'s match.
    fn reject_sent(&mut self, id: &str, error: AckError, _sent: Option<Sent<'_>>) {
        self.reject(id, error)
    }
    /// Whether an answer of a batch (`sent` as in [`ClientStore::ack_sent`]) may change anything of
    /// `id`: its hold, its retry counters or its row (r16). A pending protected restore copy takes
    /// only the answer of the restore batch that carried exactly it; any other answer is checked
    /// here first, before the engine touches a deadline, so a stale retry can't hold it (and make it
    /// cancellable) and a stale success can't clear its hold. A store without receipts keeps the default.
    fn takes_answer(&self, _id: &str, _sent: Option<Sent<'_>>) -> bool {
        true
    }
    /// Pending ops excluding `skip`: new local ops in creation order (`restore == false`) or
    /// ops being restored to the server after a restore (`restore == true`).
    fn pending(&self, skip: &BTreeSet<String>, limit: usize, restore: bool) -> Vec<Op>;
    /// [`ClientStore::pending`] as complete records, receipt-bearing restore copies included: what a
    /// record-aware pump ([`Egress::Records`]) freezes into a batch (D-488). A store that holds no
    /// receipts keeps the default.
    fn pending_record_page(&self, skip: &BTreeSet<String>, limit: usize, restore: bool) -> Vec<Record> {
        self.pending(skip, limit, restore).into_iter().map(Record::Unsigned).collect()
    }
    /// Those of `ids` that are still unsent **new** ops, in the order of `ids`: the rest of a unit
    /// the pump met in the outbox (SYNC §6.5). A store with an index answers by id.
    fn pending_unit(&self, ids: &[String]) -> Vec<Record> {
        let mut by_id: BTreeMap<String, Record> = self
            .pending_record_page(&BTreeSet::new(), usize::MAX, false)
            .into_iter()
            .filter(|r| ids.contains(&r.id))
            .map(|r| (r.id.clone(), r))
            .collect();
        ids.iter().filter_map(|id| by_id.remove(id)).collect()
    }
    /// The `(table, entity)` each unsent **new** op of this device brings into being, with its op id,
    /// in creation order: what the send-ordering rule needs to see without depending on the order of
    /// the outbox (`ClientEngine::pump`, SYNC §6.5). Read once per pump. The restore copies are not
    /// here: they are [`ClientStore::restoring_creates`], indexed once per connection.
    fn pending_creates(&self) -> Vec<(String, Dep)> {
        self.pending(&BTreeSet::new(), usize::MAX, false)
            .into_iter()
            .filter_map(|o| created_dep(&o).map(|dep| (o.id.clone(), dep)))
            .collect()
    }
    /// The `(table, entity)` each unaccepted **restore copy** (SYNC §7.3) creates, with its op id. A
    /// restoring create is on its way like a new one, so whatever names it waits for it — a new op
    /// and another restore copy alike. The engine indexes this once per connection, and again only
    /// when [`ClientStore::restore_version`] says copies were added, never on every pump.
    fn restoring_creates(&self) -> Vec<(String, Dep)> {
        self.pending(&BTreeSet::new(), usize::MAX, true)
            .into_iter()
            .filter_map(|o| created_dep(&o).map(|dep| (o.id.clone(), dep)))
            .collect()
    }
    /// Changes whenever ops are added to the restoring set (a demotion, a reload of the saved
    /// outbox, a copy loaded or taken over): the engine rebuilds its index of
    /// [`ClientStore::restoring_creates`] when it does. Removals need no change — every use of the
    /// index asks [`ClientStore::unaccepted`] first. A store that never restores keeps the default.
    fn restore_version(&self) -> u64 {
        0
    }
    /// How many ops of this device are still on their way, in **both** queues: new ops and restore
    /// copies (r7 O10). The one count of "what is left": the hello's `outbox` (a device is back
    /// after a restore only when it is zero, SYNC §7.3) and the replica's pending count use it.
    fn outbox_len(&self) -> usize {
        let none = BTreeSet::new();
        self.pending(&none, usize::MAX, false).len() + self.pending(&none, usize::MAX, true).len()
    }
    /// Whether `id` is an op of this device still on its way: in the outbox (new or restoring), not
    /// accepted, not refused, not dropped. What a recorded creator is checked against before it may
    /// hold anything (an acked, refused, forgotten, pulled or cancelled one never does).
    fn unaccepted(&self, id: &str) -> bool;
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
    /// The digest the scope would have after [`ClientStore::evict`] with `keep`: its confirmed
    /// ops among `keep`. A repair sweeps only when this equals the server's digest (SYNC §6.5).
    fn digest_kept(&self, scope: &str, keep: &BTreeSet<String>) -> Digest;
    /// Whether a restore copy is still on its way (the restore window is open, D-467): the first
    /// one the restore walk yields, not a count.
    fn restore_pending(&self) -> bool {
        !self.pending(&BTreeSet::new(), 1, true).is_empty()
    }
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
    // Empty strings are not ids: a malformed or legacy payload (`{"target_id": "", "post_id": p}`)
    // must fall through to the next key (or `own`), never short-circuit on `Some("")`.
    let p_str = |key: &str| op.payload.get(key).and_then(serde_json::Value::as_str).filter(|s| !s.is_empty());
    add(&mut out, "message", p_str("parent_message_id"));
    // the message-reference fields come from their one list (D-443); a post's `reply_to` names a post
    for key in op::REFERENCE_KEYS {
        let table = if key == "reply_to" && op.kind.starts_with("post.") { "post" } else { "message" };
        add(&mut out, table, p_str(key));
    }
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

/// The `(table, entity)` an op brings into being for send ordering, or `None`: a create or append
/// ([`op::creates_for_send`]), or a `set` on a table whose only writes are upserts — the first set
/// makes the row. This is the one answer to "which `(table, entity)` does this op create" (D-443):
/// `ClientEngine::pump` and `ClientStore::parent_state` (through `MemStore::table_dep_state` and
/// the load test's `Lite`) both read it, so an upsert-only parent that is refused reads `Rejected`
/// rather than `Unknown`. Anchored to the D-443 classifiers (`op::creates` / `op::set_upserts`),
/// never a payload walk of its own.
pub fn created_dep(op: &Op) -> Option<Dep> {
    if !op::creates_for_send(op) {
        return None;
    }
    let table = op::spec(&op.kind)?.table;
    let id = op.entity().filter(|id| !id.is_empty())?;
    Some(Dep { table, id: id.to_string() })
}

/// [`created_dep`] restricted to stored creates and appends ([`op::creates`]): what the server's
/// same-batch hold may propagate (ACCESS §3.1, SYNC §6.5). A `channel.set` held for its avatar
/// must never hold the ops after it, so the hold does not use the upsert-only part of the send
/// rule; a thin wrapper of [`created_dep`], never a second projection of its own.
pub fn stored_dep(op: &Op) -> Option<Dep> {
    if op::creates(op) { created_dep(op) } else { None }
}

/// The `(table, entity)` row an op writes as its own: what it creates ([`stored_dep`], never a
/// second derivation of it), or — for an edit, delete or other op on a row that already exists —
/// the row `op.entity()` names, in the table that entity lives in ([`entity_table`]). The one
/// answer to "which row does this op write" (D-443), used by `restore::allowed` to find both the
/// creator and the deletes of an entity it is asked to restore. Payload-keyed kinds (`reaction.*`,
/// `read.*`, …) write no row of their own, and say so.
pub(crate) fn written_dep(op: &Op) -> Option<Dep> {
    if op::creates(op) {
        return stored_dep(op);
    }
    let id = op.entity().filter(|id| !id.is_empty())?;
    Some(Dep { table: entity_table(op)?, id: id.to_string() })
}

/// Who still has to create each `(table, entity)` pair (SYNC §6.5): what the send-ordering rule
/// checks every candidate against, for both queues of the outbox.
#[derive(Debug, Default)]
struct Creators {
    /// The new outbox's creating ops, by the pair they create: read from
    /// [`ClientStore::pending_creates`] at the start of every pump, so never stale.
    new: BTreeMap<Dep, Vec<String>>,
    /// The restore copies' creating ops, by the pair they create, with the
    /// [`ClientStore::restore_version`] they were read at: indexed once per connection (and again
    /// only when copies are added), so a 40 000-op restore is not re-classified on every pump of its
    /// drain. A copy that has gone since (acked, refused, pulled, forgotten, cancelled) is dropped the
    /// first time a check meets it: every hit asks [`ClientStore::unaccepted`] first, so an entry
    /// can never hold anything after its op left.
    restore: Option<(u64, BTreeMap<Dep, BTreeSet<String>>)>,
}

impl Creators {
    /// Read what the outbox's pending ops create: the new outbox every time, the restore copies
    /// when the store says they changed (or nothing has been indexed on this connection). Returns
    /// how many new and how many restoring creates it classified.
    fn refresh(&mut self, store: &dyn ClientStore) -> (usize, usize) {
        self.new.clear();
        let creates = store.pending_creates();
        let seen = creates.len();
        for (id, dep) in creates {
            self.new.entry(dep).or_default().push(id);
        }
        let version = store.restore_version();
        let mut restoring = 0;
        if self.restore.as_ref().is_none_or(|(at, _)| *at != version) {
            let mut index: BTreeMap<Dep, BTreeSet<String>> = BTreeMap::new();
            for (id, dep) in store.restoring_creates() {
                restoring += 1;
                index.entry(dep).or_default().insert(id);
            }
            self.restore = Some((version, index));
        }
        (seen, restoring)
    }

    /// Whether an unaccepted op other than `me` creates `dep` — `"poll"` matching a `"message"` or
    /// `"post"`, as [`Dep::matches_table`] says — and if so whether that creator is out of this
    /// queue's hands (`true`: in flight or held, in `taken`, or for a new op a restore copy, which
    /// never waits for a new op) or only unsent in the same queue (`false`: a chain, or a cycle).
    ///
    /// A restore copy (`restore`) waits only for restore copies: it was accepted once, after its
    /// parents, which are on the server or in the restore set. So the two queues never wait on each
    /// other in a cycle, and a new op waiting on a restore copy is never cycling.
    fn waits_on(
        &mut self,
        dep: &Dep,
        me: &str,
        restore: bool,
        taken: &BTreeSet<String>,
        store: &dyn ClientStore,
    ) -> Option<bool> {
        let holders = self.holders(dep, me, restore, store);
        if holders.is_empty() {
            return None;
        }
        // a new op waiting on a restore copy waits on the other queue: never a cycle
        Some(holders.iter().any(|(id, copy)| (*copy && !restore) || taken.contains(id)))
    }

    /// The unaccepted ops other than `me` that create `dep` and that an op of this queue waits for,
    /// each with whether it is a restore copy: the restore copies (checked against the store, and
    /// dropped from the index once gone) and, for a new op, the new outbox's creators.
    fn holders(&mut self, dep: &Dep, me: &str, restore: bool, store: &dyn ClientStore) -> Vec<(String, bool)> {
        let tables: &[&'static str] =
            if dep.table == "poll" { &["poll", "message", "post"] } else { std::slice::from_ref(&dep.table) };
        let mut out = Vec::new();
        for &table in tables {
            let key = Dep { table, id: dep.id.clone() };
            if let Some((_, index)) = self.restore.as_mut()
                && let Some(ids) = index.get_mut(&key)
            {
                ids.retain(|id| store.unaccepted(id));
                out.extend(ids.iter().filter(|c| *c != me).map(|c| (c.clone(), true)));
                if ids.is_empty() {
                    index.remove(&key);
                }
            }
            if !restore && let Some(ids) = self.new.get(&key) {
                out.extend(ids.iter().filter(|c| *c != me).map(|c| (c.clone(), false)));
            }
        }
        out
    }

    /// The first entity `op` names that an unaccepted op still has to create, if any — one whose
    /// creator is out of this queue's hands first — and whether it is ([`Creators::waits_on`]). An
    /// op never waits for the entity it creates itself, not even an upsert `set` whose `deps`
    /// include its own row.
    fn blocker(
        &mut self,
        op: &Op,
        restore: bool,
        taken: &BTreeSet<String>,
        store: &dyn ClientStore,
    ) -> Option<(Dep, bool)> {
        self.blocker_outside(op, restore, taken, store, &BTreeSet::new())
    }

    /// [`Creators::blocker`], not counting what the ops in `unit` create: an op of a unit (SYNC
    /// §6.5) rides in the same batch as the op of that unit that creates what it names, since the
    /// server takes the unit whole or not at all.
    fn blocker_outside(
        &mut self,
        op: &Op,
        restore: bool,
        taken: &BTreeSet<String>,
        store: &dyn ClientStore,
        unit: &BTreeSet<String>,
    ) -> Option<(Dep, bool)> {
        let own = created_dep(op);
        let mut first: Option<(Dep, bool)> = None;
        for dep in deps(op) {
            if Some(&dep) == own.as_ref() {
                continue;
            }
            let wait = if unit.is_empty() {
                self.waits_on(&dep, &op.id, restore, taken, store)
            } else {
                let holders: Vec<(String, bool)> = self
                    .holders(&dep, &op.id, restore, store)
                    .into_iter()
                    .filter(|(id, _)| !unit.contains(id))
                    .collect();
                (!holders.is_empty())
                    .then(|| holders.iter().any(|(id, copy)| (*copy && !restore) || taken.contains(id)))
            };
            match wait {
                Some(true) => return Some((dep, true)),
                Some(false) if first.is_none() => first = Some((dep, false)),
                _ => {}
            }
        }
        first
    }
}

/// The most ops one unit may hold (SYNC §6.5): far below [`BATCH_OPS`], so a unit always fits in a
/// batch of its own.
pub const MAX_UNIT: usize = 64;

/// The largest sync message the server reads (its WebSocket cap): a push over it is never read.
pub const MESSAGE_MAX_BYTES: usize = 8 << 20;

/// What the pump puts in one push, in encoded ops (SYNC §4: ≤ 500 ops or 1 MB per batch). An op
/// that would take a batch past it opens the next one; a unit heavier than it goes alone.
pub const BATCH_BYTES: usize = 1 << 20;

/// The most a unit may weigh, its ops encoded as they are sent (each naming the whole unit): it
/// must go in one push, so it stays under [`MESSAGE_MAX_BYTES`] with 2 MiB to spare for the frame
/// and a receipt per op. A heavier unit is refused when it is made, and one an older build queued
/// is refused on the device (Astra d547 H3).
pub const UNIT_MAX_BYTES: usize = 6 << 20;

/// The encoded size of `v` as it is sent (JSON), counted without keeping the text.
pub fn wire_bytes<T: Serialize + ?Sized>(v: &T) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 += b.len();
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut c = Count(0);
    match serde_json::to_writer(&mut c, v) {
        Ok(()) => c.0,
        Err(_) => usize::MAX,
    }
}

/// The text a unit too heavy to send is refused with, on the device and when it is made: a
/// sentence the person reads as it is.
pub const UNIT_TOO_LARGE_TEXT: &str =
    "This change is too large to send in one piece. Make the text in it shorter and try again.";

/// The code of an op held because an op of its unit has to wait ([`unit_answers`]).
pub const UNIT_WAITING: &str = "unit_waiting";
/// The code of an op refused because an op of its unit was refused for good ([`unit_answers`]).
pub const UNIT_REFUSED: &str = "unit_refused";
/// The code of a unit of the wrong shape, or a run naming an op twice ([`unit_refusal`]).
pub const BAD_UNIT: &str = "bad_unit";
/// The code of a unit that did not arrive whole ([`unit_refusal`]).
pub const INCOMPLETE_UNIT: &str = "incomplete_unit";

/// The answers to a unit's ops (D-547): `Ok` when every op was taken, else `Err` with every op of
/// the unit answered as one (the one place that decides it, for the server and [`MemServer`]).
///
/// The first op refused for good decides, else the first held one. That op, and any other op
/// refused for good on its own, keeps its own answer. Every other op is refused `unit_refused`, or
/// held `unit_waiting` for the same wait: never the trigger's own code, since a device judges some
/// codes per op (an `unknown_parent` hold expires by the op's own parents) and would refuse a
/// companion apart from its unit. The one exception is [`UPGRADE_REQUIRED`], which every op of the
/// unit is refused with, so the upgrade's recovery (D-528) brings the whole unit back; any other
/// refusal for good decides before it, since the unit can never go then (Helium r3 #1).
///
/// `before` names the ops of the unit that were stored before this push (a duplicate answered
/// with its stored stamp): a rollback cannot take them back, so they keep that answer (Astra d547
/// M5).
pub fn unit_answers(results: Vec<AckResult>, before: &BTreeSet<String>) -> Result<Vec<AckResult>, Vec<AckResult>> {
    let first = |pick: &dyn Fn(&AckError) -> bool| {
        results.iter().find_map(|r| r.error.as_ref().filter(|e| pick(e)).map(|e| (r.id.clone(), e.clone())))
    };
    let deciding = first(&|e| !e.retry && e.code != UPGRADE_REQUIRED)
        .or_else(|| first(&|e| !e.retry))
        .or_else(|| first(&|_| true));
    let Some((by, error)) = deciding else {
        return Ok(results);
    };
    Err(results
        .into_iter()
        .map(|r| {
            if r.id == by || r.error.as_ref().is_some_and(|e| !e.retry) || before.contains(&r.id) {
                return r;
            }
            if error.retry {
                let wait = error.retry_after_ms.unwrap_or(30_000);
                AckResult::later(
                    r.id,
                    UNIT_WAITING,
                    format!("A change it goes with has to wait: {}", error.message),
                    wait,
                )
            } else {
                AckResult::err(
                    r.id,
                    if error.code == UPGRADE_REQUIRED { UPGRADE_REQUIRED } else { UNIT_REFUSED },
                    format!("A change it goes with was refused: {}", error.message),
                    false,
                )
            }
        })
        .collect())
}

/// Why a unit that arrived (`run`: its ops in this push, all naming the same unit) is refused before
/// any op of it is tried (D-547), or `None`: the one check for the server and [`MemServer`] (D-443).
/// Its shape first, before anything is looked up (Helium r2 M5): 2..=[`MAX_UNIT`] different ids,
/// each op's own among them (`bad_unit`). Then each op it names that is not in `run` must be stored
/// already, as `stored` says: only the pushing account's own ops count, so naming another account's
/// op is answered as naming none (Helium r2 H1) (`incomplete_unit`). A run naming an op twice is
/// `bad_unit` too, before any lookup.
pub fn unit_refusal<E>(
    run: &[Op],
    mut stored: impl FnMut(&str) -> Result<bool, E>,
) -> Result<Option<Vec<AckResult>>, E> {
    let refuse = |code: &str, message: String| {
        run.iter().map(|o| AckResult::err(o.id.clone(), code, message.clone(), false)).collect::<Vec<_>>()
    };
    if let Some(e) = run.iter().find_map(|o| op::unit_shape(o).err()) {
        return Ok(Some(refuse(BAD_UNIT, e.to_string())));
    }
    let Some(unit) = run.first().map(|o| &o.unit) else {
        return Ok(None);
    };
    let here: BTreeSet<&str> = run.iter().map(|o| o.id.as_str()).collect();
    if here.len() != run.len() {
        // an op of it twice: a run is never longer than its unit (Astra d547 L6)
        return Ok(Some(refuse(BAD_UNIT, "an op of this change came twice".into())));
    }
    for id in unit.iter().filter(|id| !here.contains(id.as_str())) {
        if !stored(id)? {
            return Ok(Some(refuse(INCOMPLETE_UNIT, "the rest of this change did not arrive with it".into())));
        }
    }
    Ok(None)
}

/// The refusal of an op whose id another account's stored op already has (Astra d547 H1): what
/// both servers answer once every other check has passed, where the op would be stored. It names
/// no other op.
pub fn id_unusable(kind: &str) -> String {
    format!("{kind} can't be applied: {ID_UNUSABLE}")
}

/// Why [`id_unusable`] refuses, as the server's `unprocessable` ack words it after the kind.
pub const ID_UNUSABLE: &str = "this id can't be used, make the change again";

/// What the pump may do with a unit it met in the outbox ([`ClientEngine::fill_batch`]).
enum UnitStep {
    /// Every op of it may go now: these, in the order they were made.
    Go(Vec<Record>),
    /// One of them waits on an op outside the unit that is not accepted yet (`Some`), or is in
    /// flight or held (`None`): none of them goes.
    Wait(Option<(Dep, bool)>),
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

/// One push batch on its way.
#[derive(Debug)]
struct Flight {
    /// (op id, scope) of the ops it carries.
    ids: Vec<(String, String)>,
    /// The records as the pump froze them, in the order of `ids`: what an answer of this batch
    /// answers ([`Sent::frozen`]). A legacy batch keeps them too, though its ops go out bare and
    /// unsigned: a protected unsigned copy replaced under its id while the batch was in flight is not
    /// what the server answered (r16).
    frozen: Arc<[Record]>,
    /// The batch went out as a [`RecordPush`] ([`ClientEngine::in_flight_records`]).
    records_on_wire: bool,
    /// A reconcile re-push of restore copies (SYNC §7.3).
    restore: bool,
}

/// How an in-flight batch of this connection carried one op: what an ack of it answers (D-488
/// phase 2C, [`ClientStore::ack_sent`]).
#[derive(Clone, Copy, Debug)]
pub struct Sent<'a> {
    /// The batch was a restore push.
    pub restore: bool,
    /// The record as the pump froze it when it filled the batch (a legacy batch's too); `None` only
    /// when no copy was kept.
    pub frozen: Option<&'a Record>,
}

/// Device-side sync state machine. Feed it events; send the frames it returns.
#[derive(Debug)]
pub struct ClientEngine {
    pub device_id: String,
    pub state: ClientState,
    /// batch → what it carries
    in_flight: HashMap<String, Flight>,
    next_batch: u64,
    pub last_offset_ms: i64,
    /// Scopes whose digest check failed and are being re-pulled.
    pub repairs: u64,
    pub account_id: Option<String>,
    /// The last welcome's `read_only` (D-167): what the UI shows instead of letting the person write
    /// into a suspension or an outdated device. `None`: writes are allowed.
    read_only: Option<String>,
    /// Scopes being re-pulled after a digest mismatch, with the ids the re-pull has delivered so
    /// far: at the next `caught` for the scope, confirmed ops not among them are swept (the
    /// account may no longer see them, e.g. it lost `view` on a channel).
    repairing: HashMap<String, BTreeSet<String>>,
    /// Repairs started per scope on this connection since its digests last agreed, against
    /// [`REPAIR_ATTEMPTS`].
    repair_attempts: HashMap<String, u8>,
    /// How many `caught`s of the engine's own are still due per scope on this connection: the
    /// welcome's catch-up (or the reconcile's pulls), a repair, a scope added, a check, "Sync
    /// everything now". A `caught` carries no request id, so any `caught` of the scope answers the
    /// oldest: one that comes after a request compares the digest the device then has, which is
    /// what the request asked. Only a sweep needs to know more, and it lands on the digest instead
    /// ([`ClientEngine::settle_caught`]).
    pulls_out: BTreeMap<String, u32>,
    /// Scopes whose `caught` came while a restore copy was pending (D-467): nothing was compared,
    /// repaired or swept. When the restore window closes each gets one check from its cursor
    /// ([`ClientEngine::after_restore`]).
    deferred: BTreeSet<String>,
    /// Keep only message-family ops written since this time (SYNC §6.5), `None`: everything.
    /// Takes effect at the next connect.
    pub window: Option<i64>,
    /// The lock generation the hello carries (a web tab, D-481); `None`: not fenced.
    pub fence: Option<u64>,
    /// The capabilities the hello states (`hello.caps`, ENCRYPTION §9.1): what the host sets. No
    /// host sets [`CAP_SEAL1`] before its sealing build (E2c, E2d).
    pub caps: Vec<String>,
    /// Ops the server asked to get again later (slow mode, D-076): op id → device time (ms) it
    /// may be sent again. [`ClientEngine::pump`] skips them until then; `now` is the device
    /// time of the latest event, set by the caller (`Replica::on_frame`, `tick`, `create`).
    pub held: BTreeMap<String, i64>,
    /// Pending ops (of either queue) this engine found waiting on an entity it has not had
    /// accepted, with the `(table, entity)` dependency that blocks each and whether the op is a
    /// restore copy. They are skipped without spending the scan budget, so a head of blocked ops
    /// cannot starve the outbox behind them; an entry goes when its blocker is no longer
    /// unaccepted. Bounded by the outbox (one entry per waiting op).
    blocked_pending: BTreeMap<String, (Dep, bool)>,
    /// Ops of units the pump found too heavy to send in one push ([`UNIT_MAX_BYTES`], a unit an
    /// older build queued): refused on the device at the next frame, never sent (Astra d547 H3).
    too_heavy: BTreeSet<String>,
    /// Who still has to create what (both queues): see [`Creators`].
    creators: Creators,
    /// Candidate ops the last `pump` examined (tests: the walk's cost, see [`PUMP_SCAN`]).
    #[cfg(test)]
    pub scanned: std::cell::Cell<usize>,
    /// New-outbox creates the last `pump` classified (tests).
    #[cfg(test)]
    pub creates_seen: std::cell::Cell<usize>,
    /// Restore copies classified since the engine was made (tests: each once per connection, not
    /// once per pump, see `a_large_restore_is_classified_once`).
    #[cfg(test)]
    pub restore_classified: std::cell::Cell<usize>,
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
            read_only: None,
            repairing: HashMap::new(),
            repair_attempts: HashMap::new(),
            pulls_out: BTreeMap::new(),
            deferred: BTreeSet::new(),
            window: None,
            fence: None,
            caps: Vec::new(),
            held: BTreeMap::new(),
            blocked_pending: BTreeMap::new(),
            too_heavy: BTreeSet::new(),
            creators: Creators::default(),
            #[cfg(test)]
            scanned: std::cell::Cell::new(0),
            #[cfg(test)]
            creates_seen: std::cell::Cell::new(0),
            #[cfg(test)]
            restore_classified: std::cell::Cell::new(0),
            unknown_parent_since: BTreeMap::new(),
            unknown_parent_retries: BTreeMap::new(),
            now: 0,
        }
    }

    pub fn on_connect(&mut self, store: &mut dyn ClientStore, clock: ClockReading, token: &str) -> Frame {
        self.state = ClientState::AwaitWelcome;
        self.in_flight.clear();
        // the restore copies are indexed again on every connection (SYNC §6.5)
        self.creators.restore = None;
        // what the window left behind goes before the digests are taken, unless a restore copy is
        // pending: nothing local is deleted then (D-467), and the trim runs when the window closes
        if let Some(w) = self.window
            && !store.restore_pending()
        {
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
            outbox: store.outbox_len(),
            window: self.window,
            fence: self.fence,
            caps: self.caps.clone(),
        }
    }

    pub fn on_disconnect(&mut self) {
        self.state = ClientState::Disconnected;
        self.in_flight.clear(); // unacked ops are simply re-sent next time
        self.pulls_out.clear();
    }

    /// Push pending ops if there's room in the pipeline.
    ///
    /// Ops go in creation order, and an op that *names something an earlier op of this device has
    /// not had accepted yet* waits for it (SYNC §6.5). That is what keeps a dependent write from
    /// being refused for good when its parent is held: a reaction to a message whose send is held
    /// through a suspension, a send into a channel made offline, a message as a member made
    /// offline. The server refuses such a write (`forbidden`, no retry: the parent is not there and
    /// it cannot know it is on its way), and a refused op is never sent again — so the device must
    /// not send it early. Nothing is lost: once the parent is accepted the dependent goes out.
    ///
    /// The wait is per batch too (see [`ClientEngine::fill_batch`]): a dependent never rides with
    /// the op that creates what it names.
    ///
    /// The legacy contract ([`Egress::Unsigned`]): a receipt-bearing restore copy stays parked.
    pub fn pump(&mut self, store: &dyn ClientStore) -> Vec<Frame> {
        legacy(self.pump_with(store, Egress::Unsigned))
    }

    /// [`ClientEngine::pump`] for a record-aware host ([`Egress::Records`]): every batch is a
    /// [`RecordPush`] of whole records, frozen when it was filled.
    pub fn pump_records(&mut self, store: &dyn ClientStore) -> Vec<Outgoing> {
        self.pump_with(store, Egress::Records)
    }

    /// Whether op `id` is in a push batch that has not been answered yet.
    pub(crate) fn is_in_flight(&self, id: &str) -> bool {
        self.in_flight.values().any(|f| f.ids.iter().any(|(i, _)| i == id))
    }

    /// The records a batch in flight carries, as a record-aware pump froze them; `None` for a
    /// legacy batch or a batch not in flight.
    pub fn in_flight_records(&self, batch: &str) -> Option<&[Record]> {
        let f = self.in_flight.get(batch)?;
        f.records_on_wire.then_some(&*f.frozen)
    }

    pub(crate) fn pump_with(&mut self, store: &dyn ClientStore, egress: Egress) -> Vec<Outgoing> {
        let mut out = Vec::new();
        if self.state != ClientState::Live || self.in_flight.len() >= MAX_IN_FLIGHT {
            return out;
        }
        // held ops whose time has come go out again with the rest
        let now = self.now;
        self.held.retain(|_, until| *until > now);
        // What cannot be named yet, wherever it sits in the outbox: the `(table, entity)` pairs the
        // ops this device has not had accepted yet bring into being — new ones (read every pump)
        // and the copies a restore puts back (SYNC §7.3, indexed once per connection). The rule
        // must not depend on the outbox being in creation order, because a merge after a restart or
        // another tab's list can put a dependent first, and it holds between restore copies as much
        // as for new ops: a restored reaction in the batch after its held restored message would
        // be refused for good (Astra r6 #1).
        let mut creators = std::mem::take(&mut self.creators);
        let (_new_seen, _restore_seen) = creators.refresh(store);
        #[cfg(test)]
        {
            self.creates_seen.set(_new_seen);
            self.restore_classified.set(self.restore_classified.get() + _restore_seen);
        }
        // An entry stays while the dependency it waits on is still unaccepted. The op it belongs
        // to need not create anything itself: a reaction or a read mark waiting on a pending
        // message is exactly the case this map exists for (review round 2, Sol-3). An entry whose
        // op is no longer pending is harmless: it only costs one skipped id until its blocker
        // resolves.
        let none = BTreeSet::new();
        self.blocked_pending.retain(|id, (dep, restore)| creators.waits_on(dep, id, *restore, &none, store).is_some());
        // Ops being restored after a server restore go first, in their own batches.
        for restore in [true, false] {
            while self.in_flight.len() < MAX_IN_FLIGHT {
                // in flight or held, including the batches this pump chose: what they create is out
                // of reach until their ack, so a dependent waits a round trip per level (P-3)
                let taken: BTreeSet<String> = crate::sort::set(
                    self.in_flight
                        .values()
                        .flat_map(|f| f.ids.iter().map(|(id, _)| id.clone()))
                        .chain(self.held.keys().cloned()),
                );
                let (records, cut_short) = self.fill_batch(store, &taken, &mut creators, restore, egress);
                if records.is_empty() {
                    // A walk cut short by PUMP_SCAN with nothing in flight has no ack to resume it
                    // and the host has no timer for it (Astra r6 #3): carry on now. Each call skips
                    // what the last remembered as blocked, so this reads every op at most once.
                    if cut_short && self.in_flight.is_empty() {
                        continue;
                    }
                    break;
                }
                self.next_batch += 1;
                let batch = format!("b{}", self.next_batch);
                let ids = records.iter().map(|o| (o.id.clone(), o.scope.clone())).collect();
                match egress {
                    Egress::Unsigned => {
                        let frozen: Arc<[Record]> = records.clone().into();
                        let ops = records
                            .into_iter()
                            .map(|record| match record {
                                Record::Unsigned(op) => op,
                                Record::WithEvidence(_) => unreachable!("the legacy queue holds no receipts"),
                            })
                            .collect();
                        let flight = Flight { ids, frozen, records_on_wire: false, restore };
                        self.in_flight.insert(batch.clone(), flight);
                        out.push(Frame::Push { batch, ops, restore }.into());
                    }
                    Egress::Records => {
                        let records: Arc<[Record]> = records.into();
                        let flight = Flight { ids, frozen: records.clone(), records_on_wire: true, restore };
                        self.in_flight.insert(batch.clone(), flight);
                        out.push(Outgoing::Push(RecordPush { batch, records, restore }));
                    }
                }
            }
        }
        self.creators = creators;
        out
    }

    /// Up to [`BATCH_OPS`] ops of one queue (new ops, or restore copies when `restore`) that may go
    /// now, walking it in order. An op waits if it names an entity that some op of this device it
    /// has not had accepted yet creates, wherever that op sits: in flight or held (in `taken`), or
    /// still pending anywhere in the outbox — including behind the candidate, which is why the
    /// outbox order cannot decide this ([`Creators::blocker`]). The op's own created entity never
    /// counts (a creating op does not wait for itself). Restore copies obey the same rule against
    /// the other restore copies (Astra r6 #1).
    ///
    /// The wait is what keeps a dependent write from being refused for good: the server refuses an
    /// op whose parent it has not seen (`forbidden`, no retry) and a refused op is never sent again.
    /// It costs one round trip per level of dependency among unsent ops and nothing for independent
    /// ones (SYNC §6.5).
    ///
    /// A blocked op does not consume the batch: it is remembered in `blocked_pending` and skipped on
    /// later calls without being examined again, so a head of blocked ops cannot starve the outbox
    /// behind them. `pending` still walks the outbox to find the ids after the skip set, so one page
    /// request is a pass over it: at most `MAX_IN_FLIGHT` pages per pump, linear in the outbox (a
    /// 10 000-op outbox with 3 000 blocked is four passes of 10 000 id lookups, not quadratic).
    ///
    /// Returns the batch and whether the walk was cut short by [`PUMP_SCAN`] before the end of the
    /// queue: the pump then resumes it at once when nothing is in flight (no ack would come to).
    ///
    /// The batch is whole records as the store held them when they were chosen (D-488): the
    /// dependency rules read only their ops, and a receipt never leaves its body here.
    fn fill_batch(
        &mut self,
        store: &dyn ClientStore,
        taken: &BTreeSet<String>,
        creators: &mut Creators,
        restore: bool,
        egress: Egress,
    ) -> (Vec<Record>, bool) {
        let mut skip = taken.clone();
        skip.extend(self.blocked_pending.keys().cloned());
        let mut chosen: Vec<Record> = Vec::new();
        let mut scanned = 0usize;
        let mut hard_seen = false;
        // Whether the walk reached the end of the outbox: a scan cut short by PUMP_SCAN has not met
        // the creator a dependent may name, so it cannot tell a chain from a cycle below.
        let mut exhausted_all = false;
        // ops of units this walk has already decided on (sent whole, or left to wait whole)
        let mut met: BTreeSet<String> = BTreeSet::new();
        let mut full = false;
        // the encoded bytes of `chosen` ([`BATCH_BYTES`])
        let mut bytes = 0usize;
        while chosen.len() < BATCH_OPS && scanned < PUMP_SCAN && !full {
            let want = BATCH_OPS - chosen.len();
            let page = pending_page(store, &skip, want, restore, egress);
            let n = page.len();
            scanned += n;
            if n == 0 {
                exhausted_all = true;
                break;
            }
            let exhausted = n < want;
            for op in page {
                if met.contains(&op.id) {
                    continue;
                }
                // A unit (SYNC §6.5) goes whole in one batch or waits whole: never the old row's end
                // without the new row, nor a row without its dates. Restore copies carry no unit.
                if !restore && !op.unit.is_empty() {
                    let ids = op.unit.clone();
                    met.extend(ids.iter().cloned());
                    skip.extend(ids.iter().cloned());
                    match self.unit_step(store, &ids, taken, creators) {
                        UnitStep::Wait(Some((dep, out_of_hand))) => {
                            for id in &ids {
                                self.blocked_pending.insert(id.clone(), (dep.clone(), false));
                            }
                            hard_seen |= out_of_hand;
                        }
                        UnitStep::Wait(None) => {}
                        UnitStep::Go(ops) => {
                            let weight: usize = ops.iter().map(wire_bytes).fold(0, usize::saturating_add);
                            if weight > UNIT_MAX_BYTES {
                                // never fits in a push: refused on the device, not sent (Astra d547 H3)
                                self.too_heavy.extend(ids.iter().cloned());
                            } else if !chosen.is_empty()
                                && (chosen.len() + ops.len() > BATCH_OPS || bytes + weight > BATCH_BYTES)
                            {
                                // no room left: this batch closes here, the unit opens the next one
                                // (alone, if it is heavier than a batch)
                                full = true;
                                break;
                            } else {
                                bytes += weight;
                                for o in ops {
                                    self.blocked_pending.remove(&o.id);
                                    chosen.push(o);
                                }
                            }
                        }
                    }
                    if chosen.len() >= BATCH_OPS {
                        break;
                    }
                    continue;
                }
                if let Some((dep, out_of_hand)) = creators.blocker(&op, restore, taken, store) {
                    self.blocked_pending.insert(op.id.clone(), (dep, restore));
                    skip.insert(op.id.clone());
                    hard_seen |= out_of_hand;
                    continue;
                }
                let weight = wire_bytes(&op);
                if !chosen.is_empty() && bytes + weight > BATCH_BYTES {
                    // it opens the next batch
                    full = true;
                    break;
                }
                bytes += weight;
                self.blocked_pending.remove(&op.id);
                skip.insert(op.id.clone());
                chosen.push(op);
                if chosen.len() == BATCH_OPS {
                    break;
                }
            }
            if exhausted {
                exhausted_all = true;
                break;
            }
        }
        // A cycle among pending ops (each names what another creates) cannot resolve by waiting:
        // send one of it and let the server decide (a well-formed client never makes one). Only
        // once the walk has seen the whole queue, though: a scan cut short by PUMP_SCAN may have
        // stopped before the creator of what it saw, and sending a dependent ahead of its parent is
        // refused for good (D1 review, finding 2).
        if chosen.is_empty()
            && !hard_seen
            && exhausted_all
            && let Some(op) = self.break_cycle(store, taken, creators, restore, egress)
        {
            // an op of a unit takes the rest of its unit along, as everywhere else, and none of it
            // goes while one of it is in flight or held
            let ops = if restore || op.unit.is_empty() {
                vec![op]
            } else if op.unit.iter().any(|id| taken.contains(id)) {
                Vec::new()
            } else {
                // a unit `break_cycle` found nothing holds any more: whole, if it can go in a push
                let ops = store.pending_unit(&op.unit);
                if ops.iter().map(wire_bytes).fold(0, usize::saturating_add) > UNIT_MAX_BYTES {
                    self.too_heavy.extend(op.unit.iter().cloned());
                    Vec::new()
                } else {
                    ops
                }
            };
            for o in ops {
                self.blocked_pending.remove(&o.id);
                chosen.push(o);
            }
        }
        #[cfg(test)]
        self.scanned.set(self.scanned.get() + scanned);
        (chosen, !exhausted_all)
    }

    /// Whether the unit `ids` may go now (SYNC §6.5): only when none of its unsent ops is in flight
    /// or held, and none waits on an op outside the unit that is not accepted yet. Its ops that were
    /// answered already (a server before units answered them one by one) are left out.
    fn unit_step(
        &mut self,
        store: &dyn ClientStore,
        ids: &[String],
        taken: &BTreeSet<String>,
        creators: &mut Creators,
    ) -> UnitStep {
        if ids.iter().any(|id| taken.contains(id)) {
            return UnitStep::Wait(None);
        }
        let ops = store.pending_unit(ids);
        let inside: BTreeSet<String> = ops.iter().map(|o| o.id.clone()).collect();
        for o in &ops {
            if let Some(wait) = creators.blocker_outside(o, false, taken, store, &inside) {
                return UnitStep::Wait(Some(wait));
            }
        }
        UnitStep::Go(ops)
    }

    /// The op to send when every unsent op of the queue waits only on unsent ops of the same queue
    /// (O1(b), SYNC §6.5): a member of a true cycle, the earliest of it in queue order — never a
    /// dependent of the cycle (a reaction naming it would be refused for good).
    ///
    /// It re-reads the whole queue against the current state — the walk's view is a snapshot that
    /// grows as this pump chooses batches, and an op remembered as blocked by an earlier pump may
    /// name one that has gone in flight since (that is waiting, not cycling) — and it must reach the
    /// end: a check cut short proves nothing, and nothing in flight would bring another pump (Astra
    /// r6 #3). From the first op it follows "waits for" links (op → an unsent creator of what it
    /// names) until one repeats: every op has such a link, so the walk enters a cycle. This path
    /// runs only when the queue is stuck with nothing on its way.
    fn break_cycle(
        &mut self,
        store: &dyn ClientStore,
        taken: &BTreeSet<String>,
        creators: &mut Creators,
        restore: bool,
        egress: Egress,
    ) -> Option<Record> {
        // the whole queue, in order
        let mut queue: Vec<Record> = Vec::new();
        let mut skip = taken.clone();
        loop {
            let page = pending_page(store, &skip, BATCH_OPS, restore, egress);
            let n = page.len();
            for op in page {
                skip.insert(op.id.clone());
                queue.push(op);
            }
            if n < BATCH_OPS {
                break;
            }
        }
        // A unit (SYNC §6.5) is one node, named by its first id: it waits on what any op of it waits
        // on outside it, and it is never what is sent to break a cycle, so no op of it goes ahead of
        // an op outside it that it needs (Astra d547 H2). Restore copies carry no unit.
        let unit_of = |o: &Record| (!restore && !o.unit.is_empty()).then(|| o.unit.clone());
        let node_of: BTreeMap<String, String> =
            queue.iter().map(|o| (o.id.clone(), unit_of(o).map_or_else(|| o.id.clone(), |u| u[0].clone()))).collect();
        // each node's first place in the queue, the op to send for it (`None`: a unit) and the
        // node it waits for
        let mut place: BTreeMap<String, usize> = BTreeMap::new();
        let mut send: BTreeMap<String, Option<Record>> = BTreeMap::new();
        let mut next: BTreeMap<String, String> = BTreeMap::new();
        let mut waiting_units: BTreeSet<String> = BTreeSet::new();
        for (at, op) in queue.iter().enumerate() {
            let node = node_of[&op.id].clone();
            if place.contains_key(&node) || waiting_units.contains(&node) {
                continue;
            }
            let holder = match unit_of(op) {
                None => match creators.blocker(op, restore, taken, store) {
                    // something it waits on is on its way: waiting, not cycling
                    Some((_, true)) => return None,
                    // nothing holds it any more (its blocker went since): it may go
                    None => return Some(op.clone()),
                    Some((dep, false)) => creators.holders(&dep, &op.id, restore, store).into_iter().next()?.0,
                },
                Some(unit) => {
                    // an op of it held or in flight: the unit waits for that, apart from any cycle
                    // (its tick or ack brings the next pump), and blocks nothing else here
                    if unit.iter().any(|id| taken.contains(id)) {
                        waiting_units.insert(node);
                        continue;
                    }
                    let members = store.pending_unit(&unit);
                    let inside: BTreeSet<String> = members.iter().map(|o| o.id.clone()).collect();
                    let mut wait: Option<(Dep, String)> = None;
                    for m in &members {
                        match creators.blocker_outside(m, false, taken, store, &inside) {
                            Some((_, true)) => return None,
                            Some((dep, false)) if wait.is_none() => wait = Some((dep, m.id.clone())),
                            _ => {}
                        }
                    }
                    let Some((dep, me)) = wait else {
                        // nothing outside holds it any more: it may go, whole
                        return members.into_iter().next();
                    };
                    creators.holders(&dep, &me, restore, store).into_iter().find(|(h, _)| !inside.contains(h))?.0
                }
            };
            place.insert(node.clone(), at);
            send.insert(node.clone(), unit_of(op).is_none().then(|| op.clone()));
            next.insert(node, node_of.get(&holder).cloned().unwrap_or(holder));
        }
        // Follow the links from each node, in queue order, until one repeats: that node is on a
        // cycle. A walk that leaves the queue (a creator it does not list, a waiting unit) or joins
        // one already made finds nothing new; another cycle of the queue may still be broken
        // (Helium r3 #5).
        let mut order: Vec<(usize, String)> = place.iter().map(|(n, at)| (*at, n.clone())).collect();
        order.sort();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for (_, start) in order {
            if seen.contains(&start) {
                continue;
            }
            let mut at = start;
            let mut path: BTreeSet<String> = BTreeSet::new();
            let mut left = false;
            while path.insert(at.clone()) {
                if !seen.insert(at.clone()) {
                    left = true;
                    break;
                }
                match next.get(&at) {
                    Some(n) if place.contains_key(n) => at = n.clone(),
                    _ => {
                        left = true;
                        break;
                    }
                }
            }
            if left {
                continue;
            }
            // `at` is on the cycle: walk it once and take its earliest op that is not a unit
            let mut best: Option<String> = None;
            let mut member = at.clone();
            loop {
                if send[&member].is_some() && best.as_ref().is_none_or(|b| place[&member] < place[b]) {
                    best = Some(member.clone());
                }
                member = next[&member].clone();
                if member == at {
                    break;
                }
            }
            if let Some(b) = best {
                return send.remove(&b).flatten();
            }
        }
        None
    }

    /// "Sync everything now" (CLIENTS.md §4.3): ask for every scope from where this device is.
    /// Each answer ends with the server's digest, so a scope that diverged is repaired.
    /// A scope with a pull of the engine's own still out is left to that pull's answer: a cursor
    /// check never goes out beside a repair of the same scope (SYNC §6.5).
    pub fn recheck(&mut self, store: &dyn ClientStore) -> Vec<Frame> {
        if self.state != ClientState::Live {
            return Vec::new();
        }
        let mut out = Vec::new();
        for scope in store.scopes() {
            if self.pulls_out.contains_key(&scope) || self.repairing.contains_key(&scope) {
                continue;
            }
            self.asked(&scope);
            out.push(Frame::Pull { after: store.cursor(&scope), scope });
        }
        out
    }

    /// Nothing this connection still has to do before its socket may close (D-467 rule 3): live, no
    /// `caught` of the engine's own due, no repair, no check waiting for a restore window, and no
    /// restore copy pending (held ones included). What a background socket waits for; the new
    /// outbox is the host's to judge (held new ops do not keep it).
    pub fn settled(&self, store: &dyn ClientStore) -> bool {
        self.state == ClientState::Live
            && self.pulls_out.is_empty()
            && self.repairing.is_empty()
            && self.deferred.is_empty()
            && !store.restore_pending()
    }

    /// A `caught` of the engine's own is now due for `scope`.
    fn asked(&mut self, scope: &str) {
        *self.pulls_out.entry(scope.to_string()).or_insert(0) += 1;
    }

    /// A `caught` of `scope` came: it answers the oldest request of the engine's own, if any.
    fn answered(&mut self, scope: &str) {
        if let Some(n) = self.pulls_out.get_mut(scope) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                self.pulls_out.remove(scope);
            }
        }
    }

    /// The restore window has closed (D-467 rule 2): the last restore copy was accepted, refused,
    /// given up or forgotten with its scope. Each scope whose `caught` came while it was open gets
    /// one check from its cursor, unless a pull of its own is still out (its answer is that check),
    /// and the window trim held back runs once. Called on every frame and every tick, so a window
    /// that closes between frames is acted on at the next one.
    pub fn after_restore(&mut self, store: &mut dyn ClientStore) -> Vec<Frame> {
        let mut out = Vec::new();
        if self.deferred.is_empty() || self.state != ClientState::Live || store.restore_pending() {
            return out;
        }
        if let Some(w) = self.window {
            store.trim(w);
        }
        let live: BTreeSet<String> = crate::sort::set(store.scopes());
        for scope in std::mem::take(&mut self.deferred) {
            if !live.contains(&scope) || self.pulls_out.contains_key(&scope) || self.repairing.contains_key(&scope) {
                continue;
            }
            self.asked(&scope);
            out.push(Frame::Pull { after: store.cursor(&scope), scope });
        }
        out
    }

    /// The last welcome's `read_only`: `Some("suspended")` or `Some("upgrade_required")` when the
    /// account may not write over this connection, `None` when it may. A value this build does not
    /// know is returned as it came: a client treats any value as read-only.
    pub fn read_only(&self) -> Option<&str> {
        self.read_only.as_deref()
    }

    /// How many ops are waiting on a parent this device has not had accepted (as of the last
    /// `pump`): what a client can show as "N waiting to sync" instead of appearing stuck.
    pub fn waiting(&self) -> usize {
        self.blocked_pending.len()
    }

    /// Scopes being re-pulled after a digest mismatch.
    pub fn repairing(&self) -> Vec<String> {
        let mut v: Vec<String> = self.repairing.keys().cloned().collect();
        crate::sort::ord(&mut v);
        v
    }

    /// Re-pull a scope whose digest differs. Ops are idempotent, so a repair is safe to repeat; it
    /// is bounded per connection ([`REPAIR_ATTEMPTS`]) so a mismatch a full pull cannot settle
    /// stops pulling and is left to the next connect, instead of looping on one socket.
    fn start_repair(&mut self, store: &mut dyn ClientStore, scope: &str, out: &mut Vec<Outgoing>) {
        let attempts = self.repair_attempts.entry(scope.to_string()).or_insert(0);
        if *attempts >= REPAIR_ATTEMPTS {
            return;
        }
        *attempts += 1;
        self.repairs += 1;
        store.reset_scope(scope);
        self.repairing.insert(scope.to_string(), BTreeSet::new());
        self.asked(scope);
        out.push(Frame::Pull { scope: scope.to_string(), after: 0 }.into());
    }

    /// A `caught` of a scope with the server's digest: end a repair and compare.
    ///
    /// A repair sweeps (drops what its pull did not deliver: the account no longer sees it) only
    /// when what it was sent equals this digest, so a sweep never removes an op the server says the
    /// device should hold — whichever `caught` this is: the repair's own answer, a cursor check sent
    /// earlier, or one the server sent unasked after a permission change (Astra r7 #4). If the
    /// device already equals the digest the repair ends with nothing to sweep. Otherwise it waits;
    /// once no pull of the engine's own is out for the scope, its answer has come and held more
    /// than the snapshot — live ops can land in a repair's set: the server stops fan-out only once
    /// it has processed the pull, so an op fanned out in between is recorded as delivered when the
    /// pull's snapshot does not have it (a permission change hid it meanwhile) — so it starts again
    /// (bounded).
    fn settle_caught(&mut self, store: &mut dyn ClientStore, scope: &str, digest: Digest, out: &mut Vec<Outgoing>) {
        if let Some(seen) = self.repairing.get(scope) {
            if store.digest_kept(scope, seen) == digest {
                let seen = self.repairing.remove(scope).unwrap_or_default();
                store.evict(scope, &seen);
            } else if store.digest(scope) == digest {
                self.repairing.remove(scope);
            } else {
                if !self.pulls_out.contains_key(scope) {
                    self.repairing.remove(scope);
                    self.start_repair(store, scope, out);
                }
                return;
            }
        }
        if store.digest(scope) != digest {
            self.start_repair(store, scope, out);
        } else {
            // the bound is on repairs that do not settle a mismatch, in a row: once the digests
            // agree, a later mismatch (a restore copy checked when its window closed) gets its own
            self.repair_attempts.remove(scope);
        }
    }

    /// Apply a typed page from the authoritative server delivery path.
    pub(crate) fn on_records(
        &mut self,
        store: &mut MemStore,
        scope: &str,
        records: Vec<Record>,
        to: i64,
    ) -> Vec<Frame> {
        self.apply_ops(store, scope, records, to, MemStore::put_remote_record);
        self.after_restore(store)
    }

    fn apply_ops<S: ClientStore + ?Sized, R: Borrow<Op>>(
        &mut self,
        store: &mut S,
        scope: &str,
        rows: Vec<R>,
        to: i64,
        put_remote: impl Fn(&mut S, R),
    ) {
        if let Some(seen) = self.repairing.get_mut(scope) {
            seen.extend(rows.iter().map(|row| Borrow::<Op>::borrow(row).id.clone()));
        }
        for row in rows.into_iter().filter(|row| !outside_window(row.borrow(), self.window)) {
            put_remote(store, row);
        }
        if to > store.cursor(scope) {
            store.set_cursor(scope, to);
        }
    }

    /// A frame from the server: the frames to send back, under the legacy contract
    /// ([`Egress::Unsigned`], see [`ClientEngine::pump`]).
    pub fn on_frame(&mut self, store: &mut dyn ClientStore, frame: Frame) -> Vec<Frame> {
        legacy(self.on_frame_with(store, frame, Egress::Unsigned))
    }

    /// [`ClientEngine::on_frame`] for a record-aware host: control frames and [`RecordPush`]es in
    /// the one order they go.
    pub fn on_frame_records(&mut self, store: &mut dyn ClientStore, frame: Frame) -> Vec<Outgoing> {
        self.on_frame_with(store, frame, Egress::Records)
    }

    pub(crate) fn on_frame_with(&mut self, store: &mut dyn ClientStore, frame: Frame, egress: Egress) -> Vec<Outgoing> {
        let out = self.on_frame_inner(store, frame, egress);
        self.refuse_too_heavy(store);
        out
    }

    /// Refuse on the device every op of a unit the pump found too heavy for one push (Astra d547
    /// H3): it shows in Sync issues as a change that was not sent, instead of waiting forever.
    fn refuse_too_heavy(&mut self, store: &mut dyn ClientStore) {
        for id in std::mem::take(&mut self.too_heavy) {
            if store.unaccepted(&id) {
                let error = AckError {
                    code: "too_large".into(),
                    message: UNIT_TOO_LARGE_TEXT.into(),
                    retry: false,
                    retry_after_ms: None,
                };
                store.reject(&id, error);
            }
        }
    }

    fn on_frame_inner(&mut self, store: &mut dyn ClientStore, frame: Frame, egress: Egress) -> Vec<Outgoing> {
        let mut out: Vec<Outgoing> = Vec::new();
        match frame {
            Frame::Welcome { epoch, account_id, offset_ms, scopes, max_seq, reconcile, read_only, .. } => {
                self.last_offset_ms = offset_ms;
                store.set_account(&account_id);
                self.account_id = Some(account_id);
                self.read_only = read_only;
                store.set_epoch(&epoch);
                // scopes the account lost while this device was away
                for gone in store.scopes().into_iter().filter(|s| !scopes.contains(s)) {
                    store.forget(&gone);
                }
                self.repairing.clear();
                self.repair_attempts.clear();
                self.deferred.clear();
                // the catch-up of every scope ends with a `caught` (on a reconcile, the pulls below)
                self.pulls_out = crate::sort::map(scopes.iter().map(|s| (s.clone(), 1)));
                store.set_scopes(&scopes);
                self.state = ClientState::Live;
                // Upgrade recovery (IDENTITY §11.2, D-185): the server has compared this hello's caps
                // with everything the account needs, and only a welcome without `read_only` says the
                // device may write: `"upgrade_required"`, `"suspended"` and a value this build does not
                // know all leave the refusals as they are.
                if self.read_only.is_none() {
                    store.relist_upgraded();
                }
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
                    out.extend(self.pump_with(store, egress));
                    for s in &scopes {
                        out.push(Frame::Pull { scope: s.clone(), after: 0 }.into());
                    }
                    return out;
                }
                out.extend(self.pump_with(store, egress));
            }
            Frame::Ack { batch, results } => {
                // The batch this connection sent, if it is still in flight: the only answer any row
                // takes (r17, SYNC §5.2). An ack of a batch this connection does not have out (an
                // old socket's, a replay), or an answer for an id its batch did not carry, changes
                // no row, hold or counter: the row stays pending and its current flight answers it.
                // A protected restore copy also needs the exact record the batch froze (D-488).
                let flight = self.in_flight.remove(&batch);
                let carried: HashMap<&str, usize> = flight
                    .iter()
                    .flat_map(|f| f.ids.iter().enumerate().map(|(at, (id, _))| (id.as_str(), at)))
                    .collect();
                let sent = |id: &str| {
                    let f = flight.as_ref()?;
                    let at = *carried.get(id)?;
                    Some(Sent { restore: f.restore, frozen: f.frozen.get(at) })
                };
                for r in results {
                    // not an answer of what this connection has out: nothing changes (r17)
                    if sent(&r.id).is_none() {
                        continue;
                    }
                    // a pending protected copy takes only its own batch's answer, checked before any
                    // hold, counter or row changes (r16)
                    if !store.takes_answer(&r.id, sent(&r.id)) {
                        continue;
                    }
                    // a retry of a row no longer on its way (confirmed meanwhile, refused, given up)
                    // holds and counts nothing; a hold it had goes (r17, M2)
                    if r.error.as_ref().is_some_and(|e| e.retry) && !store.unaccepted(&r.id) {
                        self.held.remove(&r.id);
                        self.unknown_parent_since.remove(&r.id);
                        self.unknown_parent_retries.remove(&r.id);
                        continue;
                    }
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
                            store.ack_sent(&r.id, &stamp, sent(&r.id))
                        }
                        (_, _, Some(e)) if !e.retry => {
                            self.held.remove(&r.id);
                            self.unknown_parent_since.remove(&r.id);
                            self.unknown_parent_retries.remove(&r.id);
                            store.reject_sent(&r.id, e, sent(&r.id));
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
                                store.reject_sent(&r.id, e, sent(&r.id));
                            } else if let Some(ms) = e.retry_after_ms {
                                self.held.insert(r.id.clone(), self.now.saturating_add(ms));
                            }
                        }
                        (_, _, Some(AckError { retry_after_ms: Some(ms), .. })) => {
                            // while it waits, ops that name what it creates wait for it too: it
                            // stays unaccepted, so `pump` still counts it among the creators — a
                            // new op through the store's walk, a restore copy (SYNC §7.3) through
                            // the engine's index of them (`Creators`)
                            self.held.insert(r.id.clone(), self.now.saturating_add(ms));
                        }
                        _ => {} // retryable: stays pending
                    }
                }
                let flown = flight.map(|f| f.ids).unwrap_or_default();
                // a scope that went away while the batch was in flight: the server acks ops it
                // already has by id (a restore push of a copy), but the device no longer reads it
                let held: BTreeSet<String> = crate::sort::set(store.scopes());
                let gone: BTreeSet<&String> =
                    crate::sort::set(flown.iter().map(|(_, s)| s).filter(|s| !held.contains(*s)));
                for scope in gone {
                    store.forget(scope);
                }
                // one written long ago (offline) and only now confirmed: outside the window (not
                // while a restore copy is pending: the trim waits for the window to close, D-467)
                if let Some(w) = self.window
                    && !store.restore_pending()
                {
                    let ids: Vec<String> = flown.iter().map(|(id, _)| id.clone()).collect();
                    store.trim_ids(w, &ids);
                }
                out.extend(self.pump_with(store, egress));
            }
            Frame::Ops { scope, ops, to } => {
                self.apply_ops(store, &scope, ops, to, |store, op| store.put_remote(op));
            }
            Frame::Caught { scope, to, digest } => {
                if to > store.cursor(&scope) {
                    store.set_cursor(&scope, to);
                }
                self.answered(&scope);
                // D-467: while a restore copy is pending nothing is compared, repaired or swept; the
                // scope gets one check when the window closes (`after_restore`, below)
                if store.restore_pending() {
                    self.deferred.insert(scope);
                } else {
                    self.settle_caught(store, &scope, digest, &mut out);
                }
            }
            Frame::Scope { add, remove } => {
                let mut s: BTreeSet<String> = crate::sort::set(store.scopes());
                for r in &remove {
                    s.remove(r);
                    self.pulls_out.remove(r);
                    self.deferred.remove(r);
                    self.repairing.remove(r);
                    self.repair_attempts.remove(r);
                    store.forget(r);
                }
                for a in &add {
                    s.insert(a.clone());
                    self.asked(a);
                    out.push(Frame::Pull { scope: a.clone(), after: store.cursor(a) }.into());
                }
                store.set_scopes(&s.into_iter().collect::<Vec<_>>());
            }
            Frame::Pong { .. } | Frame::Error { .. } => {}
            _ => {}
        }
        out.extend(self.after_restore(store).into_iter().map(Outgoing::from));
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
    /// All records this device knows, by id. Pending ones have `seq == None`.
    #[serde(skip)]
    pub ops: BTreeMap<String, Record>,
    /// Creation order of local ops not yet confirmed (compacted by [`MemStore::compact`]).
    pub local_order: Vec<String>,
    pub rejected: BTreeMap<String, AckError>,
    /// Ops being restored to a restored server (demoted from confirmed), in the order they go.
    pub restoring: RestoreQueue,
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
    /// [`ClientStore::restore_version`]: bumped whenever restore copies are added (a demotion, a
    /// reload of the saved outbox, a copy loaded or taken over), so the engine re-indexes them.
    #[serde(skip)]
    pub(crate) restore_version: u64,
    /// Tombstones: ops the person gave up (a held op cancelled, D-076; a refused one dismissed from
    /// *Sync issues*). Saved with the outbox so that no tab can send one again from a copy it still
    /// holds in memory ([`MemStore::wants`]); one goes when a server copy of its op arrives.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub dropped: BTreeSet<String>,
    /// D-482: the held `message.send` ops the person cancelled (a subset of the tombstones), saved
    /// with them under the same fence. A tab that lost the lock may have sent one in the same
    /// instant; when the server's copy of it reaches the syncing tab, the cancel becomes one ordinary
    /// `message.delete` of that message ([`crate::replica::Replica::on_frame`]), made in the same
    /// save that clears the entry, so a reload or a takeover in between sends it exactly once.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub cancelled: BTreeSet<String>,
    /// Retry deadlines of held ops (D-076): op id -> device time (ms) it may go again. The engine's
    /// own map ([`ClientEngine::held`]) is the live one; the replica saves it here with the outbox
    /// and the one builder of a replica from what is saved reads it back (D-468), so a tab taking
    /// over or a restart sends nothing before the server said it may (Astra r7 #10).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub held: BTreeMap<String, i64>,
    /// The account this device syncs as (from the last `welcome`): who "another account" is when a
    /// pending restore copy is kept off the screen ([`MemStore::shown`], D-468).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// D-488 phase 2C: protected restore copies the server acknowledged by id alone. A stamp-only ack
    /// proves neither that the held body is the server's nor that this account may read it now, so
    /// the copy keeps its body and receipt, takes only the ack's epoch-local `seq` (it left the
    /// outbox) and keeps the read rule's pre-ack ceiling ([`MemStore::admits`]) until an
    /// authoritative delivery replaces the whole record or a validated removal (scope loss, a
    /// repair's sweep, the window trim) takes row and marker together. Saved with the outbox.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub awaiting_canonical: BTreeSet<String>,
    /// Ids this replica wrote itself ([`MemStore::add_local`]) since the last take: the positive
    /// provenance a record-aware host's same-device journal and tab handoff may carry
    /// ([`MemStore::take_authored`]). Never saved: a restart has nothing newly authored.
    #[serde(skip)]
    pub(crate) authored: BTreeSet<String>,
}

/// Whether `op` carries a stamp of the server's: an op this device made and never had accepted has
/// none, and a demoted restore copy keeps them all after losing its `seq` (SYNC §7.3).
pub(crate) fn server_stamped(op: &Op) -> bool {
    op.account_id.is_some() || op.device_id.is_some() || op.occurred_at.is_some() || op.received_at.is_some()
}

/// Why a delivered Ops page of `scope` up to `to` can't be applied, or `None` (r16 finding 4). Every
/// row is server-confirmed history of that scope: its `scope` is the page's (else repair coverage and
/// the cursor go to one scope while the row is indexed under another) and it has a `seq` in `1..=to`
/// (else a row the server never confirmed would clear a pending or awaiting marker, be stored as
/// readable and move the cursor). Checked over the whole page before anything of it is observed or
/// applied. The saved-row and restore-push readers keep accepting demoted (seq-less) records.
pub(crate) fn delivery_page_error<'a>(scope: &str, ops: impl IntoIterator<Item = &'a Op>, to: i64) -> Option<String> {
    for op in ops {
        if op.scope != scope {
            return Some(format!("op {} of scope {} in a page of {scope}", op.id, op.scope));
        }
        match op.seq {
            Some(seq) if (1..=to).contains(&seq) => {}
            Some(seq) => return Some(format!("op {} has seq {seq}, outside the page's 1..={to}", op.id)),
            None => return Some(format!("op {} came without a seq", op.id)),
        }
    }
    None
}

/// Whether an entry of the older browser journal (`chorus-unsaved-ops`, an array of every dirty op an
/// older Chorus held) may go into the store as a write of this device (D-488, r16 finding 1). That
/// journal held server copies too, another account's message among them, and one whose id is no
/// longer stored may be one a permission repair forgot: only an op this device made (its clock's
/// node is `node`) that the server never stamped, without a `seq`, a receipt or a record wrapper,
/// is one. Anything else is server history the server delivers again: it stays in that journal.
pub fn own_journal_write(entry: &serde_json::Value, node: u32) -> bool {
    let Some(fields) = entry.as_object() else { return false };
    if fields.contains_key(crate::server_auth::EVIDENCE_FIELD) || fields.contains_key("record_format") {
        return false;
    }
    let Ok(op) = Op::deserialize(entry) else { return false };
    !op.id.is_empty() && op.seq.is_none() && !server_stamped(&op) && op.hlc.node == node
}

/// Whether a stored record is protected (D-488, RESTORE_AUTH §3): it carries a receipt, or it is a
/// server copy (stamped) whose body claims server authority, including a legacy row without a
/// receipt ([`crate::server_auth::claims_server_authority`]). An op this device made itself is
/// never protected: it goes the ordinary way and the server judges it.
pub(crate) fn protected_record(record: &Record) -> bool {
    match record {
        Record::WithEvidence(_) => true,
        Record::Unsigned(op) => server_stamped(op) && crate::server_auth::claims_server_authority(op),
    }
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

#[cfg(test)]
thread_local! {
    /// Probes of restoring-queue ids on this thread (tests: the cost of "is this op being restored",
    /// Astra r6 #4 and #10). Counted where the work happens, not estimated: every comparison of two
    /// [`restore_id::Key`]s and every read of one's text is one probe, so a list walk swapped in for
    /// the index costs one probe per entry it passes and the cost test fails.
    pub(crate) static RESTORE_COMPARES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The ids of [`RestoreQueue`], in a module of their own so that nothing — not even the queue —
/// can look at an id's text without being counted in tests ([`RESTORE_COMPARES`]).
mod restore_id {
    use std::borrow::Cow;
    use std::cmp::Ordering;

    /// A restoring-queue id. Comparing two, or reading one's text, is a probe.
    #[derive(Clone, Debug)]
    pub struct Key<'a>(Cow<'a, str>);

    #[inline]
    fn probe() {
        #[cfg(test)]
        super::RESTORE_COMPARES.with(|c| c.set(c.get() + 1));
    }

    impl Key<'static> {
        pub fn owned(id: String) -> Self {
            Key(Cow::Owned(id))
        }
    }

    impl<'a> Key<'a> {
        /// A key to look `id` up with, without copying it.
        pub fn of(id: &'a str) -> Self {
            Key(Cow::Borrowed(id))
        }
        pub fn id(&self) -> &str {
            probe();
            &self.0
        }
    }

    impl PartialEq for Key<'_> {
        fn eq(&self, other: &Self) -> bool {
            probe();
            self.0 == other.0
        }
    }
    impl Eq for Key<'_> {}
    impl PartialOrd for Key<'_> {
        fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
            Some(self.cmp(other))
        }
    }
    impl Ord for Key<'_> {
        fn cmp(&self, other: &Self) -> Ordering {
            probe();
            self.0.cmp(&other.0)
        }
    }
}

use restore_id::Key;

/// The copies a restore put back into the outbox (SYNC §7.3), in the order they go, with an index:
/// "is this op being restored" — asked for every new op on every pump, and on every ack, sweep and
/// trim — is a lookup, not a walk of a list that can hold a whole restored history (Astra r6 #4:
/// 10 000 fresh writes behind a 40 000-op restore was 400 million comparisons a pump). Saved as
/// the plain list of ids it always was. Removing an id is a lookup too: the list keeps its slot
/// until dead slots outnumber live ones, and every reader skips them.
#[derive(Clone, Debug, Default)]
pub struct RestoreQueue {
    order: Vec<Key<'static>>,
    live: BTreeSet<Key<'static>>,
}

impl RestoreQueue {
    /// Whether `id` is in the queue.
    pub fn contains(&self, id: &str) -> bool {
        // a borrowed key: the set of `'static` keys is read as a set of shorter-lived ones
        let live: &BTreeSet<Key<'_>> = &self.live;
        live.contains(&Key::of(id))
    }
    /// The ids in the order they go.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        let compact = self.order.len() == self.live.len();
        self.order.iter().filter(move |k| compact || self.live.contains(*k)).map(|k| k.id())
    }
    pub fn len(&self) -> usize {
        self.live.len()
    }
    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }
    /// The ids in order, as a list.
    pub fn to_vec(&self) -> Vec<String> {
        self.iter().map(str::to_string).collect()
    }
    /// Add `id` at the end (once).
    pub fn push(&mut self, id: String) {
        if self.contains(&id) {
            return;
        }
        // a dead slot of the same id would read twice once the id is live again
        self.compact();
        self.live.insert(Key::owned(id.clone()));
        self.order.push(Key::owned(id));
    }
    /// Take `id` out; whether it was there.
    pub fn remove(&mut self, id: &str) -> bool {
        if !self.contains(id) {
            return false;
        }
        self.live.remove(&Key::owned(id.to_string()));
        if self.order.len() > 2 * self.live.len() + 64 {
            self.compact();
        }
        true
    }
    /// Keep only the ids `keep` accepts.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.live.retain(|k| keep(k.id()));
        self.compact();
    }
    fn compact(&mut self) {
        if self.order.len() != self.live.len() {
            let live = &self.live;
            self.order.retain(|k| live.contains(k));
        }
    }
}

impl From<Vec<String>> for RestoreQueue {
    fn from(ids: Vec<String>) -> Self {
        let mut q = RestoreQueue::default();
        for id in ids {
            q.push(id);
        }
        q
    }
}

impl PartialEq for RestoreQueue {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl Serialize for RestoreQueue {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for RestoreQueue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Vec::<String>::deserialize(d).map(RestoreQueue::from)
    }
}

/// What a reader of a stored op wants it for ([`MemStore::readable`], the one device-side read rule).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    /// Its content: the projection, revisions, histories, search.
    Content,
    /// As a refusal in *Sync issues* (its text can be read and copied there).
    Issue,
    /// That it exists and where it stands (the Fixed list's status, a held message's timer).
    Status,
}

impl MemStore {
    pub fn add_local(&mut self, op: Op) {
        self.touched.insert(op.id.clone());
        self.authored.insert(op.id.clone());
        self.local_order.push(op.id.clone());
        self.dirty.insert(op.id.clone());
        self.meta_dirty = true;
        self.ops.insert(op.id.clone(), Record::Unsigned(op));
    }

    /// Replace the whole server record under its ID: the authoritative delivery, the one way an
    /// awaiting copy is settled with content (its marker goes in the same change).
    fn put_remote_record(&mut self, record: Record) {
        let id = &record.id;
        if self.rejected.remove(id).is_some()
            | self.restoring.remove(id)
            | self.dropped.remove(id)
            | self.awaiting_canonical.remove(id)
        {
            self.meta_dirty = true;
        }
        self.dirty.insert(id.clone());
        self.touched.insert(id.clone());
        self.ops.insert(id.clone(), record);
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

    /// Legacy dirty ops and whether the metadata changed, clearing the flags. A replica with
    /// receipt-bearing changes must use [`MemStore::take_dirty_records`].
    pub fn take_dirty(&mut self) -> (Vec<Op>, bool) {
        self.take_dirty_with(|record| match record {
            Record::Unsigned(op) => op.clone(),
            Record::WithEvidence(_) => panic!("receipt-bearing changes require take_dirty_records"),
        })
    }

    /// The ids written here since the last take that this take saves as unsent local ops: still
    /// dirty, proof-free, without a `seq` and without a server stamp. Anything else (a remote row, a
    /// restore copy, a confirmed or forgotten one) is not this device's fresh write (D-488). Call it
    /// before the dirty set is taken; it drains the provenance either way.
    /// The ids to delete from the disk, clearing them. A row held again since its removal (a scope
    /// lost, granted again and its row delivered again before this take) is put, not deleted: both
    /// hosts delete after they put (r16). A removal after the upsert already took the row out of
    /// `ops` and `dirty` ([`MemStore::remove_row`]).
    pub(crate) fn take_removed(&mut self) -> Vec<String> {
        let removed = std::mem::take(&mut self.removed);
        removed.into_iter().filter(|id| !self.ops.contains_key(id)).collect()
    }

    pub(crate) fn take_authored(&mut self) -> Vec<String> {
        let authored = std::mem::take(&mut self.authored);
        authored
            .into_iter()
            .filter(|id| {
                self.dirty.contains(id)
                    && matches!(self.ops.get(id), Some(Record::Unsigned(o)) if o.seq.is_none() && !server_stamped(o))
            })
            .collect()
    }

    /// Dirty records (their current versions) and whether the metadata changed.
    pub fn take_dirty_records(&mut self) -> (Vec<Record>, bool) {
        self.take_dirty_with(Record::clone)
    }

    fn take_dirty_with<R>(&mut self, copy: impl Fn(&Record) -> R) -> (Vec<R>, bool) {
        let rows = self.dirty.iter().filter_map(|id| self.ops.get(id)).map(copy).collect();
        self.dirty.clear();
        let meta = std::mem::replace(&mut self.meta_dirty, false);
        (rows, meta)
    }

    /// Confirmed ops for projection/comparison.
    pub fn confirmed(&self) -> impl Iterator<Item = &Op> {
        self.ops.values().map(Record::op).filter(|o| o.seq.is_some())
    }

    /// What the UI would project: confirmed + pending, minus rejected, minus another account's
    /// restore copies the server has not taken yet ([`MemStore::readable`] with [`Read::Content`]).
    pub fn visible(&self) -> impl Iterator<Item = &Op> {
        self.ops.values().map(Record::op).filter(|o| self.admits(o, Read::Content))
    }

    /// `id`'s copy if the UI may read its content ([`MemStore::readable`] with [`Read::Content`]).
    pub fn shown(&self, id: &str) -> Option<&Op> {
        self.readable(id, Read::Content)
    }

    /// Whether any copy of `id` is kept, shown or not: a new op may not take its id.
    pub fn holds(&self, id: &str) -> bool {
        self.ops.contains_key(id)
    }

    /// The refused ops *Sync issues* may show, with why ([`MemStore::readable`] with [`Read::Issue`]).
    pub fn issues(&self) -> impl Iterator<Item = (&Op, &AckError)> {
        self.rejected.iter().filter_map(|(id, e)| self.readable(id, Read::Issue).map(|o| (o, e)))
    }

    /// THE device-side read rule (SYNC §6.5, D-468 C, Kimi r8–r10 findings 3 and 4): whether the
    /// stored copy of `id` may be shown on this device, and as what. Every reader of stored ops asks
    /// it — the projection and its incremental refresh, revisions, front histories, search (which
    /// reads the projection), *Sync issues* and its Fixed list, held messages, and through
    /// [`MemStore::shown_key`] the cold-start snapshot — on the web and on Android alike. A source
    /// scan holds the readers to it (`device_read_choke_point.rs`).
    ///
    /// Hidden is not deleted (D-468, Astra r7 #6): a pending restore copy written by another account
    /// (or by an account this device cannot name yet) is not shown as anything — not its content,
    /// not as a refusal, not by its status. The server may hold or refuse such a copy for good (the
    /// account is suspended, or may no longer read that history) and no catch-up can tell, so the
    /// device must not show what only its own old copy says. It stays on the device (D-467 rule 2)
    /// and is shown again once the server accepts it or sends its own copy. Otherwise a refused op
    /// is shown as an issue and not as content, and every other copy as content.
    pub fn readable(&self, id: &str, read: Read) -> Option<&Op> {
        self.ops.get(id).map(Record::op).filter(|o| self.admits(o, read))
    }

    fn admits(&self, o: &Op, read: Read) -> bool {
        // an awaiting copy (D-488) keeps the ceiling it had while it was a pending restore copy
        let restore_copy = if o.seq.is_none() { self.is_restoring(&o.id) } else { self.is_awaiting(&o.id) };
        let foreign_restore =
            restore_copy && o.account_id.as_deref().is_some_and(|author| self.account.as_deref() != Some(author));
        if foreign_restore {
            return false;
        }
        let refused = self.rejected.contains_key(&o.id);
        match read {
            Read::Content => !refused,
            Read::Issue => refused,
            Read::Status => true,
        }
    }

    /// Everything [`MemStore::readable`] depends on besides the op copies themselves: this account,
    /// the scope list (what a build admits), the restoring list, the refusals, the tombstones and the
    /// copies awaiting their canonical record (D-488). A
    /// view saved under one key is stale under another, before any op is read: the web's cold-start
    /// snapshot carries the key it was taken under and is not shown when the saved metadata's key
    /// differs (SYNC §6.5).
    pub fn shown_key(&self) -> String {
        use sha2::{Digest as _, Sha256};
        let mut h = Sha256::new();
        let mut field = |tag: &str, items: &mut dyn Iterator<Item = &str>| {
            h.update(tag.as_bytes());
            for i in items {
                h.update((i.len() as u64).to_le_bytes());
                h.update(i.as_bytes());
            }
            h.update([0xff]);
        };
        field("account", &mut self.account.iter().map(String::as_str));
        let scopes = crate::sort::set(self.scopes.iter().map(String::as_str));
        field("scopes", &mut scopes.into_iter());
        let restoring = crate::sort::set(self.restoring.iter());
        field("restoring", &mut restoring.into_iter());
        field("rejected", &mut self.rejected.keys().map(String::as_str));
        field("dropped", &mut self.dropped.iter().map(String::as_str));
        // only when it names any, so a store with none keeps the key it had before D-488
        if !self.awaiting_canonical.is_empty() {
            field("awaiting", &mut self.awaiting_canonical.iter().map(String::as_str));
        }
        h.finalize().iter().take(16).map(|b| format!("{b:02x}")).collect()
    }

    /// The one filter of a saved row on its way into a replica built from what is saved (r9 A: the
    /// builder is [`crate::replica::Replica::begin`], then `add_ops` for every row, then
    /// `settle_saved`). The saved metadata is read first and is the truth; for each row:
    /// - a row a saved tombstone names that the server never stamped was given up: it is not loaded
    ///   and leaves the disk (`removed`) — a journal or a late write may have put it back;
    /// - a confirmed copy (a `seq`) or a receipt-bearing copy of a tombstoned op is newer than the
    ///   tombstone: the tombstone goes, the copy stays (a tombstone names one op id and never removes
    ///   a newer copy). A demoted unsigned protected copy is not: its stamps predate the dismissal,
    ///   which stays while the copy leaves (r17);
    /// - a confirmed row or a restore copy of a scope the saved list no longer names is forgotten
    ///   (the account lost it; [`ClientStore::forget`] semantics), and so is a protected row (a
    ///   receipt, or a server copy claiming server authority, even after a demotion cleared its
    ///   `seq`) whose restore marker was lost (D-488, r16); the device's own unsent ops stay, to be
    ///   refused with a reason. Without a saved scope list nothing is filtered by scope.
    ///
    /// The whole record is admitted or not: its receipt is never split from its body here.
    /// True when `record` belongs in the replica.
    pub(crate) fn admit_saved(&mut self, record: &Record) -> bool {
        let o = record.op();
        // a protected row (a receipt, or a server copy claiming server authority) is server history
        // even after a demotion cleared its `seq` and its restore marker was lost: in a scope the
        // saved list no longer names it is forgotten, never queued for restore there (r16)
        let server_copy = o.seq.is_some() || protected_record(record);
        if self.dropped.contains(&o.id) {
            // a dismissal or cancel is retired only by a copy newer than it: a confirmed one (a
            // `seq`) or one carrying a receipt. A demoted unsigned protected copy's stamps predate
            // the person's decision: the dismissal stays and the copy leaves (r17, Astra's re-check)
            let newer = o.seq.is_some() || matches!(record, Record::WithEvidence(_));
            if !newer {
                self.removed.insert(o.id.clone());
                return false;
            }
            self.dropped.remove(&o.id);
            self.meta_dirty = true;
        }
        if !self.scopes.is_empty() && !self.scopes.contains(&o.scope) {
            let restoring = self.restoring.remove(&o.id);
            if restoring || server_copy {
                self.meta_dirty |= restoring;
                self.removed.insert(o.id.clone());
                return false;
            }
        }
        true
    }

    /// The saved restore markers checked against the rows they name, once every saved row went
    /// through [`MemStore::admit_saved`] (the end of the one builder, `Replica::settle_saved`):
    /// - a marker whose row this device does not hold, or whose row is confirmed, goes: it can never
    ///   be sent, and would hold the restore window open for ever (D-467 rules 2 and 3 wait on it);
    /// - an unconfirmed protected row ([`protected_record`]: a receipt, or a legacy server copy that
    ///   claims server authority) is a restore copy (only a demotion makes one, D-488): when the
    ///   saved list lost its marker it gets it back, after the listed ones, by clock;
    /// - a protected row is never a fresh write of this device: it leaves the local order;
    /// - an awaiting marker ([`MemStore::awaiting_canonical`]) whose row this device does not hold,
    ///   or whose row has no `seq` (it is a restore copy, or nothing), goes.
    pub(crate) fn settle_restore_markers(&mut self) {
        let ops = &self.ops;
        let stale: Vec<String> = self
            .restoring
            .iter()
            .filter(|id| ops.get(*id).is_none_or(|o| o.seq.is_some()))
            .map(str::to_string)
            .collect();
        let unawaited: Vec<String> =
            self.awaiting_canonical.iter().filter(|id| ops.get(*id).is_none_or(|o| o.seq.is_none())).cloned().collect();
        let mut unmarked: Vec<(crate::hlc::Hlc, String)> = ops
            .values()
            .filter(|r| protected_record(r) && r.seq.is_none() && !self.is_restoring(&r.id))
            .map(|r| (r.hlc, r.id.clone()))
            .collect();
        crate::sort::ord(&mut unmarked);
        let listed = self.local_order.len();
        self.local_order.retain(|id| !ops.get(id).is_some_and(protected_record));
        if stale.is_empty() && unawaited.is_empty() && unmarked.is_empty() && listed == self.local_order.len() {
            return;
        }
        for id in stale {
            self.restoring.remove(&id);
        }
        for id in unawaited {
            self.awaiting_canonical.remove(&id);
            self.touched.insert(id);
        }
        if !unmarked.is_empty() {
            self.restore_version += 1;
        }
        for (_, id) in unmarked {
            // who may read it changed: a restore copy of another account is not shown (`admits`)
            self.touched.insert(id.clone());
            self.restoring.push(id);
        }
        self.meta_dirty = true;
    }

    /// Unconfirmed ops of this device that the metadata doesn't list go back in the outbox, in
    /// the order they were made (HLC). A browser's tabs share one store, and a tab that saved the
    /// metadata last didn't know another tab's new ops (SYNC §6.1): without this a message
    /// written there and never sent was lost (R29). A protected row (a receipt, or a server copy
    /// claiming server authority) is server history, never a write of this device (D-488): it is a
    /// restore copy or nothing. `resort`: put the whole queue in that order even when nothing was missing.
    pub(crate) fn relist_unsent(&mut self, resort: bool) {
        let listed = crate::sort::set(self.local_order.iter().map(String::as_str).chain(self.restoring.iter()));
        let mut unsent: Vec<(crate::hlc::Hlc, String)> = self
            .ops
            .values()
            .filter(|r| !protected_record(r))
            .filter(|o| !listed.contains(o.id.as_str()) && self.wants(o))
            .map(|o| (o.hlc, o.id.clone()))
            .collect();
        if unsent.is_empty() && !resort {
            return;
        }
        crate::sort::ord(&mut unsent);
        self.local_order.extend(unsent.into_iter().map(|(_, id)| id));
        // Show the outbox in the order the ops were made (by clock), not "whatever was listed, then
        // the rest" - another tab's saved list need not name this tab's ops. **Safety does
        // not depend on this**: the engine holds a dependent behind the op that creates what it
        // names wherever it sits (`ClientEngine::fill_batch`); the order is for the person reading
        // the queue.
        let mut order = std::mem::take(&mut self.local_order);
        {
            let ops = &self.ops;
            crate::sort::by(&mut order, |a, b| match (ops.get(a), ops.get(b)) {
                (Some(x), Some(y)) => (x.hlc, x.id.as_str()).cmp(&(y.hlc, y.id.as_str())),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            });
        }
        self.local_order = order;
        self.meta_dirty = true;
    }

    /// Whether `id` is on the restoring list: every "is this op being restored" question of the
    /// store goes through here, an index lookup ([`RestoreQueue::contains`]).
    pub(crate) fn is_restoring(&self, id: &str) -> bool {
        self.restoring.contains(id)
    }

    /// Whether `id` is a protected copy the server acknowledged by id alone and whose canonical
    /// record has not arrived ([`MemStore::awaiting_canonical`]).
    pub fn is_awaiting(&self, id: &str) -> bool {
        !self.awaiting_canonical.is_empty() && self.awaiting_canonical.contains(id)
    }

    /// Whether an ack or refusal answers the protected restore copy `record` holds (D-488 phase 2C):
    /// the copy is still on its way in the restore queue, and this connection's restore batch
    /// carried exactly this record, as the pump froze it (a legacy batch keeps its frozen copy too,
    /// though it sent the bare op: r16). Anything else (a stale or replayed ack, a batch that froze an older receipt or
    /// body, an id the batch did not carry) answers nothing: the copy stays queued and goes again as
    /// it is now, never losing its body or receipt.
    fn answers_restore_copy(&self, record: &Record, sent: Option<Sent<'_>>) -> bool {
        let Some(sent) = sent else { return false };
        let carried = match sent.frozen {
            // by representation: a stored body that differs from the sent one only in a signed
            // zero or a float tag was not what the server answered
            Some(frozen) => frozen.change_to(record) == crate::server_auth::CopyChange::Same,
            None => false,
        };
        sent.restore && carried && self.is_restoring(&record.id) && self.wants(record)
    }

    /// Take a stored row out with everything that names it: what a removal (a sweep, a lost scope,
    /// the window trim) does, so no awaiting marker outlives its row.
    fn remove_row(&mut self, id: String) {
        self.ops.remove(&id);
        self.dirty.remove(&id);
        if self.awaiting_canonical.remove(&id) {
            self.meta_dirty = true;
        }
        self.touched.insert(id.clone());
        self.removed.insert(id);
    }

    /// The one answer to "is this op still wanted on its way to the server" (r7 O0): no server
    /// `seq`, not refused, not given up ([`MemStore::dropped`]). Every path that can put an op on
    /// the wire asks it — both queue walks, [`ClientStore::unaccepted`], the outbox count, and the
    /// replica's `relist_unsent`, `adopt_local` and takeover — so a copy one tab still holds cannot
    /// bring back what the person cancelled or dismissed in another.
    pub fn wants(&self, o: &Op) -> bool {
        o.seq.is_none() && !self.rejected.contains_key(&o.id) && !self.dropped.contains(&o.id)
    }

    /// The pending queue in send order, including full restore records: what a record-aware pump
    /// reads ([`ClientStore::pending_record_page`]). The legacy pump reads [`ClientStore::pending`],
    /// which leaves receipt-bearing rows out.
    pub fn pending_records(&self, restore: bool) -> impl Iterator<Item = &Record> {
        let restoring = restore.then(|| self.restoring.iter()).into_iter().flatten();
        let new = (!restore)
            .then(|| self.local_order.iter().map(String::as_str).filter(|id| !self.is_restoring(id)))
            .into_iter()
            .flatten();
        restoring.chain(new).filter_map(|id| self.ops.get(id)).filter(|o| self.wants(o))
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
    fn set_account(&mut self, account: &str) {
        if self.account.as_deref() == Some(account) {
            return;
        }
        self.account = Some(account.into());
        self.meta_dirty = true;
        // who counts as "another account" changed: every restore copy may show differently, and so
        // may every copy awaiting its canonical record (it left the restore queue at its ack, and
        // this account's own awaiting copy shows while another's doesn't, r16 finding 5)
        let ids: Vec<String> =
            self.restoring.iter().map(str::to_string).chain(self.awaiting_canonical.iter().cloned()).collect();
        self.touched.extend(ids);
    }
    fn put_remote(&mut self, op: Op) {
        self.put_remote_record(Record::Unsigned(op));
    }
    fn ack(&mut self, id: &str, stamp: &Stamp) {
        self.ack_sent(id, stamp, None)
    }
    fn reject(&mut self, id: &str, error: AckError) {
        self.reject_sent(id, error, None)
    }
    fn takes_answer(&self, id: &str, sent: Option<Sent<'_>>) -> bool {
        match self.ops.get(id) {
            Some(record) if record.seq.is_none() && protected_record(record) => self.answers_restore_copy(record, sent),
            _ => true,
        }
    }
    /// The ack state machine (D-488 phase 2C, SYNC §7.3):
    /// - a row this device does not hold is not brought back, and a row that already has a `seq`
    ///   (confirmed, delivered canonically, or awaiting) takes nothing: the ack is bookkeeping only,
    ///   so a late or replayed ack never re-marks a canonical row or overwrites its stamps;
    /// - a protected copy ([`protected_record`]) takes only the ack of the restore batch that carried
    ///   it ([`MemStore::answers_restore_copy`]): it gets the ack's `seq` and nothing else of the
    ///   stamp, leaves the restore queue and waits for its canonical record
    ///   ([`MemStore::awaiting_canonical`]) under the pre-ack read ceiling. Any other ack leaves it
    ///   queued as it is;
    /// - every other copy is stamped ([`Stamp::apply`]), as before.
    fn ack_sent(&mut self, id: &str, stamp: &Stamp, sent: Option<Sent<'_>>) {
        let Some(record) = self.ops.get(id) else {
            // a marker of a row this device no longer holds
            if self.restoring.remove(id) {
                self.meta_dirty = true;
            }
            return;
        };
        if record.seq.is_some() {
            return;
        }
        if protected_record(record) {
            if !self.answers_restore_copy(record, sent) {
                return;
            }
            if let Some(record) = self.ops.get_mut(id) {
                record.set_local_seq(Some(stamp.seq));
            }
            self.restoring.remove(id);
            self.awaiting_canonical.insert(id.into());
            self.meta_dirty = true;
        } else if let Some(Record::Unsigned(op)) = self.ops.get_mut(id) {
            stamp.apply(op);
            if self.restoring.remove(id) {
                self.meta_dirty = true;
            }
        }
        self.dirty.insert(id.into());
        self.touched.insert(id.into());
    }
    /// A refusal of a pending row: a protected copy only under [`MemStore::answers_restore_copy`],
    /// receipt-bearing ones included (it stays on the device, under the read rule's ceiling).
    fn reject_sent(&mut self, id: &str, error: AckError, sent: Option<Sent<'_>>) {
        let Some(record) = self.ops.get(id).filter(|r| r.seq.is_none()) else { return };
        if protected_record(record) && !self.answers_restore_copy(record, sent) {
            return;
        }
        self.rejected.insert(id.into(), error);
        self.touched.insert(id.into());
        self.meta_dirty = true;
    }
    fn relist_upgraded(&mut self) {
        // an op of a unit comes back only with its whole unit: every op of it still here, and each
        // refused only `upgrade_required` or not refused at all; a unit refused for good on any
        // other ground stays refused, never a fragment sent alone (Astra d547 M4)
        let eligible = |id: &str| match self.ops.get(id) {
            None => false,
            Some(_) => self.rejected.get(id).is_none_or(|e| e.code == UPGRADE_REQUIRED),
        };
        let back: Vec<String> = self
            .rejected
            .iter()
            .filter(|(_, e)| e.code == UPGRADE_REQUIRED)
            .filter(|(id, _)| self.ops.get(*id).is_none_or(|o| o.unit.iter().all(|u| eligible(u))))
            .map(|(id, _)| id.clone())
            .collect();
        if back.is_empty() {
            return;
        }
        for id in back {
            self.rejected.remove(&id);
            // shown again, as pending, in its own place
            self.touched.insert(id);
        }
        // a refused restore copy never left the restoring list: it goes again from its place there
        self.restore_version += 1;
        self.meta_dirty = true;
        self.relist_unsent(true);
    }
    fn pending_creates(&self) -> Vec<(String, Dep)> {
        // no op copies: this runs once per pump
        self.pending_records(false).filter_map(|o| created_dep(o).map(|dep| (o.id.clone(), dep))).collect()
    }
    fn restoring_creates(&self) -> Vec<(String, Dep)> {
        self.pending_records(true).filter_map(|o| created_dep(o).map(|dep| (o.id.clone(), dep))).collect()
    }
    fn restore_version(&self) -> u64 {
        self.restore_version
    }
    fn unaccepted(&self, id: &str) -> bool {
        self.ops.get(id).is_some_and(|o| self.wants(o))
    }
    fn outbox_len(&self) -> usize {
        self.pending_records(false).count() + self.pending_records(true).count()
    }

    fn pending(&self, skip: &BTreeSet<String>, limit: usize, restore: bool) -> Vec<Op> {
        self.pending_records(restore)
            .filter_map(|record| match record {
                Record::Unsigned(op) => Some(op),
                Record::WithEvidence(_) => None,
            })
            .filter(|op| !skip.contains(&op.id))
            .take(limit)
            .cloned()
            .collect()
    }
    fn pending_record_page(&self, skip: &BTreeSet<String>, limit: usize, restore: bool) -> Vec<Record> {
        self.pending_records(restore).filter(|record| !skip.contains(&record.id)).take(limit).cloned().collect()
    }
    fn pending_unit(&self, ids: &[String]) -> Vec<Record> {
        // an unsent new op: in the outbox, not a restore copy, not given up ([`MemStore::pending_records`])
        ids.iter()
            .filter_map(|id| self.ops.get(id))
            .filter(|o| {
                o.seq.is_none() && !self.is_restoring(&o.id) && self.wants(o) && self.local_order.contains(&o.id)
            })
            .cloned()
            .collect()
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
                o.set_local_seq(None);
                // a restore copy goes alone: one saved with its unit (an older build) loses it; a copy
                // with a receipt is the server's own, which never carries one
                if let Record::Unsigned(op) = o {
                    op.unit.clear();
                }
            }
            // an awaiting copy of the last epoch is a restore copy of this one: same body, same
            // receipt, the restore queue's ceiling instead of the awaiting one
            self.awaiting_canonical.remove(&id);
            self.dirty.insert(id.clone());
            self.touched.insert(id.clone());
            self.restoring.push(id);
        }
        self.restore_version += 1;
        self.meta_dirty = true;
    }
    fn digest(&self, scope: &str) -> Digest {
        Digest::of(self.ops.values().filter(|o| o.scope == scope && o.seq.is_some()).map(|o| o.id.as_str()))
    }
    fn digest_kept(&self, scope: &str, keep: &BTreeSet<String>) -> Digest {
        Digest::of(
            self.ops
                .values()
                .filter(|o| o.scope == scope && o.seq.is_some() && keep.contains(&o.id))
                .map(|o| o.id.as_str()),
        )
    }
    fn restore_pending(&self) -> bool {
        self.pending_records(true).next().is_some()
    }
    fn reset_scope(&mut self, scope: &str) {
        self.cursors.insert(scope.into(), 0);
        self.meta_dirty = true;
    }
    fn trim(&mut self, window: i64) {
        let gone: Vec<String> = self
            .ops
            .values()
            .filter(|o| o.seq.is_some() && outside_window(o, Some(window)) && !self.is_restoring(&o.id))
            .map(|o| o.id.clone())
            .collect();
        for id in gone {
            self.remove_row(id);
        }
    }
    fn trim_ids(&mut self, window: i64, ids: &[String]) {
        for id in ids {
            let out = self
                .ops
                .get(id)
                .is_some_and(|o| o.seq.is_some() && outside_window(o, Some(window)) && !self.is_restoring(id));
            if out {
                self.remove_row(id.clone());
            }
        }
    }
    fn forget(&mut self, scope: &str) {
        self.evict(scope, &BTreeSet::new());
        let restoring: BTreeSet<String> = self
            .restoring
            .iter()
            .filter(|id| self.ops.get(*id).is_some_and(|o| o.scope == scope))
            .map(str::to_string)
            .collect();
        if restoring.is_empty() {
            return;
        }
        self.restoring.retain(|id| !restoring.contains(id));
        self.meta_dirty = true;
        for id in restoring {
            self.remove_row(id);
        }
    }
    fn evict(&mut self, scope: &str, keep: &BTreeSet<String>) {
        let gone: Vec<String> = self
            .ops
            .values()
            .filter(|o| o.scope == scope && o.seq.is_some() && !keep.contains(&o.id) && !self.is_restoring(&o.id))
            .map(|o| o.id.clone())
            .collect();
        for id in gone {
            self.remove_row(id);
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
        // The one classifier for "which `(table, entity)` does this op create" (D-443): a create or
        // append, or an upsert-only `set`, so a pending `list.set` reads `Pending` like a
        // `message.send` reads `Pending` — the same answer the pump holds a dependent behind.
        for o in self
            .ops
            .values()
            .filter(|o| o.id != skip_op_id && created_dep(o).is_some_and(|dep| dep.table == table && dep.id == dep_id))
        {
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
        // what is stored and sent on carries no unit, a restore copy's included (the server's
        // `accept_held`; a unit was checked whole before its ops come here)
        o.unit.clear();
        let conn = self.conns.get(device).cloned();
        let Some(conn) = conn else {
            return (AckResult::err(o.id, "unauthenticated", "no session".into(), true), None);
        };
        // a duplicate is answered as stored only to its own account, or to a restore copy of an op
        // the pusher may read; another account's op is never told of (Astra d547 H1): the op is
        // judged as one whose id is free, and refused where it would be stored (the server's
        // `ingest::accept_op`)
        let mut id_taken = false;
        if let Some(&i) = self.by_id.get(&o.id) {
            let stored = &self.log[i];
            if stored.account_id.as_deref() == Some(conn.account.as_str())
                || (restore && conn.scopes.contains(&stored.scope))
            {
                return (AckResult::ok(stored), None);
            }
            id_taken = true;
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
        if id_taken {
            return (AckResult::err(o.id, "unprocessable", id_unusable(&o.kind), false), None);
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
                        read_only: None,
                        enabled_caps: release_enabled_caps(),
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
                let mut ops = ops.into_iter().peekable();
                while let Some(o) = ops.next() {
                    if restore || o.unit.is_empty() {
                        let (r, new) = self.accept(device, o, now, restore);
                        results.push(r);
                        fresh.extend(new);
                        continue;
                    }
                    // a unit (D-547), all or none, as the server's `accept_unit`
                    let mut run = vec![o];
                    while let Some(next) = ops.next_if(|n| n.unit == run[0].unit) {
                        run.push(next);
                    }
                    let account = self.conns[device].account.clone();
                    let mine = |id: &str| {
                        Ok::<_, std::convert::Infallible>(
                            self.by_id.get(id).is_some_and(|&i| self.log[i].account_id.as_deref() == Some(&account)),
                        )
                    };
                    let Ok(refused) = unit_refusal(&run, mine);
                    if let Some(rs) = refused {
                        results.extend(rs);
                        continue;
                    }
                    let saved = self.clone();
                    let mut rs = Vec::new();
                    let mut news = Vec::new();
                    // what was stored before this push: answered as stored, whatever the unit's fate
                    let mut before = BTreeSet::new();
                    for o in run {
                        let (r, new) = self.accept(device, o, now, false);
                        if r.error.is_none() && new.is_none() {
                            before.insert(r.id.clone());
                        }
                        rs.push(r);
                        news.extend(new);
                    }
                    match unit_answers(rs, &before) {
                        Ok(rs) => {
                            results.extend(rs);
                            fresh.extend(news);
                        }
                        Err(rs) => {
                            *self = saved;
                            results.extend(rs);
                        }
                    }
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
            unit: Vec::new(),
        }
    }

    #[test]
    fn ops_admission_counts_repair_ids_before_filtering_the_window() {
        let scope = "space:s";
        for typed in [false, true] {
            let mut store = MemStore::default();
            let mut engine = ClientEngine::new("d");
            let old = confirmed(1, scope);
            let fresh = confirmed(3, scope);
            engine.window = Some(2);
            engine.start_repair(&mut store, scope, &mut Vec::new());
            let rows = vec![old.clone(), fresh.clone()];
            if typed {
                engine.on_records(&mut store, scope, rows.into_iter().map(Record::Unsigned).collect(), 5);
                engine.on_records(&mut store, scope, Vec::new(), 4);
            } else {
                engine.on_frame(&mut store, Frame::Ops { scope: scope.into(), ops: rows, to: 5 });
                engine.on_frame(&mut store, Frame::Ops { scope: scope.into(), ops: Vec::new(), to: 4 });
            }
            assert_eq!(engine.repairing[scope], BTreeSet::from([old.id.clone(), fresh.id.clone()]));
            assert!(!store.ops.contains_key(&old.id));
            assert_eq!(store.cursor(scope), 5, "even a later page with a smaller cursor cannot rewind it");
            assert_eq!(store.take_dirty(), (vec![fresh], true));
            assert_eq!(store.take_dirty(), (vec![], false));
        }
    }

    /// Helpers for the pump tests: a live engine over `store`, the ids of one push's ops, and an
    /// ack accepting them from sequence `from`.
    fn live(store: &mut MemStore) -> ClientEngine {
        let mut engine = ClientEngine::new("d");
        let scopes = vec!["space:s".to_string(), "account:a".to_string()];
        store.set_scopes(&scopes);
        engine.on_frame(
            store,
            Frame::Welcome {
                server_time: 0,
                epoch: "e1".into(),
                account_id: "a".into(),
                offset_ms: 0,
                scopes,
                max_seq: BTreeMap::new(),
                reconcile: false,
                core_min: String::new(),
                read_only: None,
                enabled_caps: Vec::new(),
            },
        );
        engine
    }

    fn local(n: i64, scope: &str, kind: &str, entity: &str, payload: serde_json::Value) -> Op {
        let mut o = confirmed(n, scope);
        o.seq = None;
        o.kind = kind.into();
        o.entity_id = Some(entity.into());
        o.payload = payload;
        o
    }

    fn pushed(frames: &[Frame]) -> Vec<String> {
        frames
            .iter()
            .flat_map(|f| match f {
                Frame::Push { ops, .. } => ops.iter().map(|o| o.id.clone()).collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect()
    }

    fn batches(frames: &[Frame]) -> Vec<(String, Vec<String>)> {
        frames
            .iter()
            .filter_map(|f| match f {
                Frame::Push { batch, ops, .. } => Some((batch.clone(), ops.iter().map(|o| o.id.clone()).collect())),
                _ => None,
            })
            .collect()
    }

    fn accepted(batch: &str, ids: &[String], from: i64) -> Frame {
        Frame::Ack {
            batch: batch.into(),
            results: ids
                .iter()
                .enumerate()
                .map(|(i, id)| AckResult {
                    id: id.clone(),
                    seq: Some(from + i as i64),
                    occurred_at: Some(from + i as i64),
                    received_at: Some(from + i as i64),
                    account_id: None,
                    device_id: None,
                    error: None,
                })
                .collect(),
        }
    }

    /// Put `batch` in flight carrying `ops`, as the pump would have: for a test of the answer logic
    /// that answers ops the pump holds back (r17: an answer changes only what its batch carried).
    fn carried(engine: &mut ClientEngine, batch: &str, ops: &[&Op]) {
        let flight = Flight {
            ids: ops.iter().map(|o| (o.id.clone(), o.scope.clone())).collect(),
            frozen: ops.iter().map(|o| Record::Unsigned((*o).clone())).collect::<Vec<_>>().into(),
            records_on_wire: false,
            restore: false,
        };
        engine.in_flight.insert(batch.into(), flight);
    }

    fn held(batch: &str, ids: &[String], after_ms: i64) -> Frame {
        Frame::Ack {
            batch: batch.into(),
            results: ids.iter().map(|id| AckResult::later(id.clone(), "slow_mode", "wait".into(), after_ms)).collect(),
        }
    }

    /// Finding 6 of the operator review (D-167): a dependent op waits for the op it names, while
    /// that op is in flight or held. The server refuses a write whose parent it has not seen
    /// (`forbidden`, no retry) and a refused op is never sent again, so a reaction sent before its
    /// message — or a send into a channel made offline — would be lost when the parent is held
    /// through a suspension and answered later. Creation order alone is not enough: the parent can
    /// be held while the dependent is still queued.
    #[test]
    fn a_dependent_op_waits_for_the_one_it_names() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let send = local(1, scope, "message.send", "m1", serde_json::json!({"channel_id": "c1", "text": "hi"}));
        store.add_local(send.clone());
        let first = batches(&engine.pump(&store));
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].1, vec![send.id.clone()]);

        // written while the message is still in flight: it must not go out yet
        let react = local(2, scope, "reaction.add", "m1", serde_json::json!({"target_id": "m1"}));
        store.add_local(react.clone());
        assert!(engine.pump(&store).is_empty(), "the reaction waits for its message to be accepted");

        // the message is held (the account was suspended): it still must not overtake it
        engine.on_frame(&mut store, held(&first[0].0, std::slice::from_ref(&send.id), 30_000));
        assert!(engine.held.contains_key(&send.id));
        assert!(engine.pump(&store).is_empty(), "nor while the message is held");

        // the hold ends: the message goes again, alone — a dependent never rides with the op that
        // creates what it names (the server could hold the message and then judge the reaction)
        engine.now += 31_000;
        let second = batches(&engine.pump(&store));
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].1, vec![send.id.clone()], "the message alone");
        // a pin written meanwhile waits for the same ack
        let pin = local(3, scope, "message.pin", "m1", serde_json::json!({"message_id": "m1"}));
        store.add_local(pin.clone());
        assert!(engine.pump(&store).is_empty(), "the pin waits for the message's ack");

        // accepted: the reaction and the pin follow
        let after = engine.on_frame(&mut store, accepted(&second[0].0, std::slice::from_ref(&send.id), 1));
        let next = batches(&after);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].1, vec![react.id.clone(), pin.id.clone()], "in creation order, after their message");
    }

    /// P-3 of the second review (D-167 finding 6): a dependent never rides in the same batch as the
    /// op that creates what it names, even when both were written together offline. The server
    /// answers a batch op by op and can hold the parent (`slow_mode`, `blob_pending`) without
    /// storing it, then judge the dependent against a log that lacks it — a permanent refusal.
    #[test]
    fn a_dependent_never_rides_in_the_same_batch_as_what_it_names() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let send = local(1, scope, "message.send", "m1", serde_json::json!({"channel_id": "c1", "text": "hi"}));
        let react = local(2, scope, "reaction.add", "m1", serde_json::json!({"target_id": "m1"}));
        store.add_local(send.clone());
        store.add_local(react.clone());
        let first = batches(&engine.pump(&store));
        assert_eq!(first.len(), 1, "the send alone");
        assert_eq!(first[0].1, vec![send.id.clone()]);
        // independent ops are not delayed by it: a pref set in the account scope goes at once
        let pref = local(3, "account:a", "pref.set", "a", serde_json::json!({"key": "k", "value": 1}));
        store.add_local(pref.clone());
        let more = batches(&engine.pump(&store));
        assert_eq!(pushed_of(&more), vec![pref.id.clone()]);
        // the reaction goes once the send is accepted
        let after = engine.on_frame(&mut store, accepted(&first[0].0, std::slice::from_ref(&send.id), 1));
        assert_eq!(pushed(&after), vec![react.id.clone()]);
    }

    /// Ops written as one unit (`Op::unit`, SYNC §6.5): every one of them names the same ids.
    fn unit(ops: &mut [&mut Op]) {
        let ids: Vec<String> = ops.iter().map(|o| o.id.clone()).collect();
        for o in ops.iter_mut() {
            o.unit = ids.clone();
        }
    }

    /// R2d2b r2 (Astra High 1): a semantic save (the old row's end, the new row, the Journal note)
    /// is one unit. With one or two places left in a batch, the pump closes the batch before it
    /// rather than sending the old row's end (or the new row without its dates) on its own.
    #[test]
    fn a_unit_never_splits_across_batches() {
        for left in [1usize, 2, 3] {
            let mut store = MemStore::default();
            let mut engine = live(&mut store);
            for n in 0..(BATCH_OPS - left) as i64 {
                let e = format!("k{n}");
                store.add_local(local(
                    1000 + n,
                    "account:a",
                    "pref.set",
                    &e,
                    serde_json::json!({"key": e, "value": 1}),
                ));
            }
            let mut end = local(5000, "account:a", "relationship.set", "old", serde_json::json!({"until_at": 9}));
            let mut new = local(5001, "account:a", "relationship.set", "new", serde_json::json!({"since_at": 9}));
            let mut note = local(5002, "account:a", "post.create", "p", serde_json::json!({"kind": "note"}));
            unit(&mut [&mut end, &mut new, &mut note]);
            let ids = vec![end.id.clone(), new.id.clone(), note.id.clone()];
            for o in [end, new, note] {
                store.add_local(o);
            }
            let sent = batches(&engine.pump(&store));
            let with: Vec<&Vec<String>> =
                sent.iter().map(|(_, b)| b).filter(|b| ids.iter().any(|id| b.contains(id))).collect();
            assert_eq!(with.len(), 1, "{left} left: the unit rides in exactly one batch");
            assert_eq!(
                with[0].iter().filter(|id| ids.contains(id)).cloned().collect::<Vec<_>>(),
                ids,
                "whole, in order"
            );
            assert!(sent.iter().all(|(_, b)| b.len() <= BATCH_OPS));
            if left < 3 {
                assert_eq!(sent[0].1.len(), BATCH_OPS - left, "{left} left: the first batch closes before the unit");
            }
        }
    }

    /// A unit goes when every one of its ops may go: one waiting on an op outside it (in flight)
    /// holds them all, and one naming what another op of the same unit creates rides with it, since
    /// the server takes a unit whole or not at all (SYNC §6.5).
    #[test]
    fn a_unit_waits_whole_and_carries_its_own_dependents() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let parent = local(1, scope, "message.send", "m1", serde_json::json!({"channel_id": "c1", "text": "hi"}));
        store.add_local(parent.clone());
        let first = batches(&engine.pump(&store));
        assert_eq!(first[0].1, vec![parent.id.clone()]);
        let mut own = local(2, scope, "message.send", "m2", serde_json::json!({"channel_id": "c1", "text": "two"}));
        let mut react = local(3, scope, "reaction.add", "m1", serde_json::json!({"target_id": "m1"}));
        unit(&mut [&mut own, &mut react]);
        store.add_local(own.clone());
        store.add_local(react.clone());
        assert_eq!(pushed(&engine.pump(&store)), Vec::<String>::new(), "m2 does not go without the reaction");
        let after = engine.on_frame(&mut store, accepted(&first[0].0, std::slice::from_ref(&parent.id), 1));
        assert_eq!(
            batches(&after).iter().map(|(_, b)| b.clone()).collect::<Vec<_>>(),
            vec![vec![own.id.clone(), react.id.clone()]]
        );
        // inside one unit a dependent rides with the op that creates what it names
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let mut send = local(4, scope, "message.send", "m3", serde_json::json!({"channel_id": "c1", "text": "three"}));
        let mut on = local(5, scope, "reaction.add", "m3", serde_json::json!({"target_id": "m3"}));
        unit(&mut [&mut send, &mut on]);
        store.add_local(send.clone());
        store.add_local(on.clone());
        assert_eq!(
            batches(&engine.pump(&store)).iter().map(|(_, b)| b.clone()).collect::<Vec<_>>(),
            vec![vec![send.id.clone(), on.id.clone()]]
        );
    }

    /// Astra d547 H2: a unit waiting on an op outside it, in flight or held, stays waiting however
    /// often the pump runs: a second pump never treats it as a cycle to break.
    #[test]
    fn a_waiting_unit_stays_waiting_on_every_pump() {
        let scope = "space:s";
        for hold in [false, true] {
            let mut store = MemStore::default();
            let mut engine = live(&mut store);
            let parent = local(1, scope, "message.send", "m1", serde_json::json!({"channel_id": "c1", "text": "hi"}));
            store.add_local(parent.clone());
            let first = batches(&engine.pump(&store));
            if hold {
                engine.on_frame(&mut store, held(&first[0].0, std::slice::from_ref(&parent.id), 60_000));
            }
            // the independent op comes first in the unit, the dependent second
            let mut own = local(2, scope, "message.send", "m2", serde_json::json!({"channel_id": "c1", "text": "two"}));
            let mut react = local(3, scope, "reaction.add", "m1", serde_json::json!({"target_id": "m1"}));
            unit(&mut [&mut own, &mut react]);
            store.add_local(own.clone());
            store.add_local(react.clone());
            for n in 1..=3 {
                engine.now = n * 1_000; // a held parent's tick, before its time
                assert_eq!(pushed(&engine.pump(&store)), Vec::<String>::new(), "pump {n}, held {hold}");
            }
        }
    }

    /// Astra d547 H2: a unit whose first op waits on nothing but whose other op is held does not
    /// stop an unrelated cycle behind it from being broken.
    #[test]
    fn a_free_op_of_a_held_unit_does_not_block_an_unrelated_cycle() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let mut free = local(5, "account:a", "relationship.set", "r1", serde_json::json!({"until_at": 9}));
        let mut sib = local(6, "account:a", "relationship.set", "r2", serde_json::json!({"since_at": 9}));
        unit(&mut [&mut free, &mut sib]);
        let thread = local(
            20,
            scope,
            "channel.create",
            "t2",
            serde_json::json!({"space_id": "s", "kind": "thread", "parent_message_id": "m2"}),
        );
        let msg = local(22, scope, "message.send", "m2", serde_json::json!({"channel_id": "t2", "text": "hi"}));
        for o in [&free, &sib, &thread, &msg] {
            store.add_local(o.clone());
        }
        engine.held.insert(sib.id.clone(), 60_000);
        assert_eq!(pushed(&engine.pump(&store)), vec![thread.id.clone()]);
    }

    /// A local op whose payload weighs about `kib` KiB encoded.
    fn heavy(n: i64, kib: usize) -> Op {
        let name = "x".repeat(kib * 1024);
        local(n, "account:a", "member.set", &format!("h{n}"), serde_json::json!({"name": name}))
    }

    /// Astra d547 H3: a push is filled up to [`BATCH_BYTES`] of encoded ops (SYNC §4: ≤ 500 ops or
    /// 1 MB). A unit that does not fit in what is left opens the next push, and one heavier than a
    /// batch goes alone in its own.
    #[test]
    fn a_unit_after_a_nearly_full_batch_opens_the_next_push() {
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let singles: Vec<Op> = (1..=4).map(|n| heavy(n, 200)).collect();
        for o in &singles {
            store.add_local(o.clone());
        }
        let (mut a, mut b) = (heavy(10, 200), heavy(11, 200));
        unit(&mut [&mut a, &mut b]);
        store.add_local(a.clone());
        store.add_local(b.clone());
        let big: Vec<Op> = {
            let mut ops: Vec<Op> = (20..26).map(|n| heavy(n, 200)).collect();
            let mut refs: Vec<&mut Op> = ops.iter_mut().collect();
            unit(&mut refs);
            ops
        };
        for o in &big {
            store.add_local(o.clone());
        }
        let sent = batches(&engine.pump(&store)).into_iter().map(|(_, ids)| ids).collect::<Vec<_>>();
        assert_eq!(
            sent,
            vec![
                singles.iter().map(|o| o.id.clone()).collect::<Vec<_>>(),
                vec![a.id.clone(), b.id.clone()],
                big.iter().map(|o| o.id.clone()).collect::<Vec<_>>(),
            ]
        );
    }

    /// Astra d547 H3: a unit too heavy for one push (queued by an older build) is refused on the
    /// device, as a change it can show, instead of being sent again forever.
    #[test]
    fn a_queued_unit_too_heavy_to_send_is_refused_on_the_device() {
        let mut store = MemStore::default();
        let mut ops: Vec<Op> = (1..=30).map(|n| heavy(n, 230)).collect();
        {
            let mut refs: Vec<&mut Op> = ops.iter_mut().collect();
            unit(&mut refs);
        }
        for o in &ops {
            store.add_local(o.clone());
        }
        let engine = live(&mut store);
        assert!(engine.in_flight.is_empty(), "never sent");
        assert_eq!(store.rejected.len(), 30);
        assert!(store.rejected.values().all(|e| e.code == "too_large" && !e.retry));
    }

    /// The server answers a unit as one: held together, they go again together.
    #[test]
    fn a_held_unit_goes_again_whole() {
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let mut a = local(1, "account:a", "relationship.set", "old", serde_json::json!({"until_at": 9}));
        let mut b = local(2, "account:a", "relationship.set", "new", serde_json::json!({"since_at": 9}));
        unit(&mut [&mut a, &mut b]);
        let ids = vec![a.id.clone(), b.id.clone()];
        store.add_local(a);
        store.add_local(b);
        let first = batches(&engine.pump(&store));
        assert_eq!(first[0].1, ids);
        engine.on_frame(&mut store, held(&first[0].0, &ids, 1000));
        engine.now = 2000;
        assert_eq!(batches(&engine.pump(&store)).iter().map(|(_, b)| b.clone()).collect::<Vec<_>>(), vec![ids]);
    }

    /// Helium r2 H2: a copy the server accepted carries no unit, so a restore re-push of it never
    /// sends one, and it compares equal to the server's copy.
    #[test]
    fn a_stamped_copy_carries_no_unit() {
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let mut a = local(1, "account:a", "relationship.set", "old", serde_json::json!({"until_at": 9}));
        let mut b = local(2, "account:a", "relationship.set", "new", serde_json::json!({"since_at": 9}));
        unit(&mut [&mut a, &mut b]);
        let ids = vec![a.id.clone(), b.id.clone()];
        store.add_local(a.clone());
        store.add_local(b);
        let first = batches(&engine.pump(&store));
        engine.on_frame(&mut store, accepted(&first[0].0, &ids, 1));
        assert!(ids.iter().all(|id| store.ops[id].seq.is_some() && store.ops[id].unit.is_empty()));
        let stamp = Stamp { seq: 1, occurred_at: 1, received_at: 1, account_id: "a".into(), device_id: "d".into() };
        stamp.apply(&mut a);
        assert!(a.unit.is_empty());
    }

    fn answered(id: &str) -> AckResult {
        AckResult {
            id: id.into(),
            seq: Some(1),
            occurred_at: Some(1),
            received_at: Some(1),
            account_id: Some("a".into()),
            device_id: Some("d".into()),
            error: None,
        }
    }

    /// Helium r2 H3: one answer for a whole unit (D-547). The op that failed keeps its own answer;
    /// the others are held on `unit_waiting` (never the trigger's `unknown_parent`, whose expiry is
    /// judged per op and would refuse a companion whose own parents are all here), or refused
    /// `unit_refused` once any op of the unit is refused for good.
    #[test]
    fn a_unit_is_answered_whole_and_companions_wait_on_their_own_code() {
        let later = |id: &str, code: &str| AckResult::later(id.into(), code, "not yet".into(), 30_000);
        let code = |r: &AckResult| r.error.as_ref().map(|e| (e.code.clone(), e.retry, e.retry_after_ms));
        assert_eq!(unit_answers(vec![answered("a"), answered("b")], &BTreeSet::new()).unwrap().len(), 2);
        let held = unit_answers(vec![answered("a"), later("b", "unknown_parent"), answered("c")], &BTreeSet::new())
            .unwrap_err();
        assert_eq!(
            held.iter().map(code).collect::<Vec<_>>(),
            vec![
                Some(("unit_waiting".into(), true, Some(30_000))),
                Some(("unknown_parent".into(), true, Some(30_000))),
                Some(("unit_waiting".into(), true, Some(30_000)))
            ]
        );
        let refused = unit_answers(
            vec![later("a", "slow_mode"), AckResult::err("b".into(), "forbidden", "no".into(), false), answered("c")],
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert_eq!(
            refused.iter().map(code).collect::<Vec<_>>(),
            vec![
                Some(("unit_refused".into(), false, None)),
                Some(("forbidden".into(), false, None)),
                Some(("unit_refused".into(), false, None))
            ]
        );
        // on the device: the companion is held, not refused, though its own parents are all here
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let mut a = local(1, "account:a", "relationship.set", "old", serde_json::json!({"until_at": 9}));
        let mut b = local(2, "space:s", "reaction.add", "m9", serde_json::json!({"target_id": "m9"}));
        unit(&mut [&mut a, &mut b]);
        store.add_local(a.clone());
        store.add_local(b.clone());
        let first = batches(&engine.pump(&store));
        let results =
            unit_answers(vec![answered(&a.id), later(&b.id, "unknown_parent")], &BTreeSet::new()).unwrap_err();
        engine.on_frame(&mut store, Frame::Ack { batch: first[0].0.clone(), results });
        assert!(store.rejected.is_empty(), "{:?}", store.rejected);
        assert!(engine.held.contains_key(&a.id) && engine.held.contains_key(&b.id));
    }

    /// Helium r2 M6: a cycle broken through an op of a unit never sends a member that is held.
    #[test]
    fn a_broken_cycle_never_sends_a_held_unit_member() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let mut thread = local(
            10,
            scope,
            "channel.create",
            "t1",
            serde_json::json!({"space_id": "s", "kind": "thread", "parent_message_id": "m1"}),
        );
        let mut other = local(11, "account:a", "relationship.set", "r", serde_json::json!({"until_at": 9}));
        unit(&mut [&mut thread, &mut other]);
        let msg = local(12, scope, "message.send", "m1", serde_json::json!({"channel_id": "t1", "text": "hi"}));
        for o in [&thread, &other, &msg] {
            store.add_local(o.clone());
        }
        engine.held.insert(other.id.clone(), 60_000);
        let sent = pushed(&engine.pump(&store));
        assert!(!sent.contains(&other.id) && !sent.contains(&thread.id), "{sent:?}");
    }

    /// Helium r2 L7: the reference server takes a unit all or none, as the server does.
    #[test]
    fn the_reference_server_takes_a_unit_whole_or_not_at_all() {
        let acct = "0192f8c2-0000-7000-8000-0000000000a1";
        let mut server = MemServer::new("sim");
        server.devices.insert("d".into(), acct.into());
        server.grant(acct, &format!("account:{acct}"));
        let clock = ClockReading { wall: 0, mono: None, boot_id: None };
        let hello = ClientEngine::new("d").on_connect(&mut MemStore::default(), clock, "t");
        server.on_frame("d", hello, 0);
        let member = |n: u8, scope: String| {
            let mut o = local(
                n as i64,
                &scope,
                "member.create",
                &crate::id::new_id(n as u64, [n; 10]),
                serde_json::json!({"name": "x"}),
            );
            o.id = crate::id::new_id(100 + n as u64, [n; 10]);
            o
        };
        let mut a = member(1, format!("account:{acct}"));
        let mut b = member(2, "account:0192f8c2-0000-7000-8000-0000000000b2".into());
        unit(&mut [&mut a, &mut b]);
        let out = server.on_frame("d", Frame::Push { batch: "b1".into(), ops: vec![a, b], restore: false }, 1);
        let Some((_, Frame::Ack { results, .. })) = out.into_iter().find(|(_, f)| matches!(f, Frame::Ack { .. }))
        else {
            panic!("an ack")
        };
        assert!(results.iter().all(|r| r.error.as_ref().is_some_and(|e| !e.retry)), "{results:?}");
        assert!(server.log.is_empty(), "nothing of the unit was kept");
    }

    /// Helium r3 #1: a unit refused only because the device is below its account's gate is refused
    /// `upgrade_required` whole, so D-528's recovery brings every op of it back after the upgrade and
    /// they go again together. Another refusal for good ends the unit, and decides.
    #[test]
    fn an_upgrade_brings_back_the_whole_unit() {
        let up = |id: &str| AckResult::err(id.into(), UPGRADE_REQUIRED, UPGRADE_LEVEL_TEXT.into(), false);
        let code = |r: &AckResult| r.error.as_ref().map(|e| e.code.clone());
        let rs = unit_answers(vec![answered("a"), up("b"), answered("c")], &BTreeSet::new()).unwrap_err();
        assert_eq!(rs.iter().map(code).collect::<Vec<_>>(), vec![Some(UPGRADE_REQUIRED.to_string()); 3]);
        let rs = unit_answers(
            vec![up("a"), AckResult::err("b".into(), "forbidden", "no".into(), false), answered("c")],
            &BTreeSet::new(),
        )
        .unwrap_err();
        assert_eq!(
            rs.iter().map(code).collect::<Vec<_>>(),
            vec![Some(UPGRADE_REQUIRED.into()), Some("forbidden".into()), Some("unit_refused".into())]
        );
        // on the device: refused whole, then the upgraded build's welcome sends it again whole
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let mut a = local(1, "account:a", "relationship.set", "old", serde_json::json!({"until_at": 9}));
        let mut b = local(2, "account:a", "relationship.set", "new", serde_json::json!({"since_at": 9}));
        unit(&mut [&mut a, &mut b]);
        let ids = vec![a.id.clone(), b.id.clone()];
        store.add_local(a.clone());
        store.add_local(b.clone());
        let first = batches(&engine.pump(&store));
        let results = unit_answers(vec![answered(&a.id), up(&b.id)], &BTreeSet::new()).unwrap_err();
        engine.on_frame(&mut store, Frame::Ack { batch: first[0].0.clone(), results });
        assert_eq!(store.rejected.len(), 2);
        // the welcome sends what it brought back
        let upgraded = live(&mut store);
        assert!(store.rejected.is_empty(), "{:?}", store.rejected);
        let again: Vec<Vec<String>> =
            upgraded.in_flight.values().map(|f| f.ids.iter().map(|(id, _)| id.clone()).collect()).collect();
        assert_eq!(again, vec![ids]);
    }

    /// Astra d547 M4: a unit any op of which was refused for good, for any other reason, stays
    /// refused after the upgrade: nothing of it goes again alone.
    #[test]
    fn an_upgrade_brings_back_no_part_of_a_unit_refused_for_good() {
        let up = |id: &str| AckResult::err(id.into(), UPGRADE_REQUIRED, UPGRADE_LEVEL_TEXT.into(), false);
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let mut a = local(1, "account:a", "relationship.set", "old", serde_json::json!({"until_at": 9}));
        let mut b = local(2, "account:a", "relationship.set", "new", serde_json::json!({"since_at": 9}));
        let mut c = local(3, "account:a", "relationship.set", "next", serde_json::json!({"since_at": 9}));
        unit(&mut [&mut a, &mut b, &mut c]);
        for o in [&a, &b, &c] {
            store.add_local(o.clone());
        }
        let first = batches(&engine.pump(&store));
        let results = unit_answers(
            vec![up(&a.id), AckResult::err(b.id.clone(), "forbidden", "no".into(), false), answered(&c.id)],
            &BTreeSet::new(),
        )
        .unwrap_err();
        engine.on_frame(&mut store, Frame::Ack { batch: first[0].0.clone(), results });
        assert_eq!(store.rejected.len(), 3);
        let upgraded = live(&mut store);
        assert!(upgraded.in_flight.is_empty(), "nothing of a refused unit goes again");
        assert_eq!(store.rejected.len(), 3, "{:?}", store.rejected);
    }

    /// Astra d547 M5: an op of a unit stored before this push keeps its stored answer when the unit
    /// is refused: the rollback cannot take it back, so it is never reported as refused.
    #[test]
    fn an_op_stored_before_keeps_its_answer_when_its_unit_is_refused() {
        let bad = AckResult::err("b".into(), "forbidden", "no".into(), false);
        let before: BTreeSet<String> = ["a".to_string()].into_iter().collect();
        let rs = unit_answers(vec![answered("a"), bad.clone()], &before).unwrap_err();
        assert_eq!(rs[0], answered("a"));
        assert_eq!(rs[1], bad);
        // on the reference server: A alone, then [A, bad B] as a unit
        let (mut server, acct) = two_account_server();
        let mut a = server_member(1, acct);
        let seeded = push_to(&mut server, "d", vec![a.clone()], false);
        assert_eq!(seeded[0].error, None);
        let mut b = server_member(2, acct);
        b.scope = "space:nowhere".into();
        unit(&mut [&mut a, &mut b]);
        let rs = push_to(&mut server, "d", vec![a, b], false);
        assert_eq!(rs[0], seeded[0], "A keeps its stored stamp");
        assert!(rs[1].error.as_ref().is_some_and(|e| !e.retry && e.code != "unit_refused"), "{rs:?}");
        assert_eq!(server.log.len(), 1);
    }

    /// Astra d547 L6: a run naming an op of its unit twice is refused before anything is looked up.
    /// The server's half is in `a_unit_counts_each_op_once_by_its_final_answer` (Astra d547 r3).
    #[test]
    fn a_unit_is_whole_when_its_missing_op_is_stored_already() {
        let (mut server, acct) = two_account_server();
        let mut a = server_member(1, acct);
        assert_eq!(push_to(&mut server, "d", vec![a.clone()], false)[0].error, None);
        let mut b = server_member(2, acct);
        unit(&mut [&mut a, &mut b]);
        let rs = push_to(&mut server, "d", vec![b], false);
        assert_eq!((rs.len(), rs[0].error.clone()), (1, None), "{rs:?}");
        assert_eq!(server.log.len(), 2);
    }

    #[test]
    fn a_unit_run_with_a_repeated_op_is_refused() {
        let (mut server, acct) = two_account_server();
        let mut a = server_member(1, acct);
        let mut b = server_member(2, acct);
        unit(&mut [&mut a, &mut b]);
        let rs = push_to(&mut server, "d", vec![a.clone(), b.clone(), a, b], false);
        assert!(rs.iter().all(|r| r.error.as_ref().is_some_and(|e| e.code == "bad_unit")), "{rs:?}");
        assert!(server.log.is_empty());
    }

    /// Astra d547 H1: an op whose id another account's stored op has is answered as an op whose id
    /// is free: no stamp of the stored op, nothing of its unit kept, the same refusal as a free id
    /// for an op that may not be written. Readable restore copies are still answered as stored.
    #[test]
    fn another_accounts_stored_op_is_never_a_duplicate() {
        let (mut server, acct) = two_account_server();
        let other = "0192f8c2-0000-7000-8000-0000000000b2";
        let theirs = server_member(1, other);
        assert_eq!(push_to(&mut server, "e", vec![theirs.clone()], false)[0].error, None);
        // the same id, in a scope the pusher may not write, against a free id in its place
        let mut forged = theirs.clone();
        forged.scope = "space:nowhere".into();
        forged.account_id = None;
        forged.seq = None;
        let mut free = forged.clone();
        free.id = crate::id::new_id(77, [7; 10]);
        let rs = push_to(&mut server, "d", vec![forged.clone()], false);
        let control = push_to(&mut server, "d", vec![free], false);
        assert_eq!(rs[0].seq, None, "{rs:?}");
        assert_eq!(rs[0].error, control[0].error);
        // in a scope it may write: refused, never its stamp
        let mut mine = forged.clone();
        mine.scope = format!("account:{acct}");
        let rs = push_to(&mut server, "d", vec![mine.clone()], false);
        assert!(rs[0].seq.is_none() && rs[0].account_id.is_none() && rs[0].error.is_some(), "{rs:?}");
        // in a unit: nothing of it is kept
        let mut fresh = server_member(3, acct);
        unit(&mut [&mut fresh, &mut mine]);
        let rs = push_to(&mut server, "d", vec![fresh, mine], false);
        assert!(rs.iter().all(|r| r.seq.is_none() && r.error.is_some()), "{rs:?}");
        assert_eq!(server.log.len(), 1);
    }

    /// A server with two accounts, each with one connected device (`d` for `a1`, `e` for `b2`).
    fn two_account_server() -> (MemServer, &'static str) {
        let acct = "0192f8c2-0000-7000-8000-0000000000a1";
        let other = "0192f8c2-0000-7000-8000-0000000000b2";
        let mut server = MemServer::new("sim");
        for (d, a) in [("d", acct), ("e", other)] {
            server.devices.insert(d.into(), a.into());
            server.grant(a, &format!("account:{a}"));
            let clock = ClockReading { wall: 0, mono: None, boot_id: None };
            let hello = ClientEngine::new(d).on_connect(&mut MemStore::default(), clock, "t");
            server.on_frame(d, hello, 0);
        }
        (server, acct)
    }

    fn server_member(n: u8, account: &str) -> Op {
        let mut o = local(
            n as i64,
            &format!("account:{account}"),
            "member.create",
            &crate::id::new_id(n as u64, [n; 10]),
            serde_json::json!({"name": "x"}),
        );
        o.id = crate::id::new_id(100 + n as u64, [n; 10]);
        o.account_id = None;
        o
    }

    fn push_to(server: &mut MemServer, d: &str, ops: Vec<Op>, restore: bool) -> Vec<AckResult> {
        let out = server.on_frame(d, Frame::Push { batch: "b".into(), ops, restore }, 1);
        out.into_iter()
            .find_map(|(_, f)| match f {
                Frame::Ack { results, .. } => Some(results),
                _ => None,
            })
            .unwrap()
    }

    /// Helium r3 #2: a copy demoted for a restore carries no unit (one saved by an older build may).
    #[test]
    fn a_copy_demoted_for_a_restore_carries_no_unit() {
        let mut store = MemStore::default();
        let mut o = confirmed(1, "space:s");
        o.unit = vec![o.id.clone(), crate::id::new_id(9, [9; 10])];
        let id = o.id.clone();
        store.put_remote(o);
        store.demote_for_restore("space:s");
        assert!(store.ops[&id].seq.is_none() && store.ops[&id].unit.is_empty());
    }

    /// Helium r3 #2: the reference server refuses a unit of the wrong shape, or one not whole
    /// (another account's op never completes it), and strips a unit from a restore copy, as the
    /// server does.
    #[test]
    fn the_reference_server_checks_a_unit_as_the_server_does() {
        let acct = "0192f8c2-0000-7000-8000-0000000000a1";
        let other = "0192f8c2-0000-7000-8000-0000000000b2";
        let mut server = MemServer::new("sim");
        for (d, a) in [("d", acct), ("e", other)] {
            server.devices.insert(d.into(), a.into());
            server.grant(a, &format!("account:{a}"));
            let clock = ClockReading { wall: 0, mono: None, boot_id: None };
            let hello = ClientEngine::new(d).on_connect(&mut MemStore::default(), clock, "t");
            server.on_frame(d, hello, 0);
        }
        let member = |n: u8, a: &str| {
            let mut o = local(
                n as i64,
                &format!("account:{a}"),
                "member.create",
                &crate::id::new_id(n as u64, [n; 10]),
                serde_json::json!({"name": "x"}),
            );
            o.id = crate::id::new_id(100 + n as u64, [n; 10]);
            o
        };
        let push = |server: &mut MemServer, d: &str, ops: Vec<Op>, restore: bool| {
            let out = server.on_frame(d, Frame::Push { batch: "b".into(), ops, restore }, 1);
            out.into_iter()
                .find_map(|(_, f)| match f {
                    Frame::Ack { results, .. } => Some(results),
                    _ => None,
                })
                .unwrap()
        };
        let codes = |rs: &[AckResult]| rs.iter().map(|r| r.error.as_ref().map(|e| e.code.clone())).collect::<Vec<_>>();
        // another account's op, stored
        let theirs = member(1, other);
        assert_eq!(codes(&push(&mut server, "e", vec![theirs.clone()], false)), vec![None]);
        // a unit of one op: the wrong shape
        let mut lone = member(2, acct);
        lone.unit = vec![lone.id.clone()];
        assert_eq!(codes(&push(&mut server, "d", vec![lone], false)), vec![Some("bad_unit".into())]);
        // a unit naming another account's op: not whole
        let mut mine = member(3, acct);
        mine.unit = vec![mine.id.clone(), theirs.id.clone()];
        assert_eq!(codes(&push(&mut server, "d", vec![mine], false)), vec![Some("incomplete_unit".into())]);
        assert_eq!(server.log.len(), 1);
        // a restore copy is stored without its unit
        server.restore_open = true;
        let mut copy = member(4, acct);
        copy.account_id = Some(acct.into());
        copy.unit = vec![copy.id.clone(), crate::id::new_id(9, [9; 10])];
        assert_eq!(codes(&push(&mut server, "d", vec![copy.clone()], true)), vec![None]);
        assert!(server.log.iter().all(|o| o.unit.is_empty()));
    }

    /// Helium r3 #5: a cycle whose op to send waits on a held op of its unit does not keep another,
    /// unrelated cycle of the queue from being broken.
    #[test]
    fn a_held_unit_does_not_block_an_unrelated_cycle() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let cycle = |n: i64, t: &str, m: &str| {
            (
                local(
                    n,
                    scope,
                    "channel.create",
                    t,
                    serde_json::json!({"space_id": "s", "kind": "thread", "parent_message_id": m}),
                ),
                local(n + 2, scope, "message.send", m, serde_json::json!({"channel_id": t, "text": "hi"})),
            )
        };
        let (mut thread, msg) = cycle(10, "t1", "m1");
        let mut other = local(11, "account:a", "relationship.set", "r", serde_json::json!({"until_at": 9}));
        unit(&mut [&mut thread, &mut other]);
        let (thread2, msg2) = cycle(20, "t2", "m2");
        for o in [&thread, &other, &msg, &thread2, &msg2] {
            store.add_local(o.clone());
        }
        engine.held.insert(other.id.clone(), 60_000);
        let sent = pushed(&engine.pump(&store));
        assert_eq!(sent, vec![thread2.id.clone()]);
    }

    fn pushed_of(batches: &[(String, Vec<String>)]) -> Vec<String> {
        batches.iter().flat_map(|(_, ids)| ids.clone()).collect()
    }

    /// P-1 of the second review: a head of blocked ops does not starve the outbox behind them, and
    /// the walk is bounded (see [`PUMP_SCAN`]).
    #[test]
    fn a_head_of_blocked_ops_does_not_starve_the_rest_of_the_outbox() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        // a channel made offline, held (its name or avatar is on its way)
        let channel = local(1, scope, "channel.create", "c1", serde_json::json!({"space_id": "s", "name": "c"}));
        store.add_local(channel.clone());
        let first = batches(&engine.pump(&store));
        engine.on_frame(&mut store, held(&first[0].0, std::slice::from_ref(&channel.id), 30_000));
        // 600 sends into it (all blocked) at the head, then 9 400 independent ops
        let mut blocked_ids = Vec::new();
        for n in 0..600u32 {
            let send = local(
                10 + n as i64,
                scope,
                "message.send",
                &format!("m{n}"),
                serde_json::json!({"channel_id": "c1", "text": "x"}),
            );
            blocked_ids.push(send.id.clone());
            store.add_local(send);
        }
        for n in 0..9_400u32 {
            store.add_local(local(
                1_000 + n as i64,
                "account:a",
                "pref.set",
                &format!("p{n}"),
                serde_json::json!({"key": "k", "value": 1}),
            ));
        }
        let before = engine.scanned.get();
        let out = engine.pump(&store);
        let scanned = engine.scanned.get() - before;
        let sent = pushed(&out);
        assert_eq!(sent.len(), BATCH_OPS * MAX_IN_FLIGHT, "every batch filled with independent ops");
        assert!(!sent.contains(&channel.id), "the held channel is not sent");
        assert!(!sent.iter().any(|id| blocked_ids.contains(id)), "no blocked op left");
        assert_eq!(sent.iter().collect::<crate::map::Set<_>>().len(), sent.len(), "each op once");
        assert!(scanned <= MAX_IN_FLIGHT * PUMP_SCAN, "{scanned} ops examined for one call");
        // and the walk did step past the 600 blocked ones to fill the first batch
        assert!(scanned > 600);
    }

    /// P-2 of the second review: the rule is transitive — an op that is blocked itself blocks what
    /// names it, even across the batch boundary of the walk.
    #[test]
    fn a_blocked_op_blocks_what_names_it_too() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        // A: a channel made offline, held
        let a = local(1, scope, "channel.create", "c1", serde_json::json!({"space_id": "s", "name": "c"}));
        store.add_local(a.clone());
        let first = batches(&engine.pump(&store));
        engine.on_frame(&mut store, held(&first[0].0, std::slice::from_ref(&a.id), 30_000));
        // B names A's channel; 600 independent ops; C names only B's message
        let b = local(2, scope, "message.send", "m1", serde_json::json!({"channel_id": "c1", "text": "hi"}));
        store.add_local(b.clone());
        for n in 0..600u32 {
            store.add_local(local(
                10 + n as i64,
                "account:a",
                "pref.set",
                &format!("p{n}"),
                serde_json::json!({"key": "k", "value": 1}),
            ));
        }
        let c = local(20_000, scope, "message.pin", "m1", serde_json::json!({"message_id": "m1"}));
        store.add_local(c.clone());
        let out = engine.pump(&store);
        let sent = pushed(&out);
        assert!(!sent.iter().any(|id| id == &b.id || id == &c.id), "neither B nor C goes while A is held");
        assert_eq!(sent.len(), 600, "the independents past B go, filling batches");
        for (batch, ids) in batches(&out) {
            engine.on_frame(&mut store, accepted(&batch, &ids, 100));
        }
        assert!(engine.pump(&store).is_empty(), "B waits for A, C waits for B");
        // A's hold ends: A, then B, then C, one batch each
        engine.now += 31_000;
        let step = batches(&engine.pump(&store));
        assert_eq!(pushed_of(&step), vec![a.id.clone()]);
        let acked_batch = step[0].0.clone();
        let acked_ids = step[0].1.clone();
        let step = batches(&engine.on_frame(&mut store, accepted(&acked_batch, &acked_ids, 200)));
        assert_eq!(pushed_of(&step), vec![b.id.clone()], "B after A");
        let b_batch = step[0].0.clone();
        let b_ids = step[0].1.clone();
        let step = batches(&engine.on_frame(&mut store, accepted(&b_batch, &b_ids, 300)));
        assert_eq!(pushed_of(&step), vec![c.id.clone()], "C after B");
    }

    /// The second review of the ordering rule: the rule cannot depend on the outbox being in
    /// creation order. 3 000 dependent ops sit at the head naming one held message; the walk records
    /// them and, on the next call, skips them without spending the scan budget, so an independent op
    /// behind them goes on the **second** pump — and once the parent is accepted every dependent goes,
    /// in order.
    #[test]
    fn a_head_of_more_blocked_ops_than_the_scan_bound_still_lets_the_outbox_through() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        // the held parent: a message send, held
        let parent = local(1, scope, "message.send", "m1", serde_json::json!({"channel_id": "c1", "text": "hi"}));
        store.add_local(parent.clone());
        let first = batches(&engine.pump(&store));
        engine.on_frame(&mut store, held(&first[0].0, std::slice::from_ref(&parent.id), 30_000));
        // 3 000 reactions to it at the head, then one independent write
        let mut awaited = Vec::new();
        for n in 0..3_000u32 {
            let reaction = local(10 + n as i64, scope, "reaction.add", "m1", serde_json::json!({"target_id": "m1"}));
            awaited.push(reaction.id.clone());
            store.add_local(reaction);
        }
        let independent = local(90_000, "account:a", "pref.set", "a", serde_json::json!({"key": "k", "value": 1}));
        store.add_local(independent.clone());

        // the first walk reads PUMP_SCAN candidates (all blocked) and remembers them; with nothing
        // in flight no ack would bring another pump, so the same pump goes on past them (Astra r6
        // #3) and reaches the independent op
        let before = engine.scanned.get();
        let out = engine.pump(&store);
        assert_eq!(pushed(&out), vec![independent.id.clone()], "the outbox behind the head goes");
        assert_eq!(engine.waiting(), 3_000, "the whole head is remembered");
        // the next pump skips them without spending the budget
        assert!(engine.pump(&store).is_empty());
        assert_eq!(engine.scanned.get() - before, 3_001, "each op was read once, not once per pump");

        // the hold ends: the parent, then all 3 000 dependents, in creation order
        engine.now += 31_000;
        let mut order: Vec<String> = Vec::new();
        let mut queue = batches(&engine.pump(&store));
        assert_eq!(pushed_of(&queue[..1]), vec![parent.id.clone()], "the parent first");
        let mut seq = 400;
        while order.len() < 3_000 {
            let Some((batch, ids)) = queue.first().cloned() else {
                queue = batches(&engine.pump(&store));
                continue;
            };
            queue.remove(0);
            order.extend(ids.iter().cloned());
            seq += 1;
            // an ack can push the next batch itself; a push that is not acked here would stay in
            // flight and never appear in `order`
            let more = engine.on_frame(&mut store, accepted(&batch, &ids, seq));
            queue.extend(batches(&more));
        }
        let dependents: Vec<String> = order.into_iter().filter(|id| id != &parent.id).collect();
        assert_eq!(dependents, awaited, "and then every dependent, in order");
        assert_eq!(engine.waiting(), 0);
    }

    /// A welcome over an outbox whose head is more blocked ops than one scan reads, with nothing in
    /// flight or held. A welcome to a connected device, as the engine is fed it: no second pump
    /// from the test, no user action.
    fn welcome_over(store: &mut MemStore) -> (ClientEngine, Vec<Frame>) {
        let mut engine = ClientEngine::new("d");
        let scopes = vec!["space:s".to_string(), "account:a".to_string()];
        store.set_scopes(&scopes);
        let out = engine.on_frame(
            store,
            Frame::Welcome {
                server_time: 0,
                epoch: "e1".into(),
                account_id: "a".into(),
                offset_ms: 0,
                scopes,
                max_seq: BTreeMap::new(),
                reconcile: false,
                core_min: String::new(),
                read_only: None,
                enabled_caps: Vec::new(),
            },
        );
        (engine, out)
    }

    /// Astra r6 finding 3 (liveness): a scan cut short by [`PUMP_SCAN`] with nothing chosen and
    /// nothing in flight has no ack coming and no hold timer, so a pump that returned there left the
    /// creator unsent until some unrelated write or a reconnect. The welcome alone must send it.
    #[test]
    fn a_welcome_sends_a_creator_behind_a_long_blocked_head() {
        let scope = "space:s";
        let mut store = MemStore::default();
        for n in 0..3_000u32 {
            store.add_local(local(
                10 + n as i64,
                scope,
                "reaction.add",
                &format!("r{n}"),
                serde_json::json!({"message_id": "m1", "emoji": "wave"}),
            ));
        }
        let parent = local(90_000, scope, "message.send", "m1", serde_json::json!({"channel_id": "c1", "text": "hi"}));
        store.add_local(parent.clone());
        let (engine, out) = welcome_over(&mut store);
        assert_eq!(pushed(&out), vec![parent.id.clone()], "the welcome sends the creator");
        assert_eq!(engine.waiting(), 3_000, "the reactions wait for its ack");
    }

    /// The same liveness for a true cycle behind a long head: the cycle check must read the whole
    /// queue (a check cut short sent nothing and scheduled nothing), and what it sends must be a
    /// member of the cycle — the earliest op of the queue is a reaction that names the cycle, which
    /// the server would refuse for good.
    #[test]
    fn a_cycle_behind_a_long_head_sends_a_member_of_the_cycle() {
        let scope = "space:s";
        let mut store = MemStore::default();
        for n in 0..2_500u32 {
            store.add_local(local(
                10 + n as i64,
                scope,
                "reaction.add",
                &format!("r{n}"),
                serde_json::json!({"message_id": "m1", "emoji": "wave"}),
            ));
        }
        // a thread whose parent is a message posted inside that thread: each names the other
        let thread = local(
            90_000,
            scope,
            "channel.create",
            "t1",
            serde_json::json!({"space_id": "s", "kind": "thread", "parent_message_id": "m1"}),
        );
        let msg = local(90_001, scope, "message.send", "m1", serde_json::json!({"channel_id": "t1", "text": "hi"}));
        store.add_local(thread.clone());
        store.add_local(msg.clone());
        let (_, out) = welcome_over(&mut store);
        assert_eq!(pushed(&out), vec![thread.id.clone()], "the earliest member of the cycle goes");
    }

    /// Sol-3: the remembered blocked ops must survive the next pump for ops that are not themselves
    /// creators. Three thousand reactions ahead of their pending message are a chain too: the first
    /// walk remembers what it read and the next one skips them without spending the scan budget and
    /// sends the message (the same pump, since nothing is in flight: Astra r6 #3). Pruning by "the
    /// blocked op's id is a creator id" dropped every reaction on the next walk, which then
    /// re-scanned the same head for ever.
    #[test]
    fn noncreating_dependents_cannot_hide_their_pending_creator() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        for n in 0..3_000u32 {
            store.add_local(local(
                10 + n as i64,
                scope,
                "reaction.add",
                &format!("r{n}"),
                serde_json::json!({"message_id": "m1", "emoji": "wave"}),
            ));
        }
        let parent = local(90_000, scope, "message.send", "m1", serde_json::json!({"channel_id": "c1", "text": "hi"}));
        store.add_local(parent.clone());

        let out = engine.pump(&store);
        assert_eq!(pushed(&out), vec![parent.id.clone()], "the message goes; the reactions still wait on it");
        assert_eq!(engine.waiting(), 3_000, "every reaction is remembered");
    }

    /// A scan cut short by [`PUMP_SCAN`] has not seen the whole outbox, so what it skipped cannot be
    /// called a cycle: 3 000 dependents ahead of the creator they name are a chain, and the walk
    /// must never push a dependent ahead of its parent (a refusal for good). The next walk skips the
    /// remembered ones and reaches the creator — in the same pump, since nothing is in flight.
    #[test]
    fn a_scan_cut_short_by_the_bound_is_not_a_cycle() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        for n in 0..3_000u32 {
            store.add_local(local(
                10 + n as i64,
                scope,
                "message.send",
                "m1",
                serde_json::json!({"channel_id": "c1", "text": "hi"}),
            ));
        }
        // the creator is last, beyond the first pump's scan
        let parent = local(90_000, scope, "channel.create", "c1", serde_json::json!({"space_id": "s", "name": "c"}));
        store.add_local(parent.clone());

        let out = engine.pump(&store);
        assert_eq!(pushed(&out), vec![parent.id.clone()], "the creator goes; no dependent ahead of it");
        assert_eq!(engine.waiting(), 3_000);
    }

    /// A true cycle (two pending ops each naming what the other creates) cannot resolve by waiting:
    /// the earliest goes, and then the other.
    #[test]
    fn a_cycle_of_two_pending_ops_does_not_deadlock() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        // a channel whose parent is the message, and the message in that channel — each names what
        // the other creates
        let channel = local(
            1,
            scope,
            "channel.create",
            "c2",
            serde_json::json!({"space_id": "s", "name": "c", "parent_message_id": "m2"}),
        );
        let message = local(2, scope, "message.send", "m2", serde_json::json!({"channel_id": "c2", "text": "hi"}));
        store.add_local(channel.clone());
        store.add_local(message.clone());
        let out = engine.pump(&store);
        assert_eq!(pushed(&out), vec![channel.id.clone()], "the earliest of the cycle goes");
        let step = batches(&out);
        let after = engine.on_frame(&mut store, accepted(&step[0].0, &step[0].1, 1));
        assert_eq!(pushed(&after), vec![message.id.clone()], "then the other");
        assert_eq!(engine.waiting(), 0);
    }

    /// A live engine over `store` whose welcome (and its pump) went through the record-aware path.
    fn live_records(store: &mut MemStore) -> (ClientEngine, Vec<Outgoing>) {
        let mut engine = ClientEngine::new("d");
        let frame = welcome(store);
        let out = engine.on_frame_records(store, frame);
        (engine, out)
    }

    fn welcome(store: &mut MemStore) -> Frame {
        let scopes = vec!["space:s".to_string(), "account:a".to_string()];
        store.set_scopes(&scopes);
        Frame::Welcome {
            server_time: 0,
            epoch: "e1".into(),
            account_id: "a".into(),
            offset_ms: 0,
            scopes,
            max_seq: BTreeMap::new(),
            reconcile: false,
            core_min: String::new(),
            read_only: None,
            enabled_caps: Vec::new(),
        }
    }

    /// D-488 phase 2C: a record-aware pump sends a receipt-bearing restore copy as its whole record,
    /// frozen when the batch was filled; the engine keeps the same records in flight, so a receipt
    /// refresh of the stored row never joins this batch, and a retry freezes the stored record
    /// again as one unit. The legacy pump leaves the copy parked. The wire text is the push's
    /// usual shape with each op written as its record.
    #[test]
    fn a_record_pump_freezes_receipt_bearing_restore_copies() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut legacy_engine = live(&mut store);
        let plain = confirmed(1, scope);
        let body = confirmed(2, scope);
        store.put_remote_record(Record::Unsigned(plain.clone()));
        store.put_remote_record(crate::server_auth::test_record(body.clone(), false));
        store.demote_for_restore(scope);
        let mut plain_copy = plain.clone();
        plain_copy.seq = None;
        let mut body_copy = body.clone();
        body_copy.seq = None;
        let frozen =
            vec![Record::Unsigned(plain_copy.clone()), crate::server_auth::test_record(body_copy.clone(), false)];

        let out = legacy_engine.pump(&store);
        assert_eq!(batches(&out), vec![("b1".to_string(), vec![plain.id.clone()])], "the receipt stays parked");

        let (mut engine, out) = live_records(&mut store);
        let [Outgoing::Push(push)] = out.as_slice() else { panic!("expected one record push: {out:?}") };
        assert!(push.restore);
        assert_eq!(&*push.records, frozen.as_slice());
        assert_eq!(engine.in_flight_records(&push.batch), Some(frozen.as_slice()));
        let rows: Vec<String> = frozen.iter().map(|r| serde_json::to_string(r).unwrap()).collect();
        assert!(rows[1].contains("\"server_auth\":{"));
        let wire = out[0].to_wire();
        assert_eq!(
            wire,
            format!(r#"{{"t":"push","batch":"{}","ops":[{}],"restore":true}}"#, push.batch, rows.join(","))
        );
        // the legacy reader still reads the same batch (it has no receipt field to keep)
        let Frame::Push { batch, ops, restore: true } = serde_json::from_str::<Frame>(&wire).unwrap() else {
            panic!("expected a push");
        };
        assert_eq!((batch, ops), (push.batch.clone(), vec![plain_copy, body_copy.clone()]));

        // a receipt refresh of the stored copy while the batch is on its way
        let refreshed = crate::server_auth::test_record(body_copy, true);
        store.ops.insert(body.id.clone(), refreshed.clone());
        assert_eq!(engine.in_flight_records(&push.batch), Some(frozen.as_slice()), "the batch keeps its pair");

        // a retry freezes what the store holds then, receipt and body together
        engine.on_disconnect();
        assert_eq!(engine.in_flight_records(&push.batch), None);
        let frame = welcome(&mut store);
        let out = engine.on_frame_records(&mut store, frame);
        let [Outgoing::Push(retry)] = out.as_slice() else { panic!("expected the retry: {out:?}") };
        assert_eq!(&*retry.records, [frozen[0].clone(), refreshed].as_slice());
    }

    /// A restore cycle through a receipt-bearing copy: the record-aware cycle break sends the
    /// earliest member as its whole record. The legacy queue does not list that creator, so the
    /// legacy pump leaves the cycle as it is rather than send the dependent first.
    #[test]
    fn a_record_pump_breaks_a_restore_cycle_with_the_whole_record() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut legacy_engine = live(&mut store);
        let mut channel = local(
            1,
            scope,
            "channel.create",
            "c2",
            serde_json::json!({"space_id": "s", "name": "c", "parent_message_id": "m2"}),
        );
        let mut message = local(2, scope, "message.send", "m2", serde_json::json!({"channel_id": "c2", "text": "hi"}));
        channel.seq = Some(1);
        message.seq = Some(2);
        store.put_remote_record(crate::server_auth::test_record(channel.clone(), false));
        store.put_remote_record(Record::Unsigned(message));
        store.demote_for_restore(scope);
        assert!(legacy_engine.pump(&store).is_empty(), "the dependent never goes ahead of its creator");

        let (engine, out) = live_records(&mut store);
        channel.seq = None;
        let expected = [crate::server_auth::test_record(channel, false)];
        let [Outgoing::Push(push)] = out.as_slice() else { panic!("expected one record push: {out:?}") };
        assert!(push.restore);
        assert_eq!(&*push.records, expected.as_slice(), "the earliest member of the cycle, receipt and all");
        assert_eq!(engine.in_flight_records(&push.batch), Some(expected.as_slice()));
    }

    /// Without receipts the record-aware output is the legacy output: the same batches and the
    /// same wire text, frame for frame.
    #[test]
    fn a_record_pump_writes_the_legacy_frames_for_unsigned_rows() {
        let scope = "space:s";
        let mut store = MemStore::default();
        for n in 1..=3 {
            store.put_remote_record(Record::Unsigned(confirmed(n, scope)));
        }
        store.demote_for_restore(scope);
        store.add_local(local(9, scope, "message.send", "m9", serde_json::json!({"channel_id": "c1", "text": "x"})));
        let mut twin = store.clone();
        let (engine, out) = live_records(&mut store);
        let mut legacy_engine = ClientEngine::new("d");
        let frame = welcome(&mut twin);
        let legacy_out = legacy_engine.on_frame(&mut twin, frame);
        assert_eq!(out.len(), 2, "a restore batch and a batch of new ops");
        let wire: Vec<String> = out.iter().map(Outgoing::to_wire).collect();
        let legacy_wire: Vec<String> = legacy_out.iter().map(|f| serde_json::to_string(f).unwrap()).collect();
        assert_eq!(wire, legacy_wire);
        assert!(engine.in_flight_records("b1").is_some() && legacy_engine.in_flight_records("b1").is_none());
    }

    // ── D-488 phase 2C item 3: the protected ack state machine ──────────────────────────────────

    /// A server copy of the server device (a legacy protected row with no receipt).
    fn server_copy(n: i64, scope: &str) -> Op {
        let mut o = confirmed(n, scope);
        o.device_id = Some(crate::access::reference::SERVER_DEVICE.into());
        o
    }

    /// A server-only kind from an ordinary device: protected by its kind alone.
    fn tally_copy(n: i64, scope: &str) -> Op {
        let mut o = confirmed(n, scope);
        o.kind = "message.poll_tally".into();
        o
    }

    /// `records`, stored confirmed and then demoted by a reconcile: the restore queue in order.
    fn restoring(records: &[Record]) -> MemStore {
        let mut store = MemStore::default();
        for record in records {
            store.put_remote_record(record.clone());
        }
        store.demote_for_restore("space:s");
        store
    }

    /// An ack of `ids` from seq `from` whose stamps disagree with every stored copy.
    fn mismatched(batch: &str, ids: &[String], from: i64) -> Frame {
        let Frame::Ack { batch, mut results } = accepted(batch, ids, from) else { unreachable!() };
        for r in &mut results {
            r.account_id = Some("x".into());
            r.device_id = Some("y".into());
            r.occurred_at = Some(900);
            r.received_at = Some(901);
        }
        Frame::Ack { batch, results }
    }

    fn refused(batch: &str, ids: &[String]) -> Frame {
        Frame::Ack {
            batch: batch.into(),
            results: ids.iter().map(|id| AckResult::err(id.clone(), "forbidden", "no".into(), false)).collect(),
        }
    }

    fn with_seq(record: &Record, seq: Option<i64>) -> Record {
        let mut r = record.clone();
        r.set_local_seq(seq);
        r
    }

    fn record_pushes(out: &[Outgoing]) -> Vec<(String, Vec<Record>)> {
        out.iter()
            .filter_map(|o| match o {
                Outgoing::Push(p) => Some((p.batch.clone(), p.records.to_vec())),
                Outgoing::Frame(_) => None,
            })
            .collect()
    }

    fn ids_of(records: &[Record]) -> Vec<String> {
        records.iter().map(|r| r.id.clone()).collect()
    }

    /// D-488 phase 2C: a stamp-only ack of the restore batch that carried a protected copy — a
    /// receipt, a legacy row of the server device, a server-only kind — gives the copy the ack's
    /// `seq` and nothing else: its body, its stamps and its receipt stay. It leaves the outbox (the
    /// record pump no longer sends it after every ack) and waits for its canonical record, saved
    /// with the outbox. An ordinary copy in the same batch is stamped as before. The canonical
    /// delivery replaces each whole record and clears the marker.
    #[test]
    fn a_protected_restore_ack_takes_only_the_seq_and_awaits_the_canonical_record() {
        let scope = "space:s";
        let plain = Record::Unsigned(confirmed(1, scope));
        let receipt = crate::server_auth::test_record(confirmed(2, scope), false);
        let legacy = Record::Unsigned(server_copy(3, scope));
        let tally = Record::Unsigned(tally_copy(4, scope));
        let mut store = restoring(&[plain.clone(), receipt.clone(), legacy.clone(), tally.clone()]);
        let (mut engine, out) = live_records(&mut store);
        let [(batch, sent)]: [_; 1] = record_pushes(&out).try_into().unwrap();
        assert_eq!(ids_of(&sent), ids_of(&[plain.clone(), receipt.clone(), legacy.clone(), tally.clone()]));
        store.take_dirty_records();

        let out = engine.on_frame_records(&mut store, mismatched(&batch, &ids_of(&sent), 40));
        assert!(record_pushes(&out).is_empty(), "nothing goes again: {out:?}");
        let Record::Unsigned(stamped) = &store.ops[&plain.id] else { panic!("expected the plain row") };
        assert_eq!((stamped.seq, stamped.account_id.as_deref(), stamped.occurred_at), (Some(40), Some("x"), Some(900)));
        assert!(!store.is_awaiting(&plain.id));
        for (record, seq) in [(&receipt, 41), (&legacy, 42), (&tally, 43)] {
            assert_eq!(store.ops[&record.id], with_seq(record, Some(seq)), "only the seq changes");
            assert!(store.is_awaiting(&record.id));
        }
        assert!(store.restoring.is_empty());
        assert_eq!((store.outbox_len(), store.restore_pending()), (0, false));
        assert!(engine.pump_records(&store).is_empty(), "the record pump does not send them again");
        let (dirty, meta) = store.take_dirty_records();
        assert_eq!((dirty.len(), meta), (4, true));
        let saved: MemStore = serde_json::from_str(&serde_json::to_string(&store).unwrap()).unwrap();
        assert_eq!(saved.awaiting_canonical, store.awaiting_canonical);

        // the authoritative delivery: whole records, a refreshed receipt and an unsigned server row
        let mut body = confirmed(2, scope);
        body.seq = Some(41);
        body.payload = serde_json::json!({"text": "canonical"});
        let canonical = crate::server_auth::test_record(body, true);
        let mut row = server_copy(3, scope);
        row.seq = Some(42);
        row.payload = serde_json::json!({"text": "canonical too"});
        let row = Record::Unsigned(row);
        engine.on_records(&mut store, scope, vec![canonical.clone(), row.clone()], 50);
        assert_eq!((&store.ops[&receipt.id], &store.ops[&legacy.id]), (&canonical, &row));
        assert_eq!(store.awaiting_canonical, BTreeSet::from([tally.id.clone()]));
        let (dirty, meta) = store.take_dirty_records();
        assert_eq!((dirty, meta), (vec![canonical, row], true), "row and marker in one change");
    }

    /// The canonical record arrives before the ack: it replaces the pending copy whole, and the late
    /// ack is bookkeeping only — it neither marks the canonical row awaiting nor puts its own stamps
    /// on it, whether the replacement carries a receipt or not.
    #[test]
    fn a_canonical_record_before_the_ack_leaves_the_ack_bookkeeping_only() {
        let scope = "space:s";
        let receipt = crate::server_auth::test_record(confirmed(2, scope), false);
        let legacy = Record::Unsigned(server_copy(3, scope));
        let mut store = restoring(&[receipt.clone(), legacy.clone()]);
        let (mut engine, out) = live_records(&mut store);
        let [(batch, sent)]: [_; 1] = record_pushes(&out).try_into().unwrap();

        let mut body = confirmed(2, scope);
        body.seq = Some(7);
        let canonical = crate::server_auth::test_record(body, true);
        let mut row = server_copy(3, scope);
        row.seq = Some(8);
        row.payload = serde_json::json!({"text": "the server's"});
        let row = Record::Unsigned(row);
        engine.on_records(&mut store, scope, vec![canonical.clone(), row.clone()], 8);
        assert!(store.restoring.is_empty() && store.awaiting_canonical.is_empty());
        store.take_dirty_records();

        let out = engine.on_frame_records(&mut store, mismatched(&batch, &ids_of(&sent), 40));
        assert!(record_pushes(&out).is_empty());
        assert_eq!((&store.ops[&receipt.id], &store.ops[&legacy.id]), (&canonical, &row));
        assert!(store.awaiting_canonical.is_empty());
        assert_eq!(store.take_dirty_records(), (vec![], false), "the ack changed nothing");
    }

    /// Only the ack of the batch that carried exactly the stored record settles a protected copy. A
    /// batch this connection does not have out (another socket's, a replay), a bare stamp, a batch
    /// that froze an older receipt, an old socket's batch after a reconnect: the copy stays queued
    /// as it is and goes again. A replayed ack never changes an awaiting copy's seq, and an ack of
    /// a copy forgotten meanwhile brings nothing back.
    #[test]
    fn stale_and_unmatched_acks_settle_no_protected_copy() {
        let scope = "space:s";
        let receipt = crate::server_auth::test_record(confirmed(2, scope), false);
        let legacy = Record::Unsigned(server_copy(3, scope));
        let mut store = restoring(&[receipt.clone(), legacy.clone()]);
        let (mut engine, out) = live_records(&mut store);
        let [(b1, sent)]: [_; 1] = record_pushes(&out).try_into().unwrap();
        let both = ids_of(&sent);
        let parked = |store: &MemStore, id: &str| store.is_restoring(id) && store.ops[id].seq.is_none();

        engine.on_frame_records(&mut store, mismatched("b9", &both, 40));
        let stamp = Stamp { seq: 5, occurred_at: 5, received_at: 5, account_id: "x".into(), device_id: "y".into() };
        store.ack(&legacy.id, &stamp);
        assert!(parked(&store, &receipt.id) && parked(&store, &legacy.id));
        assert!(store.awaiting_canonical.is_empty());

        // the stored receipt was refreshed after the batch froze the old one
        let refreshed = crate::server_auth::test_record(with_seq(&receipt, None).op().clone(), true);
        store.ops.insert(receipt.id.clone(), refreshed.clone());
        let out = engine.on_frame_records(&mut store, mismatched(&b1, &both, 40));
        assert!(parked(&store, &receipt.id), "the batch carried another receipt");
        assert!(store.is_awaiting(&legacy.id));
        let [(b2, again)]: [_; 1] =
            record_pushes(&out).try_into().unwrap_or_else(|p| panic!("expected the retry: {p:?}"));
        assert_eq!(again, vec![refreshed.clone()], "it goes again as it is now");

        // a reconnect: the old socket's batch answers nothing, the new one settles it
        engine.on_disconnect();
        let frame = welcome(&mut store);
        let out = engine.on_frame_records(&mut store, frame);
        let [(b3, again)]: [_; 1] =
            record_pushes(&out).try_into().unwrap_or_else(|p| panic!("expected the retry: {p:?}"));
        assert_eq!(again, vec![refreshed.clone()]);
        engine.on_frame_records(&mut store, mismatched(&b2, &ids_of(&again), 60));
        assert!(parked(&store, &receipt.id));
        engine.on_frame_records(&mut store, mismatched(&b3, &ids_of(&again), 70));
        assert_eq!(store.ops[&receipt.id], with_seq(&refreshed, Some(70)));
        assert!(store.is_awaiting(&receipt.id));
        engine.on_frame_records(&mut store, mismatched(&b3, &ids_of(&again), 99));
        assert_eq!(store.ops[&receipt.id].seq, Some(70), "a replayed ack changes nothing");

        // a copy forgotten while its batch was out is not brought back by the ack
        let mut store = restoring(std::slice::from_ref(&receipt));
        let (mut engine, out) = live_records(&mut store);
        let [(b1, sent)]: [_; 1] = record_pushes(&out).try_into().unwrap();
        store.forget(scope);
        engine.on_frame_records(&mut store, mismatched(&b1, &ids_of(&sent), 40));
        assert!(store.ops.is_empty() && store.awaiting_canonical.is_empty() && store.restoring.is_empty());
    }

    /// A refusal settles a protected copy under the same match: the batch that carried it refuses it
    /// (a receipt-bearing copy too: it stays on the device as a refusal), an answer from anywhere
    /// else leaves it queued.
    #[test]
    fn a_protected_refusal_needs_the_batch_that_carried_it() {
        let scope = "space:s";
        let receipt = crate::server_auth::test_record(confirmed(2, scope), false);
        let legacy = Record::Unsigned(server_copy(3, scope));
        let mut store = restoring(&[receipt.clone(), legacy.clone()]);
        let (mut engine, out) = live_records(&mut store);
        let [(b1, sent)]: [_; 1] = record_pushes(&out).try_into().unwrap();
        let error = AckError { code: "forbidden".into(), message: "no".into(), retry: false, retry_after_ms: None };
        store.reject(&receipt.id, error);
        engine.on_frame_records(&mut store, refused("b9", &ids_of(&sent)));
        assert!(store.rejected.is_empty());
        assert_eq!(store.outbox_len(), 2);

        engine.on_frame_records(&mut store, refused(&b1, &ids_of(&sent)));
        assert_eq!(store.rejected.keys().cloned().collect::<BTreeSet<_>>(), BTreeSet::from_iter(ids_of(&sent)));
        assert_eq!((store.outbox_len(), store.restore_pending()), (0, false));
        assert_eq!(store.ops[&receipt.id], with_seq(&receipt, None), "kept whole");
        assert!(store.readable(&receipt.id, Read::Issue).is_some(), "this account's own refusal is listed");
        assert!(store.awaiting_canonical.is_empty());
    }

    /// An awaiting copy leaves only with its row — a repair's sweep, a lost scope, the window trim
    /// after the restore window closed (D-467) — and a new reconcile makes it a restore copy again.
    #[test]
    fn awaiting_copies_leave_only_with_their_row_or_a_new_restore() {
        let scope = "space:s";
        let receipt = crate::server_auth::test_record(confirmed(2, scope), false);
        let awaiting = |extra: &[Record]| {
            let mut records = vec![receipt.clone()];
            records.extend_from_slice(extra);
            let mut store = restoring(&records);
            let (mut engine, out) = live_records(&mut store);
            let [(b1, _)]: [_; 1] = record_pushes(&out).try_into().unwrap();
            engine.on_frame_records(&mut store, mismatched(&b1, std::slice::from_ref(&receipt.id), 40));
            assert!(store.is_awaiting(&receipt.id));
            store.take_dirty_records();
            (store, engine)
        };
        let gone = |store: &mut MemStore| {
            assert!(!store.ops.contains_key(&receipt.id) && !store.is_awaiting(&receipt.id));
            assert!(store.removed.contains(&receipt.id));
            assert!(store.take_dirty_records().1, "the marker's removal is saved");
        };

        let (mut store, _) = awaiting(&[]);
        store.evict(scope, &BTreeSet::from([receipt.id.clone()]));
        assert!(store.is_awaiting(&receipt.id), "a sweep keeps what the repair delivered");
        store.evict(scope, &BTreeSet::new());
        gone(&mut store);

        let (mut store, _) = awaiting(&[]);
        store.forget(scope);
        gone(&mut store);

        let (mut store, _) = awaiting(&[]);
        store.trim(10);
        gone(&mut store);

        // another epoch: the same record, back in the restore queue
        let (mut store, _) = awaiting(&[]);
        store.demote_for_restore(scope);
        assert_eq!(store.ops[&receipt.id], with_seq(&receipt, None));
        assert!(store.is_restoring(&receipt.id) && store.awaiting_canonical.is_empty());

        // D-467: no trim while another restore copy is on its way; once it is answered the window
        // trim takes the awaiting copy with its marker
        let later = crate::server_auth::test_record(confirmed(20, scope), false);
        let mut store = restoring(&[receipt.clone(), later.clone()]);
        let (mut engine, out) = live_records(&mut store);
        engine.window = Some(10);
        let [(b1, _)]: [_; 1] = record_pushes(&out).try_into().unwrap();
        let mut ack = mismatched(&b1, std::slice::from_ref(&receipt.id), 40);
        if let Frame::Ack { results, .. } = &mut ack {
            results.push(AckResult::later(later.id.clone(), "slow_mode", "wait".into(), 1_000));
        }
        engine.on_frame_records(&mut store, ack);
        assert!(store.is_awaiting(&receipt.id) && store.restore_pending());
        engine.on_disconnect();
        engine.on_connect(&mut store, ClockReading { wall: 0, mono: None, boot_id: None }, "");
        assert!(store.is_awaiting(&receipt.id), "nothing is trimmed while a restore copy is pending");
        let frame = welcome(&mut store);
        engine.now = 2_000;
        let out = engine.on_frame_records(&mut store, frame);
        let [(b2, sent)]: [_; 1] =
            record_pushes(&out).try_into().unwrap_or_else(|p| panic!("expected the retry: {p:?}"));
        engine.on_frame_records(&mut store, mismatched(&b2, &ids_of(&sent), 50));
        assert!(!store.restore_pending() && store.is_awaiting(&later.id));
        engine.on_disconnect();
        engine.on_connect(&mut store, ClockReading { wall: 0, mono: None, boot_id: None }, "");
        gone(&mut store);
        assert!(store.is_awaiting(&later.id), "inside the window");
    }

    /// The legacy pump sends a protected copy that has no receipt (a server-device row) as a bare
    /// op, and its ack puts it on the awaiting list too; the receipt-bearing copy stays parked.
    #[test]
    fn a_legacy_batch_ack_puts_a_protected_unsigned_copy_on_the_awaiting_list() {
        let scope = "space:s";
        let receipt = crate::server_auth::test_record(confirmed(2, scope), false);
        let legacy = Record::Unsigned(server_copy(3, scope));
        let mut store = restoring(&[receipt.clone(), legacy.clone()]);
        let mut engine = ClientEngine::new("d");
        let frame = welcome(&mut store);
        let out = engine.on_frame(&mut store, frame);
        assert_eq!(batches(&out), vec![("b1".to_string(), vec![legacy.id.clone()])]);
        engine.on_frame(&mut store, mismatched("b1", std::slice::from_ref(&legacy.id), 40));
        assert_eq!(store.ops[&legacy.id], with_seq(&legacy, Some(40)));
        assert!(store.is_awaiting(&legacy.id));
        assert!(store.is_restoring(&receipt.id) && store.ops[&receipt.id].seq.is_none(), "still parked");
    }

    /// r16 medium: an answer that does not answer a pending protected copy (a batch this connection
    /// does not have out: an old socket's, a replay) changes nothing of it: no hold from a retry (a
    /// held copy could then be cancelled), no hold cleared by a success the store then refuses, no
    /// counter. The real batch's answer still holds it.
    #[test]
    fn a_stale_answer_changes_no_hold_of_a_protected_copy() {
        let scope = "space:s";
        let legacy = Record::Unsigned(server_copy(3, scope));
        let mut store = restoring(std::slice::from_ref(&legacy));
        let mut engine = ClientEngine::new("d");
        let frame = welcome(&mut store);
        let out = engine.on_frame(&mut store, frame);
        assert_eq!(batches(&out), vec![("b1".to_string(), vec![legacy.id.clone()])]);
        let wait = |batch: &str| Frame::Ack {
            batch: batch.into(),
            results: vec![AckResult::later(legacy.id.clone(), "busy", "wait".into(), 30_000)],
        };
        engine.on_frame(&mut store, wait("old"));
        assert!(!engine.held.contains_key(&legacy.id), "a stale retry holds nothing");
        let unknown_parent = Frame::Ack {
            batch: "old".into(),
            results: vec![AckResult::later(legacy.id.clone(), "unknown_parent", "wait".into(), 1_000)],
        };
        engine.on_frame(&mut store, unknown_parent);
        assert!(!engine.held.contains_key(&legacy.id) && !engine.unknown_parent_retries.contains_key(&legacy.id));
        engine.on_frame(&mut store, wait("b1"));
        assert!(engine.held.contains_key(&legacy.id), "the batch's own retry holds it");
        engine.on_frame(&mut store, mismatched("old", std::slice::from_ref(&legacy.id), 40));
        assert!(engine.held.contains_key(&legacy.id), "a stale success clears no hold");
        assert_eq!(store.ops[&legacy.id].seq, None);
        assert!(store.is_restoring(&legacy.id));
    }

    /// r17 (orchestrator decision on Astra's scope question): an answer changes an ordinary row only
    /// when it names a batch this connection has in flight and that batch carried the row. A success
    /// of a batch not in flight (an old socket's, a replay), or for an id its batch did not carry,
    /// stamps nothing: before, it gave the pending row a `seq`, and the real flight's success then
    /// saw one and changed nothing, so the device kept a stamp the current answer could not correct.
    /// The row stays pending, goes again after a reconnect, and takes that flight's answer.
    #[test]
    fn a_late_answer_settles_no_ordinary_row_outside_its_flight() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let a = local(1, scope, "message.send", "m1", serde_json::json!({"channel_id": "c0", "text": "a"}));
        let b = local(2, scope, "message.send", "m2", serde_json::json!({"channel_id": "c0", "text": "b"}));
        store.add_local(a.clone());
        assert_eq!(batches(&engine.pump(&store)), vec![("b1".to_string(), vec![a.id.clone()])]);
        store.add_local(b.clone());
        assert_eq!(batches(&engine.pump(&store)), vec![("b2".to_string(), vec![b.id.clone()])]);

        // a batch this connection does not have out: no stamp, no hold, no counter
        engine.on_frame(&mut store, accepted("old", std::slice::from_ref(&a.id), 40));
        assert_eq!(store.ops[&a.id].seq, None, "a stale success stamps nothing");
        let wait = Frame::Ack {
            batch: "old".into(),
            results: vec![AckResult::later(a.id.clone(), "busy", "w".into(), 30_000)],
        };
        engine.on_frame(&mut store, wait);
        assert!(!engine.held.contains_key(&a.id), "a stale retry holds nothing");
        let refused = Frame::Ack {
            batch: "old".into(),
            results: vec![AckResult::err(a.id.clone(), "forbidden", "no".into(), false)],
        };
        engine.on_frame(&mut store, refused);
        assert!(!store.rejected.contains_key(&a.id), "a stale refusal refuses nothing");

        // a batch in flight answering an id it did not carry too (b is out in b2): only a settles
        engine.on_frame(&mut store, accepted("b1", &[a.id.clone(), b.id.clone()], 50));
        assert_eq!(store.ops[&a.id].seq, Some(50));
        assert_eq!(store.ops[&b.id].seq, None, "b was not in b1");

        // a reconnect: b2's flight is gone; b goes again, and only that flight's answer settles it
        let sent = "b2".to_string();
        engine.on_disconnect();
        let frame = welcome(&mut store);
        let out = engine.on_frame(&mut store, frame);
        let (again, ids) = batches(&out).remove(0);
        assert_eq!(ids, vec![b.id.clone()]);
        assert_ne!(sent, again);
        engine.on_frame(&mut store, accepted(&sent, std::slice::from_ref(&b.id), 60));
        assert_eq!(store.ops[&b.id].seq, None, "the old socket's flight answers nothing");
        engine.on_frame(&mut store, accepted(&again, std::slice::from_ref(&b.id), 61));
        assert_eq!(store.ops[&b.id].seq, Some(61));
    }

    /// r17 (Astra's re-check, M2): a protected copy already given a `seq` (canonical delivery while
    /// its restore batch was out) takes no hold from that batch's retry or `unknown_parent` answer:
    /// it is no longer on its way, and a deadline kept for it would be exposed, saved, and delay
    /// its real restore after a later demotion.
    #[test]
    fn a_retry_holds_no_row_that_already_has_a_seq() {
        let scope = "space:s";
        let legacy = Record::Unsigned(server_copy(3, scope));
        for code in ["busy", "unknown_parent"] {
            let mut store = restoring(std::slice::from_ref(&legacy));
            let mut engine = ClientEngine::new("d");
            let frame = welcome(&mut store);
            let out = engine.on_frame(&mut store, frame);
            assert_eq!(batches(&out), vec![("b1".to_string(), vec![legacy.id.clone()])]);
            // its canonical record arrives while the batch is out
            engine.on_frame(&mut store, Frame::Ops { scope: scope.into(), ops: vec![legacy.op().clone()], to: 3 });
            assert_eq!(store.ops[&legacy.id].seq, Some(3), "{code}");
            let wait = Frame::Ack {
                batch: "b1".into(),
                results: vec![AckResult::later(legacy.id.clone(), code, "w".into(), 30_000)],
            };
            engine.on_frame(&mut store, wait);
            assert!(!engine.held.contains_key(&legacy.id), "{code}: a confirmed row is held by nothing");
            assert!(!engine.unknown_parent_retries.contains_key(&legacy.id), "{code}");
            assert!(!engine.unknown_parent_since.contains_key(&legacy.id), "{code}");
        }
    }

    /// r16 medium: a legacy (unsigned-egress) batch carries a protected unsigned copy; while it is in
    /// flight the stored copy under that id gets another body and is a restore copy again. The
    /// batch's ack or refusal answers what it carried, not the replacement: before, a legacy flight
    /// kept ids only and settled or refused whatever was stored. The wire is unchanged.
    #[test]
    fn a_legacy_batch_answer_does_not_settle_a_protected_copy_replaced_in_flight() {
        let scope = "space:s";
        let legacy = Record::Unsigned(server_copy(3, scope));
        for refuse in [false, true] {
            let mut store = restoring(std::slice::from_ref(&legacy));
            let mut engine = ClientEngine::new("d");
            let frame = welcome(&mut store);
            let out = engine.on_frame(&mut store, frame);
            assert_eq!(batches(&out), vec![("b1".to_string(), vec![legacy.id.clone()])]);
            assert_eq!(serde_json::to_string(&out[0]).unwrap().matches(r#""server_auth""#).count(), 0);
            let mut replaced = legacy.op().clone();
            replaced.payload = serde_json::json!({"channel_id": "c1", "text": "another body"});
            replaced.seq = None;
            store.ops.insert(legacy.id.clone(), Record::Unsigned(replaced.clone()));
            assert!(store.is_restoring(&legacy.id));
            let answer = if refuse {
                Frame::Ack {
                    batch: "b1".into(),
                    results: vec![AckResult::err(legacy.id.clone(), "forbidden", "no".into(), false)],
                }
            } else {
                mismatched("b1", std::slice::from_ref(&legacy.id), 40)
            };
            engine.on_frame(&mut store, answer);
            assert_eq!(store.ops[&legacy.id], Record::Unsigned(replaced), "refuse {refuse}");
            assert!(store.is_restoring(&legacy.id) && !store.is_awaiting(&legacy.id), "refuse {refuse}");
            assert!(!store.rejected.contains_key(&legacy.id), "refuse {refuse}");
        }
    }

    /// A cycle whose members were remembered as blocked by an earlier pump still has to go: the
    /// convergence simulator found the outbox stalling forever, because the escape looked only at
    /// what the current call examined and the walk skips the remembered ids.
    #[test]
    fn a_cycle_remembered_from_an_earlier_pump_still_lets_one_go() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        // H: a message made offline and held; B replies to it (hard-blocked while H waits)
        let h = local(1, scope, "message.send", "m1", serde_json::json!({"channel_id": "c0", "text": "h"}));
        store.add_local(h.clone());
        // the cycle: A's channel names B's message, B's message names A's channel
        let a = local(
            2,
            scope,
            "channel.create",
            "c2",
            serde_json::json!({"space_id": "s", "name": "c", "parent_message_id": "m2"}),
        );
        let b = local(
            3,
            scope,
            "message.send",
            "m2",
            serde_json::json!({"channel_id": "c2", "text": "hi", "reply_to": "m1"}),
        );
        store.add_local(a.clone());
        store.add_local(b.clone());

        let out = engine.pump(&store);
        assert_eq!(pushed(&out), vec![h.id.clone()], "H goes; both halves of the cycle wait");
        let step = batches(&out);
        engine.on_frame(&mut store, held(&step[0].0, &step[0].1, 30_000));
        assert!(engine.pump(&store).is_empty(), "A waits for B's message, B for H's message");
        assert_eq!(engine.waiting(), 2, "both are remembered");

        // H's hold ends, H is accepted, and now the two remember each other: the earliest goes
        engine.now += 31_000;
        let step = batches(&engine.pump(&store));
        assert_eq!(pushed_of(&step), vec![h.id.clone()], "H goes again");
        let after = engine.on_frame(&mut store, accepted(&step[0].0, &step[0].1, 1));
        let sent: Vec<String> = pushed(&after).into_iter().chain(pushed(&engine.pump(&store))).collect();
        assert_eq!(sent, vec![a.id.clone()], "the earliest of the remembered cycle goes");
        let step = batches(&after);
        let rest = engine.on_frame(&mut store, accepted(&step[0].0, &step[0].1, 2));
        assert_eq!(pushed(&rest), vec![b.id.clone()], "then the other");
        assert_eq!(engine.waiting(), 0);
    }

    /// D-167's `welcome.read_only`: absent when the account may write, one string when it may not,
    /// and `"upgrade_required"` wins when both apply. A value this build does not know is kept - a
    /// client treats any value as read-only.
    #[test]
    fn a_welcome_says_when_the_account_may_not_write() {
        let welcome = |read_only: Option<&str>| Frame::Welcome {
            server_time: 0,
            epoch: "e".into(),
            account_id: "a".into(),
            offset_ms: 0,
            scopes: vec!["account:a".into()],
            max_seq: BTreeMap::new(),
            reconcile: false,
            core_min: "0.1.0".into(),
            read_only: read_only.map(str::to_string),
            enabled_caps: Vec::new(),
        };
        let json = serde_json::to_value(welcome(None)).unwrap();
        assert!(json.get("read_only").is_none(), "absent when writes are allowed: {json}");
        assert_eq!(serde_json::to_value(welcome(Some("suspended"))).unwrap()["read_only"], "suspended");

        assert_eq!(read_only_value(false, false), None);
        assert_eq!(read_only_value(false, true), Some("suspended"));
        assert_eq!(read_only_value(true, true), Some("upgrade_required"), "the upgrade wins");
        assert_eq!(read_only_value(true, false), Some("upgrade_required"));

        // ENCRYPTION §9.1: needs ⊆ caps, exact names
        let none: [&str; 0] = [];
        assert!(gates_met(&none, &none), "a plain account needs nothing");
        assert!(gates_met(&["seal1"], &none));
        assert!(!gates_met(&none, &[CAP_SEAL1]), "a device that states nothing is below a sealed account's gate");
        assert!(gates_met(&["ident2", "seal1"], &[CAP_SEAL1]));
        assert!(!gates_met(&["Seal1", "seal"], &[CAP_SEAL1]), "names compare exactly");

        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        assert_eq!(engine.read_only(), None, "a normal welcome allows writes");
        engine.on_frame(&mut store, welcome(Some("suspended")));
        assert_eq!(engine.read_only(), Some("suspended"));
        engine.on_frame(&mut store, welcome(Some("some_future_reason")));
        assert_eq!(engine.read_only(), Some("some_future_reason"), "an unknown value is kept verbatim");
    }

    /// P-4 of the second review: only an op that creates the entity it names holds later ops back.
    /// A `channel.set` held for its pending avatar does not delay a send into that channel; a held
    /// `channel.create` does.
    #[test]
    fn only_a_creating_op_holds_back_ops_on_its_entity() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let send = local(1, scope, "message.send", "m1", serde_json::json!({"channel_id": "c1", "text": "hi"}));
        let set = local(2, scope, "channel.set", "c1", serde_json::json!({"name": "renamed"}));
        store.add_local(set.clone());
        let first = batches(&engine.pump(&store));
        assert_eq!(pushed_of(&first), vec![set.id.clone()]);
        engine.on_frame(&mut store, held(&first[0].0, std::slice::from_ref(&set.id), 30_000));
        store.add_local(send.clone());
        assert_eq!(
            pushed(&engine.pump(&store)),
            vec![send.id.clone()],
            "an update of the channel does not hold the send"
        );
        // while a create of it does
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let create = local(1, scope, "channel.create", "c1", serde_json::json!({"space_id": "s", "name": "c"}));
        store.add_local(create.clone());
        let first = batches(&engine.pump(&store));
        engine.on_frame(&mut store, held(&first[0].0, std::slice::from_ref(&create.id), 30_000));
        store.add_local(send.clone());
        assert!(engine.pump(&store).is_empty(), "the channel is not there yet: the send waits");
    }

    /// A copy being restored to a restored server (SYNC §7.3) is a creating op too: until the
    /// server accepts it, an op that names its entity waits. D1 kept the created entity of every
    /// pushed op, restore batches included, and `held_creates` kept it while held; the merge onto
    /// the typed choke point briefly moved that answer onto `pending_creates`, which walks only the
    /// new outbox, so a reaction, reply or thread on a held restore copy went out at once and was
    /// refused for good (`forbidden`, no retry). Now the
    /// engine indexes every restore copy (`Creators`) and checks a new op against it.
    #[test]
    fn a_held_restore_copy_holds_a_new_op_that_names_it() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let mut m = local(1, scope, "message.send", "m1", serde_json::json!({"channel_id": "c1", "text": "hi"}));
        m.seq = Some(1);
        store.put_remote(m.clone());
        store.demote_for_restore(scope);
        let first = batches(&engine.pump(&store));
        assert_eq!(pushed_of(&first), vec![m.id.clone()], "the restore copy goes first");
        engine.on_frame(&mut store, held(&first[0].0, std::slice::from_ref(&m.id), 30_000));
        let react = local(2, scope, "reaction.add", "r1", serde_json::json!({"target_id": "m1", "emoji": "x"}));
        store.add_local(react.clone());
        assert!(engine.pump(&store).is_empty(), "the reaction waits for its message's restore copy");
        assert_eq!(
            store.parent_state(&react.id),
            ParentState::Pending,
            "parent_state agrees with the pump: the copy is still on its way"
        );
        // the hold ends: the copy goes again, and that batch's acceptance lets the reaction go (an
        // answer of the batch the hold already answered changes nothing, r17)
        engine.now = 31_000;
        let again = batches(&engine.pump(&store));
        assert_eq!(pushed_of(&again), vec![m.id.clone()]);
        let out = engine.on_frame(&mut store, accepted(&again[0].0, std::slice::from_ref(&m.id), 2));
        assert_eq!(pushed(&out), vec![react.id.clone()], "then the reaction goes out");
    }

    /// The same rule while the restore batch is in flight: a new op that names a restoring copy
    /// waits for the ack, not just for a hold.
    #[test]
    fn a_restore_copy_in_flight_holds_a_new_op_that_names_it() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let mut m = local(1, scope, "message.send", "m1", serde_json::json!({"channel_id": "c1", "text": "hi"}));
        m.seq = Some(1);
        store.put_remote(m.clone());
        store.demote_for_restore(scope);
        let first = batches(&engine.pump(&store));
        assert_eq!(pushed_of(&first), vec![m.id.clone()]);
        let react = local(2, scope, "reaction.add", "r1", serde_json::json!({"target_id": "m1", "emoji": "x"}));
        store.add_local(react.clone());
        assert!(engine.pump(&store).is_empty(), "the reaction waits for the restore copy's ack");
        let out = engine.on_frame(&mut store, accepted(&first[0].0, std::slice::from_ref(&m.id), 2));
        assert_eq!(pushed(&out), vec![react.id.clone()], "then the reaction goes out");
    }

    /// Astra r6 finding 1: the ordering rule holds between restore copies too. A restored message
    /// M closes one 500-op restore batch and its restored reaction R opens the next; outside the
    /// restore window the server judges both as fresh ops, holds M (slow mode) and — its held list
    /// starting empty for each push — refuses R for good ("no such message"). R must not leave
    /// while M is in flight or held, and goes exactly once when M is accepted.
    #[test]
    fn a_restoring_reaction_waits_across_a_batch_boundary() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let msg = |n: i64| {
            let mut m = local(
                n,
                scope,
                "message.send",
                &format!("m{n}"),
                serde_json::json!({"channel_id": "c1", "text": "hi"}),
            );
            m.seq = Some(n);
            m
        };
        let filler: Vec<Op> = (1..BATCH_OPS as i64).map(msg).collect();
        let m = msg(BATCH_OPS as i64);
        let mut r = local(
            BATCH_OPS as i64 + 1,
            scope,
            "reaction.add",
            "r1",
            serde_json::json!({"target_id": m.entity_id.clone().unwrap(), "emoji": "x"}),
        );
        r.seq = Some(BATCH_OPS as i64 + 1);
        for o in filler.iter().chain([&m, &r]) {
            store.put_remote(o.clone());
        }
        store.demote_for_restore(scope);

        let mut sent_r = 0usize;
        let mut count = |frames: &[Frame]| {
            for f in frames {
                if let Frame::Push { ops, restore, .. } = f {
                    for o in ops.iter().filter(|o| o.id == r.id) {
                        assert!(restore, "a restore copy leaves flagged restore");
                        let _ = o;
                        sent_r += 1;
                    }
                }
            }
        };
        let out = engine.pump(&store);
        count(&out);
        let first = batches(&out);
        assert_eq!(first[0].1.last(), Some(&m.id), "M closes the first restore batch");
        assert!(!pushed(&out).contains(&r.id), "R does not go in the next batch while M is in flight");

        // M held (slow mode); the filler accepted
        let mut results: Vec<AckResult> = filler
            .iter()
            .enumerate()
            .map(|(i, o)| {
                let mut a = AckResult::ok(o);
                a.seq = Some(1_000 + i as i64);
                a
            })
            .collect();
        results.push(AckResult::later(m.id.clone(), "slow_mode", "wait".into(), 30_000));
        let out = engine.on_frame(&mut store, Frame::Ack { batch: first[0].0.clone(), results });
        count(&out);
        assert!(!pushed(&out).contains(&r.id), "holding M emits no R");

        // the hold ends: M goes again, R still waits for its answer
        engine.now += 31_000;
        let out = engine.pump(&store);
        count(&out);
        assert_eq!(pushed(&out), vec![m.id.clone()], "M goes again alone");
        let again = batches(&out);
        let out = engine.on_frame(&mut store, accepted(&again[0].0, std::slice::from_ref(&m.id), 5_000));
        count(&out);
        assert_eq!(pushed(&out), vec![r.id.clone()], "accepting M releases R");
        let last = batches(&out);
        let out = engine.on_frame(&mut store, accepted(&last[0].0, std::slice::from_ref(&r.id), 5_001));
        count(&out);
        assert!(engine.pump(&store).is_empty());
        assert_eq!(sent_r, 1, "R went exactly once");
    }

    /// A store that keeps the defaults of `ClientStore::pending_creates` and
    /// `ClientStore::restoring_creates`: everything else is the `MemStore` inside. Delegating
    /// `pending` is enough for the defaults to see both queues.
    struct DefaultCreates(MemStore);

    impl ClientStore for DefaultCreates {
        fn epoch(&self) -> Option<String> {
            self.0.epoch()
        }
        fn set_epoch(&mut self, epoch: &str) {
            self.0.set_epoch(epoch)
        }
        fn cursor(&self, scope: &str) -> i64 {
            self.0.cursor(scope)
        }
        fn set_cursor(&mut self, scope: &str, seq: i64) {
            self.0.set_cursor(scope, seq)
        }
        fn scopes(&self) -> Vec<String> {
            self.0.scopes()
        }
        fn set_scopes(&mut self, scopes: &[String]) {
            self.0.set_scopes(scopes)
        }
        fn put_remote(&mut self, op: Op) {
            self.0.put_remote(op)
        }
        fn ack(&mut self, id: &str, stamp: &Stamp) {
            self.0.ack(id, stamp)
        }
        fn reject(&mut self, id: &str, error: AckError) {
            self.0.reject(id, error)
        }
        fn pending(&self, skip: &BTreeSet<String>, limit: usize, restore: bool) -> Vec<Op> {
            self.0.pending(skip, limit, restore)
        }
        fn demote_for_restore(&mut self, scope: &str) {
            self.0.demote_for_restore(scope)
        }
        fn digest(&self, scope: &str) -> Digest {
            self.0.digest(scope)
        }
        fn reset_scope(&mut self, scope: &str) {
            self.0.reset_scope(scope)
        }
        fn evict(&mut self, scope: &str, keep: &BTreeSet<String>) {
            self.0.evict(scope, keep)
        }
        fn digest_kept(&self, scope: &str, keep: &BTreeSet<String>) -> Digest {
            self.0.digest_kept(scope, keep)
        }
        fn forget(&mut self, scope: &str) {
            self.0.forget(scope)
        }
        fn trim(&mut self, window: i64) {
            self.0.trim(window)
        }
        fn trim_ids(&mut self, window: i64, ids: &[String]) {
            self.0.trim_ids(window, ids)
        }
        fn parent_state(&self, id: &str) -> ParentState {
            self.0.parent_state(id)
        }
        fn restore_version(&self) -> u64 {
            self.0.restore_version()
        }
        fn unaccepted(&self, id: &str) -> bool {
            self.0.unaccepted(id)
        }
    }

    /// D-467 rule 2: while a restore copy is pending — held ones included — a `caught` moves the
    /// cursor and nothing else. H the server still has (acked by id) is in a channel the account can
    /// no longer see; U is held. Nothing is compared, repaired or swept until U is answered; then
    /// the scope gets one check from its cursor, and the repair it starts sweeps H.
    #[test]
    fn nothing_is_swept_while_a_restore_is_pending() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        engine.on_frame(&mut store, Frame::Caught { scope: "account:a".into(), to: 0, digest: Digest::default() });
        let msg = |n: i64, e: &str| {
            let mut o = local(n, scope, "message.send", e, serde_json::json!({"channel_id": "c1", "text": "hi"}));
            o.seq = Some(n);
            o
        };
        let (h, u) = (msg(1, "h"), msg(2, "u"));
        store.put_remote(h.clone());
        store.put_remote(u.clone());
        store.demote_for_restore(scope);
        let first = batches(&engine.pump(&store));
        assert_eq!(pushed_of(&first), vec![h.id.clone(), u.id.clone()]);
        let (batch, _) = first[0].clone();
        let ack = Frame::Ack {
            batch,
            results: vec![
                AckResult {
                    id: h.id.clone(),
                    seq: Some(7),
                    occurred_at: Some(7),
                    received_at: Some(7),
                    account_id: None,
                    device_id: None,
                    error: None,
                },
                AckResult::later(u.id.clone(), "suspended", "wait".into(), 30_000),
            ],
        };
        let mut out = engine.on_frame(&mut store, ack);
        // the server's digest: the account sees nothing stored yet (U is held)
        out.extend(
            engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 7, digest: Digest::default() }),
        );
        assert!(!out.iter().any(|f| matches!(f, Frame::Pull { .. })), "no check or repair while U is pending: {out:?}");
        assert!(store.ops.contains_key(&h.id) && store.removed.is_empty(), "nothing is deleted while U is pending");
        // U is held again, then accepted: the window closes and the scope is checked once
        engine.now = 31_000;
        let again = batches(&engine.pump(&store));
        assert_eq!(pushed_of(&again), vec![u.id.clone()]);
        let out = engine.on_frame(&mut store, accepted(&again[0].0, std::slice::from_ref(&u.id), 8));
        let checks: Vec<&Frame> = out.iter().filter(|f| matches!(f, Frame::Pull { .. })).collect();
        assert_eq!(checks.len(), 1, "one check when the window closes: {out:?}");
        assert!(matches!(checks[0], Frame::Pull { scope: s, after: 7 } if s == scope), "from the cursor: {out:?}");
        // the check finds H; the repair delivers U only and sweeps H
        let visible = Digest::of([u.id.as_str()]);
        let out = engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 8, digest: visible });
        assert!(out.iter().any(|f| matches!(f, Frame::Pull { after: 0, .. })), "the check repairs: {out:?}");
        let mut u_copy = u.clone();
        u_copy.seq = Some(8);
        engine.on_frame(&mut store, Frame::Ops { scope: scope.into(), ops: vec![u_copy], to: 8 });
        engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 8, digest: visible });
        assert!(!store.ops.contains_key(&h.id), "swept once the window closed");
        assert!(store.ops.contains_key(&u.id));
    }

    /// Astra r7 finding 4: a `caught` that is not the repair's own answer must not end it. V is
    /// visible and already behind the cursor; H, a restore copy the account can no longer see, is
    /// acked by id and the scope gets a check from its cursor. Before that check's answer, an
    /// unasked `caught` (live fan-out after a permission change) reports a mismatch and starts a
    /// full repair; then the check's `caught` arrives without V (V is behind the cursor). V must
    /// never be removed, and H is swept once the repair's own answer is in.
    #[test]
    fn an_early_caught_never_sweeps_what_the_repair_has_not_sent() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        engine.on_frame(&mut store, Frame::Caught { scope: "account:a".into(), to: 0, digest: Digest::default() });
        let msg = |n: i64, e: &str| {
            let mut o = local(n, scope, "message.send", e, serde_json::json!({"channel_id": "c1", "text": "hi"}));
            o.seq = Some(n);
            o
        };
        let (h, v) = (msg(1, "h"), msg(5, "v"));
        store.put_remote(h.clone());
        store.demote_for_restore(scope);
        store.put_remote(v.clone());
        store.set_cursor(scope, 5);
        let visible = Digest::of([v.id.as_str()]);
        // the welcome's catch-up answers while H is on its way
        let mut out = engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 5, digest: visible });
        out.extend(engine.pump(&store));
        let first = batches(&out);
        assert_eq!(pushed_of(&first), vec![h.id.clone()]);
        let out = engine.on_frame(&mut store, accepted(&first[0].0, std::slice::from_ref(&h.id), 6));
        assert!(
            out.iter().any(|f| matches!(f, Frame::Pull { scope: s, after } if s == scope && *after > 0)),
            "H's ack leads to a check from the cursor: {out:?}"
        );
        store.removed.clear();
        // an unasked digest first: it differs (H is confirmed here), so a repair starts
        let out = engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 6, digest: visible });
        assert!(out.iter().any(|f| matches!(f, Frame::Pull { after: 0, .. })), "a repair starts: {out:?}");
        // the check's own answer: nothing new, V is behind the cursor
        let mut out = engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 6, digest: visible });
        assert!(!store.removed.contains(&v.id), "the check's caught swept V before the repair sent it");
        assert!(store.ops.contains_key(&v.id));
        // the repair's answers (one, or two if the engine asked again) deliver V and end it
        let mut repairs = 1 + out.iter().filter(|f| matches!(f, Frame::Pull { after: 0, .. })).count();
        while repairs > 0 {
            repairs -= 1;
            engine.on_frame(&mut store, Frame::Ops { scope: scope.into(), ops: vec![v.clone()], to: 6 });
            out = engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 6, digest: visible });
            repairs += out.iter().filter(|f| matches!(f, Frame::Pull { after: 0, .. })).count();
        }
        assert!(!store.removed.contains(&v.id) && store.ops.contains_key(&v.id), "V was never removed");
        assert!(!store.ops.contains_key(&h.id), "H is swept by the repair's own answer");
        assert_eq!(store.digest(scope), visible);
    }

    /// Astra r7 finding 5 (D-467 rule 3): a background socket may close only when the engine is
    /// settled. Every welcome check agrees while the last restore copy H is in flight; H is acked
    /// by id though the account no longer sees it. The ack closes the restore window, whose check,
    /// the repair it starts and that repair's sweep must all be answered before `settled` — the
    /// app used to count a scope caught up at its first `caught` and close on the ack's frame. A
    /// held restore copy keeps it unsettled too (the app's "only held ops left" must not count it).
    #[test]
    fn the_background_socket_waits_for_the_check_the_last_restore_ack_asks_for() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let mut h = local(1, scope, "message.send", "h", serde_json::json!({"channel_id": "c1", "text": "hi"}));
        h.seq = Some(1);
        store.put_remote(h.clone());
        store.demote_for_restore(scope);
        let first = batches(&engine.pump(&store));
        assert_eq!(pushed_of(&first), vec![h.id.clone()]);
        // the account sees nothing in either scope; every welcome check answers while H is in flight
        for s in ["account:a", scope] {
            engine.on_frame(&mut store, Frame::Caught { scope: s.into(), to: 0, digest: Digest::default() });
        }
        assert!(!engine.settled(&store), "H is still on its way");
        // H held once: still a restore copy, still not settled
        engine.on_frame(&mut store, held(&first[0].0, std::slice::from_ref(&h.id), 30_000));
        assert!(!engine.settled(&store), "a held restore copy keeps the socket");
        engine.now = 31_000;
        let again = batches(&engine.pump(&store));
        // H acked by id: the window closes and its check goes out
        let out = engine.on_frame(&mut store, accepted(&again[0].0, std::slice::from_ref(&h.id), 1));
        assert_eq!(out.iter().filter(|f| matches!(f, Frame::Pull { .. })).count(), 2, "a check per scope: {out:?}");
        assert!(!engine.settled(&store), "the checks are still due");
        engine.on_frame(&mut store, Frame::Caught { scope: "account:a".into(), to: 0, digest: Digest::default() });
        assert!(!engine.settled(&store), "the space's check is still due");
        let out = engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 1, digest: Digest::default() });
        assert!(out.iter().any(|f| matches!(f, Frame::Pull { after: 0, .. })), "the repair: {out:?}");
        assert!(!engine.settled(&store), "the repair is still due");
        engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 1, digest: Digest::default() });
        assert!(!store.ops.contains_key(&h.id), "the repair swept H");
        assert!(engine.settled(&store), "settled once H is swept");
    }

    /// Astra r6 finding 2, as D-467 answers it. Two independent messages of one space are restored:
    /// H the server still has, in a channel the account can no longer see, and U it lost. Under a
    /// suspension the server acks H by id (before any access check) and holds U on every retry.
    /// While U is pending nothing local is deleted — H stays, whether the catch-up's `caught` lands
    /// before H's ack or after it. Once U is answered (here: refused for good) the scope is checked
    /// and H is swept, and a duplicate ack of H later must not bring it back.
    #[test]
    fn a_held_restore_keeps_history_until_it_is_answered() {
        let scope = "space:s";
        // the server: H acked by id, anything else held 30 s; every pull ends with the digest of
        // what the account sees in the scope, which is nothing
        fn serve(engine: &mut ClientEngine, store: &mut MemStore, mut frames: Vec<Frame>, h: &str) {
            while !frames.is_empty() {
                let mut next = Vec::new();
                for f in frames {
                    let answer = match f {
                        Frame::Push { batch, ops, .. } => Frame::Ack {
                            batch,
                            results: ops
                                .iter()
                                .map(|o| match o.id == h {
                                    true => AckResult {
                                        id: o.id.clone(),
                                        seq: Some(1),
                                        occurred_at: Some(1),
                                        received_at: Some(1),
                                        account_id: None,
                                        device_id: None,
                                        error: None,
                                    },
                                    false => AckResult::later(o.id.clone(), "suspended", "wait".into(), 30_000),
                                })
                                .collect(),
                        },
                        Frame::Pull { scope, .. } => Frame::Caught { scope, to: 0, digest: Digest::default() },
                        _ => continue,
                    };
                    next.extend(engine.on_frame(store, answer));
                }
                frames = next;
            }
        }
        for caught_first in [false, true] {
            let mut store = MemStore::default();
            let mut engine = live(&mut store);
            let msg = |n: i64, e: &str| {
                let mut o = local(n, scope, "message.send", e, serde_json::json!({"channel_id": "c1", "text": "hi"}));
                o.seq = Some(n);
                o
            };
            let (h, u) = (msg(1, "h"), msg(2, "u"));
            store.put_remote(h.clone());
            store.put_remote(u.clone());
            store.demote_for_restore(scope);
            let first = engine.pump(&store);
            assert_eq!(pushed(&first), vec![h.id.clone(), u.id.clone()]);
            let caught = Frame::Caught { scope: scope.into(), to: 0, digest: Digest::default() };
            let mut out = Vec::new();
            if caught_first {
                out.extend(engine.on_frame(&mut store, caught.clone()));
            }
            serve(&mut engine, &mut store, first, &h.id);
            if !caught_first {
                out.extend(engine.on_frame(&mut store, caught));
            }
            serve(&mut engine, &mut store, out, &h.id);
            let at = format!("caught {}", if caught_first { "before H's ack" } else { "after H's ack" });
            assert!(engine.held.contains_key(&u.id) && store.unaccepted(&u.id), "{at}: U is still held");
            assert!(store.ops.contains_key(&h.id) && store.removed.is_empty(), "{at}: nothing deleted while U is held");
            // U is held again and again; H stays while it is
            for round in 1..=3 {
                engine.now = round * 31_000;
                let again = engine.pump(&store);
                assert_eq!(pushed(&again), vec![u.id.clone()], "{at}: U goes again");
                serve(&mut engine, &mut store, again, &h.id);
                assert!(store.ops.contains_key(&h.id), "{at}: H stays while U is held (round {round})");
            }
            // U is refused for good: the window closes, the check finds H and the repair sweeps it
            engine.now = 4 * 31_000;
            let last = batches(&engine.pump(&store));
            assert_eq!(pushed_of(&last), vec![u.id.clone()], "{at}: U goes a last time");
            let refused = Frame::Ack {
                batch: last[0].0.clone(),
                results: vec![AckResult::err(u.id.clone(), "forbidden", "no".into(), false)],
            };
            let out = engine.on_frame(&mut store, refused);
            assert!(out.iter().any(|f| matches!(f, Frame::Pull { .. })), "{at}: the window closed: {out:?}");
            serve(&mut engine, &mut store, out, &h.id);
            assert!(!store.ops.contains_key(&h.id), "{at}: H is swept once U is answered");
            let first_batch = "b1";
            engine.on_frame(&mut store, accepted(first_batch, std::slice::from_ref(&h.id), 1));
            assert!(!store.ops.contains_key(&h.id), "{at}: a duplicate ack does not bring H back");
            assert_eq!(store.digest(scope), Digest::default(), "{at}");
        }
    }

    /// Astra r6 finding 4: a mixed outbox — 10 000 fresh writes behind a 40 000-op restore. Every
    /// pump reads the new outbox (`pending_creates`), and each id there asks "is this a restore
    /// copy?"; answered by walking the restoring list that is 400 million id comparisons before the
    /// first batch, and again on every ack of the drain. `RESTORE_COMPARES` counts the probes the
    /// queue actually makes — every comparison of two of its keys and every read of one's text
    /// (Astra r6 #10: the round 6 count was an estimate charged before the lookup, so a list walk
    /// swapped in left it unchanged). A pump must stay within a few dozen per op (an index lookup),
    /// not one per restoring copy: with `live.iter().any(..)` in place of the index the first pump
    /// counts 400 045 000 and fails.
    #[test]
    fn a_mixed_outbox_costs_no_quadratic_restore_lookups() {
        let scope = "space:s";
        let (restoring, fresh) = (40_000i64, 10_000i64);
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        for n in 1..=restoring {
            let mut m = local(
                n,
                scope,
                "message.send",
                &format!("m{n}"),
                serde_json::json!({"channel_id": "c1", "text": "hi"}),
            );
            m.seq = Some(n);
            store.put_remote(m);
        }
        store.demote_for_restore(scope);
        for n in 0..fresh {
            store.add_local(local(
                100_000 + n,
                scope,
                "message.send",
                &format!("f{n}"),
                serde_json::json!({"channel_id": "c1", "text": "new"}),
            ));
        }
        let bound = (restoring + fresh) as u64 * 32;
        RESTORE_COMPARES.with(|c| c.set(0));
        let first = batches(&engine.pump(&store));
        let cost = RESTORE_COMPARES.with(|c| c.replace(0));
        println!("first pump: {cost} restoring-id comparisons for {fresh} fresh + {restoring} restoring");
        assert_eq!(first.len(), MAX_IN_FLIGHT, "the restore fills the pipeline");
        assert!(cost <= bound, "the first pump compared {cost} restoring ids, over {bound}");
        let (batch, ids) = first[0].clone();
        engine.on_frame(&mut store, accepted(&batch, &ids, 1));
        let cost = RESTORE_COMPARES.with(|c| c.replace(0));
        println!("an ack of {} copies and its pump: {cost} restoring-id comparisons", ids.len());
        assert!(cost <= bound, "an ack and its pump compared {cost} restoring ids, over {bound}");
    }

    /// The restoring list is saved as the plain list it always was, keeps its order through
    /// removals, and an id taken out and put back is listed once, at the end.
    #[test]
    fn a_restore_queue_saves_as_a_list_and_keeps_its_order() {
        let ids: Vec<String> = (0..200).map(|n| format!("o{n:03}")).collect();
        let mut q = RestoreQueue::from(ids.clone());
        for id in ids.iter().step_by(2) {
            assert!(q.remove(id));
        }
        assert!(!q.remove("o000"), "already gone");
        let odd: Vec<String> = ids.iter().skip(1).step_by(2).cloned().collect();
        assert_eq!(q.to_vec(), odd);
        q.push("o000".into());
        q.push("o001".into());
        let mut expect = odd.clone();
        expect.push("o000".into());
        assert_eq!(q.to_vec(), expect, "re-added once, at the end; a present id is not added twice");
        let json = serde_json::to_string(&q).unwrap();
        assert_eq!(json, serde_json::to_string(&expect).unwrap(), "saved as a list of ids");
        assert_eq!(serde_json::from_str::<RestoreQueue>(&json).unwrap(), q);
        assert!(q.contains("o001") && !q.contains("o002"));
    }

    /// The defaults split the outbox the way the engine reads it: `pending_creates` is the new
    /// outbox (read every pump), `restoring_creates` the restore copies (indexed once per
    /// connection). A store that keeps the defaults reports the pair a restore copy creates in the
    /// second, so a dependent behind that copy waits for it.
    #[test]
    fn the_restoring_creates_default_reports_a_restoring_copy() {
        let scope = "space:s";
        let mut store = DefaultCreates(MemStore::default());
        let mut m = local(1, scope, "message.send", "m1", serde_json::json!({"channel_id": "c1", "text": "hi"}));
        m.seq = Some(1);
        store.put_remote(m.clone());
        assert!(store.pending_creates().is_empty(), "a confirmed op creates nothing new");
        assert!(store.restoring_creates().is_empty(), "nor is it being restored");
        store.demote_for_restore(scope);
        let made = vec![(m.id.clone(), Dep { table: "message", id: "m1".into() })];
        assert_eq!(store.restoring_creates(), made, "the default walks the restoring copies");
        assert!(store.pending_creates().is_empty(), "and leaves them out of the new outbox");
        assert_eq!(store.0.restoring_creates(), made, "the override agrees");
    }

    /// A server restored from a backup demotes every confirmed op of every scope (`Welcome`
    /// `reconcile`), and the copies drain 500 at a time. What each one creates must be worked out
    /// once — the engine indexes the restore copies once per connection — not once per copy on
    /// every pump: 40 000 restoring ops over about 80 pumps is otherwise 3.2 million
    /// classifications (LOW 2). `restore_classified` counts every restore copy the engine has
    /// classified; over the whole drain it is the size of the restore, once.
    #[test]
    fn a_large_restore_is_classified_once_not_once_per_pump() {
        let scope = "space:s";
        let restoring: i64 = 40_000;
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        for n in 1..=restoring {
            let mut m = local(
                n,
                scope,
                "message.send",
                &format!("m{n}"),
                serde_json::json!({"channel_id": "c1", "text": "hi"}),
            );
            m.seq = Some(n);
            store.put_remote(m);
        }
        store.demote_for_restore(scope);
        let before = engine.restore_classified.get();
        let mut queue = batches(&engine.pump(&store));
        assert_eq!(queue.len(), MAX_IN_FLIGHT, "the first pump fills the pipeline with restore batches");
        let mut pumps = 1;
        while let Some((batch, ids)) = queue.pop() {
            let out = engine.on_frame(&mut store, accepted(&batch, &ids, 1));
            pumps += 1;
            assert_eq!(engine.creates_seen.get(), 0, "no new op to classify");
            queue.extend(batches(&out));
        }
        assert!(pumps > 20, "the drain took {pumps} pumps");
        assert_eq!(
            engine.restore_classified.get() - before,
            restoring as usize,
            "each restore copy classified once over {pumps} pumps, not once per pump"
        );
        assert!(
            store.pending(&BTreeSet::new(), usize::MAX, true).is_empty(),
            "every restoring copy went back through the outbox"
        );
    }

    /// The row an op writes as its own (D-443): its created pair for a creating op, its own entity
    /// for an edit or a delete, and nothing for a payload-keyed kind whose `entity_id` is a parent.
    /// This is what `restore::allowed` finds a create and its deletes with, so it must be the same
    /// answer the pump uses for the created case.
    #[test]
    fn written_dep_is_the_created_pair_or_the_row_an_op_edits_or_deletes() {
        let scope = "space:s";
        let send = local(1, scope, "message.send", "m1", serde_json::json!({"channel_id": "c1", "text": "hi"}));
        assert_eq!(written_dep(&send), stored_dep(&send), "a creating op's row is its created pair");
        let target = Some(Dep { table: "message", id: "m1".into() });
        assert_eq!(written_dep(&send), target);
        let edit = local(2, scope, "message.edit", "m1", serde_json::json!({"text": "edited"}));
        assert_eq!(written_dep(&edit), target, "an edit writes the same row and creates nothing");
        assert_eq!(stored_dep(&edit), None);
        let delete = local(3, scope, "message.delete", "m1", serde_json::json!({}));
        assert_eq!(written_dep(&delete), target);
        let react = local(4, scope, "reaction.add", "m1", serde_json::json!({"target_id": "m1", "emoji": "x"}));
        assert_eq!(written_dep(&react), None, "a reaction writes its own row, not the message's");
    }

    /// One answer to "which `(table, entity)` does this op create" (D-443) for the send rule and
    /// `parent_state` alike. A table with no create op (`bucket`, `member_list`, `draft`, …) makes
    /// its row on the first `set`, so the pump holds a dependent behind it — and a refused one must
    /// read `Rejected` at once, not `Unknown` with its five-retry / five-minute cap, or an honest
    /// dependent would wait minutes for a parent that will never arrive.
    #[test]
    fn an_upsert_only_parent_holds_and_reads_rejected_like_a_create() {
        let scope = "account:a";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let bucket = local(1, scope, "bucket.set", "b1", serde_json::json!({"name": "one"}));
        store.add_local(bucket.clone());
        let first = batches(&engine.pump(&store));
        assert_eq!(pushed_of(&first), vec![bucket.id.clone()], "the first `set` makes the bucket");
        let assign = local(2, scope, "bucket.assign", "b1", serde_json::json!({"bucket_id": "b1", "member_id": "m"}));
        store.add_local(assign.clone());
        assert!(engine.pump(&store).is_empty(), "the assign waits while the bucket's set is in flight");
        assert_eq!(
            store.parent_state(&assign.id),
            ParentState::Pending,
            "parent_state reads the upsert as the creating op, like the pump does"
        );
        store.reject(
            &bucket.id,
            AckError { code: "forbidden".into(), message: "no".into(), retry: false, retry_after_ms: None },
        );
        assert_eq!(
            store.parent_state(&assign.id),
            ParentState::Rejected,
            "a refused upsert-only parent is Rejected at once, not Unknown for five minutes"
        );
    }

    /// Losing sight of ops (a channel's `view` taken away, SYNC.md §4.2): the mismatch starts a
    /// re-pull, and what the re-pull doesn't deliver is swept, once — never a pull loop.
    /// A repair pull can deliver less than the set its sweep is judged against. The server stops
    /// live fan-out for a scope only once it has processed the pull, so an op fanned out in between
    /// is recorded as arrived while the pull's snapshot (taken after a permission change hid it)
    /// does not contain it: the sweep keeps it, and only the digest says the scope is not repaired.
    /// The incoming digest therefore decides again - the scope is repaired once more, and with no
    /// live op landing in that pull the hidden op is swept away.
    #[test]
    fn a_repair_leaves_no_op_its_pull_did_not_deliver() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let (a, b, c) = (confirmed(1, scope), confirmed(2, scope), confirmed(3, scope));
        store.put_remote(a.clone());
        store.put_remote(b.clone());
        let visible = Digest::of([a.id.as_str(), b.id.as_str()]);
        let with_c = Digest::of([a.id.as_str(), b.id.as_str(), c.id.as_str()]);
        // 1. a mismatch: the server has an op this device does not
        let out = engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 0, digest: with_c });
        assert!(matches!(&out[..], [Frame::Pull { after: 0, .. }]), "a re-pull starts");
        // 2. before the server processes the pull, another device's op is fanned out to this one
        engine.on_frame(&mut store, Frame::Ops { scope: scope.into(), ops: vec![c.clone()], to: 3 });
        // 3. a permission change hides it, so the pull's snapshot does not have it
        // 4. the repair ends: the sweep keeps it (it was recorded as delivered) - the digest knows
        engine.on_frame(&mut store, Frame::Ops { scope: scope.into(), ops: vec![a.clone(), b.clone()], to: 2 });
        let out = engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 2, digest: visible });
        assert!(matches!(&out[..], [Frame::Pull { after: 0, .. }]), "the digest still differs: repair again");
        // the second pull delivers the visible set and no live op lands in it
        engine.on_frame(&mut store, Frame::Ops { scope: scope.into(), ops: vec![a.clone(), b.clone()], to: 2 });
        let out = engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 2, digest: visible });
        assert!(out.is_empty(), "settled, no third pull");
        assert!(!store.ops.contains_key(&c.id), "the op no pull delivered is gone");
        assert_eq!(store.digest(scope), visible, "and the device agrees with the server");
        assert!(engine.repairing().is_empty());
    }

    /// A mismatch a full pull cannot settle stops repairing on this connection (the bound), and the
    /// next connect tries again - never a pull loop on one socket.
    #[test]
    fn a_mismatch_that_never_settles_stops_repairing_on_this_connection() {
        let scope = "space:s";
        let mut store = MemStore::default();
        let mut engine = live(&mut store);
        let other = Digest::of(["other"]);
        let mut pulls = 0;
        for _ in 0..10 {
            let out = engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 1, digest: other });
            pulls += out.iter().filter(|f| matches!(f, Frame::Pull { .. })).count();
        }
        assert_eq!(pulls, REPAIR_ATTEMPTS as usize, "bounded on this connection");
        let scopes = vec![scope.to_string(), "account:a".to_string()];
        engine.on_frame(
            &mut store,
            Frame::Welcome {
                server_time: 0,
                epoch: "e1".into(),
                account_id: "a".into(),
                offset_ms: 0,
                scopes,
                max_seq: BTreeMap::new(),
                reconcile: false,
                core_min: String::new(),
                read_only: None,
                enabled_caps: Vec::new(),
            },
        );
        let out = engine.on_frame(&mut store, Frame::Caught { scope: scope.into(), to: 1, digest: other });
        assert_eq!(out.iter().filter(|f| matches!(f, Frame::Pull { .. })).count(), 1, "the next connect tries again");
    }

    /// Losing sight of ops (a channel's `view` taken away, SYNC.md §4.2): the mismatch starts a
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
        // a new mismatch after the digests agreed repairs again — and a mismatch the repairs do not
        // settle only so often in a row on one connection
        let out = engine.on_frame(&mut store, caught(Digest::of(["other"])));
        assert_eq!(out.len(), 1, "one new repair");
        for _ in 1..REPAIR_ATTEMPTS {
            assert!(matches!(&engine.on_frame(&mut store, caught(Digest::of(["other"])))[..], [Frame::Pull { .. }]));
        }
        assert!(engine.on_frame(&mut store, caught(Digest::of(["other"]))).is_empty(), "and then it stops");
        assert_eq!(engine.repairs, 1 + REPAIR_ATTEMPTS as u64);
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
            read_only: None,
            enabled_caps: Vec::new(),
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
        assert_eq!(store.restoring.to_vec(), vec![confirmed(3, "").id], "space:s's copies are gone");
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

    /// ENCRYPTION §9.1: `hello.caps` is what the host sets, left out when empty (as `fence`), and a
    /// hello without it (every client before E2c) reads as stating nothing.
    #[test]
    fn hello_states_the_caps_its_host_sets() {
        let mut store = MemStore::default();
        let mut engine = ClientEngine::new("d");
        let reading = || ClockReading { wall: 0, mono: None, boot_id: None };
        let plain = serde_json::to_value(engine.on_connect(&mut store, reading(), "t")).unwrap();
        assert!(plain.get("caps").is_none(), "no caps, no field: {plain}");
        engine.caps = vec![CAP_SEAL1.to_string()];
        let hello = engine.on_connect(&mut store, reading(), "t");
        assert!(matches!(&hello, Frame::Hello { caps, .. } if caps == &[CAP_SEAL1.to_string()]));
        let json = serde_json::to_value(&hello).unwrap();
        assert_eq!(json["caps"], serde_json::json!(["seal1"]));
        let mut old = json.clone();
        old.as_object_mut().unwrap().remove("caps");
        let read: Frame = serde_json::from_value(old).unwrap();
        assert!(matches!(read, Frame::Hello { caps, .. } if caps.is_empty()));
        let back: Frame = serde_json::from_value(json).unwrap();
        assert_eq!(back, hello);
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
            read_only: None,
            enabled_caps: Vec::new(),
        };
        engine.on_frame(&mut store, welcome);
        assert!(engine.recheck(&store).is_empty(), "not beside the catch-up the welcome promised");
        for s in &scopes {
            engine.on_frame(&mut store, Frame::Caught { scope: s.clone(), to: 0, digest: Digest::default() });
        }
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
        assert!(engine.recheck(&store).is_empty(), "one pull of its own at a time per scope");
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
                read_only: None,
                enabled_caps: Vec::new(),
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
        // the server answers all three as one batch: b1 carried them (an answer for an op its batch
        // did not carry changes nothing, r17)
        carried(&mut engine, "b1", &[&send, &edit, &orphan_edit]);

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
                read_only: None,
                enabled_caps: Vec::new(),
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

    fn ack_ok(o: &Op, seq: i64) -> AckResult {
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
        // the user edits it while it waits; `pump` holds the edit locally while `send` is
        // held, and even if `unknown_parent` were received while `send` is pending, `ParentState::Pending`
        // keeps it from being rejected.
        store.add_local(edit.clone());
        for minute in 0..10 {
            engine.now = minute * 60_000 + 1;
            if let Some((batch, ids)) = batch_of(&engine.pump(&store)) {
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
            }
            assert!(!store.rejected.contains_key(&edit.id), "minute {minute}: a valid edit of a held send was refused");
        }
        // slow mode lets the send go; the send goes first (P-3), and once accepted the edit follows
        engine.now = 600_001;
        let (batch, ids) = batch_of(&engine.pump(&store)).expect("send goes out");
        assert_eq!(ids, vec![send.id.clone()], "dependent edit waits for send batch (P-3): {ids:?}");
        let follow = engine.on_frame(&mut store, Frame::Ack { batch, results: vec![ack_ok(&send, 1)] });
        let (batch2, ids2) = batch_of(&follow).expect("edit follows once send is accepted");
        assert_eq!(ids2, vec![edit.id.clone()]);
        engine.on_frame(&mut store, Frame::Ack { batch: batch2, results: vec![ack_ok(&edit, 2)] });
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
                read_only: None,
                enabled_caps: Vec::new(),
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
                read_only: None,
                enabled_caps: Vec::new(),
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
            carried(&mut engine, &format!("b{step}"), &[&edit]);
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
    /// the chain goes out one level per round trip (a dependent never rides with the op that
    /// creates what it names), and nothing was pushed ahead of its parent.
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

        // The hold ends: M1 goes alone; T1 follows its ack, M3 follows T1's.
        engine.now = 30_001;
        let (batch, ids) = batch_of(&engine.pump(&store)).expect("the head of the chain goes out");
        assert_eq!(ids, vec![m1.id.clone()], "the send alone, never with what names it");
        let after = engine.on_frame(&mut store, Frame::Ack { batch, results: vec![ack_ok(&m1, 1)] });
        let (batch, ids) = batch_of(&after).expect("T1 follows M1");
        assert_eq!(ids, vec![t1.id.clone()], "the thread alone");
        let after = engine.on_frame(&mut store, Frame::Ack { batch, results: vec![ack_ok(&t1, 2)] });
        let (batch, ids) = batch_of(&after).expect("M3 follows T1");
        assert_eq!(ids, vec![m3.id.clone()]);
        engine.on_frame(&mut store, Frame::Ack { batch, results: vec![ack_ok(&m3, 3)] });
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
            engine.on_frame(&mut store, Frame::Ack { batch: batch_m2, results: vec![ack_ok(&m2, 5)] });
        let (batch_pin, ids_pin) = batch_of(&pushed_after_m2).expect("pin_m2 releases after m2 acks");
        assert_eq!(ids_pin, vec![pin_m2.id.clone()]);
        engine.on_frame(&mut store, Frame::Ack { batch: batch_pin, results: vec![ack_ok(&pin_m2, 6)] });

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

        let out = engine.on_frame(&mut store, Frame::Ack { batch: b1, results: vec![ack_ok(&t1, 2)] });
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
    /// must end: each names what the other creates, so the typed walk cannot resolve it by waiting
    /// and sends one of them (D-443: the blocked set only grows, so the closure cannot loop).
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
        // Neither is blocked by anything out of the queue's hands: each is only in the other's way.
        let mut creators = Creators::default();
        for o in [&a, &b] {
            creators.new.entry(created_dep(o).unwrap()).or_default().push(o.id.clone());
        }
        let none = BTreeSet::new();
        let empty = MemStore::default();
        assert_eq!(creators.blocker(&a, false, &none, &empty).map(|(d, w)| (d.id, w)), Some((b_entity.clone(), false)));
        assert_eq!(creators.blocker(&b, false, &none, &empty).map(|(d, w)| (d.id, w)), Some((a_entity.clone(), false)));
        let flying = crate::sort::set([b.id.clone()]);
        assert_eq!(
            creators.blocker(&a, false, &flying, &empty).map(|(_, w)| w),
            Some(true),
            "a creator in flight puts the wait out of the queue's hands"
        );

        let mut store = MemStore::default();
        let mut engine = live_engine(&mut store);
        store.add_local(a.clone());
        store.add_local(b.clone());
        // Both held: the walk finds them blocked on each other and sends the earliest instead of
        // hanging on the cycle.
        engine.held.insert(a.id.clone(), engine.now + 60_000);
        engine.held.insert(b.id.clone(), engine.now + 60_000);
        assert!(engine.pump(&store).is_empty());
        engine.held.clear();
        let (_, ids) = batch_of(&engine.pump(&store)).expect("one of the cycle goes");
        assert_eq!(ids, vec![a.id.clone()], "the earliest in creation order");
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
            unit: Vec::new(),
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

    /// Neon r3 #2: an empty string is not an id. `post.react` with `{"target_id": "", "post_id": p1}`
    /// must fall through to `post_id` (and then `own`) instead of short-circuiting on `Some("")`,
    /// which would silently drop the dependency the server enforces.
    #[test]
    fn empty_payload_ids_fall_through_to_the_next_key() {
        let account = "account:0192f8c2-0000-7000-8000-000000000002";
        let p1 = crate::id::new_id(720, [7; 10]);
        let react = local_op(
            720,
            "post.react",
            account,
            None,
            serde_json::json!({"target_type": "post", "target_id": "", "post_id": p1, "emoji": "x"}),
        );
        assert_eq!(
            deps(&react),
            BTreeSet::from([Dep { table: "post", id: p1.clone() }]),
            "an empty target_id falls through to post_id, never short-circuits"
        );
        let mut store = MemStore::default();
        store.add_local(react.clone());
        assert_eq!(store.parent_state(&react.id), ParentState::Unknown, "no creating op yet");
        store.add_local(local_op(721, "post.create", account, Some(&p1), serde_json::json!({"text": "the post"})));
        assert_eq!(store.parent_state(&react.id), ParentState::Pending, "it waits for the post it names");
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

    /// Wave 11 Opus p5 Finding L1: `op::home_table` and `sync::entity_table` answer the same
    /// "which parent row does this op's entity name" question for every catalogue kind that
    /// belongs to a home table. Guard against drift across the entire `op::CATALOGUE`.
    #[test]
    fn home_table_matches_entity_table_across_entire_catalogue() {
        assert!(!op::CATALOGUE.is_empty());
        let entity = crate::id::new_id(730, [9; 10]);
        for (i, spec) in op::CATALOGUE.iter().enumerate() {
            let scope = match spec.scope {
                op::ScopeKind::Account => format!("account:{entity}"),
                op::ScopeKind::Space => format!("space:{entity}"),
                op::ScopeKind::Server => "server".into(),
            };
            let op = local_op(730 + i as u64, spec.kind, &scope, Some(&entity), serde_json::json!({}));
            if let Some(home) = op::home_table(spec) {
                assert_eq!(
                    entity_table(&op),
                    Some(home),
                    "kind `{}`: op::home_table={home:?} disagrees with sync::entity_table={:?}",
                    spec.kind,
                    entity_table(&op)
                );
            }
        }
    }

    #[test]
    fn needs_for_out_of_order_patches_with_prefix() {
        let acct = crate::id::new_id(900, [1; 10]);
        let scope = format!("account:{acct}");
        let contains_ty = crate::identity::contains_type_id(&acct);
        let dual_ty = crate::identity::stable_id(&acct, "reltype:dual");
        let custom_basic_ty = crate::id::new_id(901, [2; 10]);
        let custom_func_ty = crate::id::new_id(902, [3; 10]);
        let m1 = crate::id::new_id(903, [4; 10]);
        let m2 = crate::id::new_id(904, [5; 10]);
        let g1 = crate::id::new_id(905, [6; 10]);
        let legacy_row = crate::identity::legacy_contains_id(&acct, &m1);
        let extra_contains_row = crate::id::new_id(906, [7; 10]);
        let custom_row = crate::id::new_id(907, [8; 10]);
        let basic_row = crate::id::new_id(908, [9; 10]);

        let mk = |t: u64, kind: &str, v: u32, entity: Option<&str>, payload: serde_json::Value| -> Op {
            let mut o = local_op(t, kind, &scope, entity, payload);
            o.v = v;
            o
        };

        // 1. Out-of-order sparse override on Contains row (override appears BEFORE create with type_id).
        let contains_create = mk(
            1000,
            "relationship.set",
            2,
            Some(&legacy_row),
            serde_json::json!({
                "form": "v2",
                "type_id": contains_ty,
                "ends": [
                    {"role": "from", "kind": "member", "id": m1},
                    {"role": "to", "kind": "group", "id": g1}
                ]
            }),
        );
        let contains_override =
            mk(1010, "relationship.set", 2, Some(&legacy_row), serde_json::json!({"form": "v2", "see": "forward"}));
        // Unmodified legacy Contains row + certain=false alone sets NO capability.
        let contains_certain_only =
            mk(1005, "relationship.set", 2, Some(&legacy_row), serde_json::json!({"form": "v2", "certain": false}));
        assert_eq!(needs_for([&contains_create, &contains_certain_only], ALL_CAPS), Vec::<String>::new());
        // With sparse override BEFORE create in slice: derives ident1 (NOT ident4!).
        assert_eq!(needs_for([&contains_override, &contains_create], ALL_CAPS), vec![CAP_IDENT1]);
        assert_eq!(needs_for([&contains_create, &contains_override], ALL_CAPS), vec![CAP_IDENT1]);
        // Extra non-legacy Contains row sets ident1.
        let extra_row_op = mk(
            1012,
            "relationship.set",
            2,
            Some(&extra_contains_row),
            serde_json::json!({
                "form": "v2",
                "type_id": contains_ty,
                "ends": [
                    {"role": "from", "kind": "member", "id": m1},
                    {"role": "to", "kind": "group", "id": g1}
                ]
            }),
        );
        assert_eq!(needs_for([&extra_row_op], ALL_CAPS), vec![CAP_IDENT1]);

        // 2. Out-of-order sparse override on custom/non-Contains row -> ident4 (NOT ident1).
        let custom_create = mk(
            1020,
            "relationship.set",
            2,
            Some(&custom_row),
            serde_json::json!({
                "form": "v2",
                "type_id": custom_basic_ty,
                "ends": [
                    {"role": "peer", "kind": "member", "id": m1},
                    {"role": "peer", "kind": "member", "id": m2}
                ]
            }),
        );
        let custom_override =
            mk(1030, "relationship.set", 2, Some(&custom_row), serde_json::json!({"form": "v2", "see": "both"}));
        assert_eq!(needs_for([&custom_override, &custom_create], ALL_CAPS), vec![CAP_IDENT4]);

        // 3. Basic name-only custom type + pair row sets NO capability.
        let basic_ty_op = mk(
            1040,
            "reltype.set",
            1,
            Some(&custom_basic_ty),
            serde_json::json!({"name": "Friend", "is_symmetric": true}),
        );
        let basic_row_op = mk(
            1041,
            "relationship.set",
            1,
            Some(&basic_row),
            serde_json::json!({"type_id": custom_basic_ty, "from_member_id": m1, "to_kind": "member", "to_id": m2}),
        );
        assert_eq!(needs_for([&basic_ty_op, &basic_row_op], ALL_CAPS), Vec::<String>::new());

        // 4. Split Contains template patches matching §5.4 set NO cap; modifying Contains sets ident4.
        let contains_v1 = mk(
            1050,
            "reltype.set",
            1,
            Some(&contains_ty),
            serde_json::json!({"name": "Contains", "is_symmetric": false}),
        );
        let contains_v2a = mk(
            1051,
            "reltype.set",
            2,
            Some(&contains_ty),
            serde_json::json!({
                "arity": "pair",
                "directional": true,
                "reciprocal": false,
                "transitive": true,
                "exclusive": "from",
                "template": "contains",
                "priority": 0,
                "ends": {"from": ["member"], "to": ["group"]}
            }),
        );
        let contains_v2b = mk(
            1052,
            "reltype.set",
            2,
            Some(&contains_ty),
            serde_json::json!({"see": "back", "act": "back", "side": "back", "posts": "forward"}),
        );
        assert_eq!(needs_for([&contains_v2b, &contains_v1, &contains_v2a], ALL_CAPS), Vec::<String>::new());
        let contains_edited = mk(1053, "reltype.set", 2, Some(&contains_ty), serde_json::json!({"see": "both"}));
        assert_eq!(
            needs_for([&contains_v1, &contains_v2a, &contains_v2b, &contains_edited], ALL_CAPS),
            vec![CAP_IDENT4]
        );

        // 5. Functional types (Dual, custom), see_messages on Contains, relationship.set v3 inherit,
        //    Contains timing/priority, chat_exclude, time_rules -> ident4.
        let (_, [dual_v1, dual_v2]) = crate::identity::template_patches(&acct, "dual").unwrap();
        let dual_op1 = mk(1060, "reltype.set", 1, Some(&dual_ty), dual_v1);
        let dual_op2 = mk(1061, "reltype.set", 2, Some(&dual_ty), dual_v2);
        assert_eq!(needs_for([&dual_op1, &dual_op2], ALL_CAPS), vec![CAP_IDENT4]);
        let func_ty = mk(1062, "reltype.set", 2, Some(&custom_func_ty), serde_json::json!({"see": "off"}));
        assert_eq!(needs_for([&func_ty], ALL_CAPS), vec![CAP_IDENT4]);
        let see_msg_contains = mk(
            1063,
            "relationship.set",
            2,
            Some(&legacy_row),
            serde_json::json!({"form": "v2", "see_messages": "back"}),
        );
        assert_eq!(needs_for([&contains_create, &see_msg_contains], ALL_CAPS), vec![CAP_IDENT4]);
        let v3_inherit =
            mk(1064, "relationship.set", 3, Some(&legacy_row), serde_json::json!({"form": "v2", "see": "inherit"}));
        assert_eq!(needs_for([&contains_create, &v3_inherit], ALL_CAPS), vec![CAP_IDENT1, CAP_IDENT4]);
        let timed_contains =
            mk(1065, "relationship.set", 2, Some(&legacy_row), serde_json::json!({"form": "v2", "since_at": 100}));
        assert_eq!(needs_for([&contains_create, &timed_contains], ALL_CAPS), vec![CAP_IDENT4]);
        let chat_excl =
            mk(1066, "pref.set", 1, None, serde_json::json!({"device": "", "key": "chat_exclude:c1", "value": [m1]}));
        assert_eq!(needs_for([&chat_excl], ALL_CAPS), vec![CAP_IDENT4]);
        let time_rules = mk(
            1067,
            "system.set",
            2,
            Some(&acct),
            serde_json::json!({"time_rules": {"version": 1, "tz":"Etc/UTC", "transitions": [[0, 0]], "covered_until": 100}}),
        );
        assert_eq!(needs_for([&time_rules], ALL_CAPS), vec![CAP_IDENT4]);

        // 6. Prefs (identity.limit, fronting_layers narrower vs wider/null), remaps (+ maintainer),
        //    seal1, ident3, ident5, ident6, purged ops, and enabled_caps filtering.
        let lim = mk(1070, "pref.set", 1, None, serde_json::json!({"device": "", "key": "identity.limit", "value": 4}));
        assert_eq!(needs_for([&lim], ALL_CAPS), vec![CAP_IDENT1]);
        let fl_narrow = mk(
            1071,
            "pref.set",
            1,
            None,
            serde_json::json!({"device": "", "key": "identity.fronting_layers", "value": ["front"]}),
        );
        let fl_wide = mk(
            1072,
            "pref.set",
            1,
            None,
            serde_json::json!({"device": "", "key": "identity.fronting_layers", "value": ["front", "cocon", "present"]}),
        );
        let fl_null = mk(
            1073,
            "pref.set",
            1,
            None,
            serde_json::json!({"device": "", "key": "identity.fronting_layers", "value": null}),
        );
        assert_eq!(needs_for([&fl_narrow], ALL_CAPS), vec![CAP_IDENT1]);
        assert_eq!(needs_for([&fl_wide, &fl_null], ALL_CAPS), Vec::<String>::new());

        let remap_plain = mk(1080, "remap.create", 1, Some(&m1), serde_json::json!({"scope": "partial"}));
        let remap_maint =
            mk(1081, "remap.create", 1, Some(&m2), serde_json::json!({"scope": "partial", "maintainer": m1}));
        assert_eq!(needs_for([&remap_plain], ALL_CAPS), vec![CAP_IDENT2]);
        assert_eq!(needs_for([&remap_maint], ALL_CAPS), vec![CAP_IDENT2, CAP_IDENT4M]);

        let root = mk(1090, "key.root", 1, None, serde_json::json!({"epoch": 1}));
        let holds_on =
            mk(1091, "pref.set", 1, None, serde_json::json!({"device": "", "key": "identity.holds_on", "value": true}));
        let rev_v2 = mk(1092, "front.review_resolve", 2, None, serde_json::json!({"resolution": "discard"}));
        let fc_v2 = mk(1093, "front.change", 2, Some(&acct), serde_json::json!({"replaces": "x"}));
        let comp = mk(1094, "member.set", 2, Some(&m1), serde_json::json!({"composition": {"form": "member"}}));
        let fc_v3 = mk(1095, "front.change", 3, Some(&acct), serde_json::json!({}));
        let flock = mk(1096, "front.lock", 1, Some(&acct), serde_json::json!({}));
        let fdef_v2 = mk(1097, "front.define", 2, Some(&acct), serde_json::json!({}));
        let hold_late = mk(
            1098,
            "pref.set",
            1,
            None,
            serde_json::json!({"device": "", "key": "identity.hold_late", "value": true}),
        );
        let state_end = mk(
            1099,
            "relationship.set",
            2,
            Some(&custom_row),
            serde_json::json!({"form": "v2", "ends": [{"role": "from", "kind": "state", "id": "s1"}]}),
        );
        let purged = mk(1100, "remap.create", 1, Some(&m1), serde_json::json!({"purged": true}));

        assert_eq!(needs_for([&root], ALL_CAPS), vec![CAP_SEAL1]);
        assert_eq!(needs_for([&holds_on], ALL_CAPS), vec![CAP_IDENT3]);
        assert_eq!(needs_for([&rev_v2], ALL_CAPS), vec![CAP_IDENT3]);
        assert_eq!(needs_for([&fc_v2], ALL_CAPS), vec![CAP_IDENT3]);
        assert_eq!(needs_for([&comp], ALL_CAPS), vec![CAP_IDENT5]);
        for op6 in [&fc_v3, &flock, &fdef_v2, &hold_late] {
            assert!(needs_for([op6], ALL_CAPS).contains(&CAP_IDENT6.to_string()), "expected ident6 for {op6:?}");
        }
        // A `state` end is refused by this core's relation validation until I6, so such a patch is
        // opaque here: it projects nothing and derives nothing (R2a1 r2, Astra M3).
        assert!(!matches!(crate::op::validate(&state_end), Ok(crate::op::Known::Yes(_))));
        assert_eq!(needs_for([&state_end], ALL_CAPS), Vec::<String>::new());
        assert_eq!(needs_for([&purged], ALL_CAPS), Vec::<String>::new(), "purged ops set no capability");

        // enabled_caps filter: under R2a1's release only seal1 + ident2 activated; R2a2 adds ident4
        // (the Dual template), and ident1 (`identity.limit`) and ident4m (a maintainer) stay off.
        assert_eq!(
            needs_for([&dual_op1, &dual_op2, &remap_maint, &root, &lim], &[CAP_SEAL1, CAP_IDENT2]),
            vec![CAP_IDENT2, CAP_SEAL1]
        );
        assert_eq!(
            needs_for([&dual_op1, &dual_op2, &remap_maint, &root, &lim], ENABLED_CAPS_FOR_RELEASE),
            vec![CAP_IDENT2, CAP_IDENT4, CAP_SEAL1]
        );
    }

    /// R2a1 r2 (Astra H3, IDENTITY §3.6, §11.1): only the stable legacy Contains row is §3.6's
    /// pref copy, so only it may carry `migration_source` without a capability. Any other Contains
    /// row naming a member and a group is an additional row (ident1), whatever source it claims,
    /// also through a later sparse patch; its `migration_source` write is an ordinary link control.
    #[test]
    fn migration_source_exempts_only_the_stable_contains_row() {
        let acct = crate::id::new_id(900, [1; 10]);
        let scope = format!("account:{acct}");
        let contains_ty = crate::identity::contains_type_id(&acct);
        let m1 = crate::id::new_id(903, [4; 10]);
        let g1 = crate::id::new_id(905, [6; 10]);
        let legacy_row = crate::identity::legacy_contains_id(&acct, &m1);
        let other_row = crate::id::new_id(906, [7; 10]);
        let pref_op = crate::id::new_id(907, [8; 10]);
        let ends = serde_json::json!([
            {"role": "from", "kind": "member", "id": m1},
            {"role": "to", "kind": "group", "id": g1}
        ]);
        let mk = |t: u64, entity: &str, payload: serde_json::Value| -> Op {
            let mut o = local_op(t, "relationship.set", &scope, Some(entity), payload);
            o.v = 2;
            assert!(matches!(crate::op::validate_new(&o), Ok(crate::op::Known::Yes(_))), "{o:?}");
            o
        };
        let ident1_release: &[&str] = &[CAP_SEAL1, CAP_IDENT1, CAP_IDENT2];
        let sourced = |entity: &str| {
            mk(
                1000,
                entity,
                serde_json::json!({"form": "v2", "type_id": contains_ty, "ends": ends, "migration_source": pref_op}),
            )
        };

        // The stable row's pref copy sets nothing.
        assert_eq!(needs_for([&sourced(&legacy_row)], ALL_CAPS), Vec::<String>::new());
        assert_eq!(needs_for([&sourced(&legacy_row)], ident1_release), Vec::<String>::new());
        // Another row with the same payload is an additional Contains row.
        let other = sourced(&other_row);
        assert_eq!(needs_for([&other], ALL_CAPS), vec![CAP_IDENT1]);
        assert_eq!(needs_for([&other], ident1_release), vec![CAP_IDENT1]);
        // Through a later sparse patch: the type in one write, the ends (and a source) in another.
        let typed = mk(
            1000,
            &other_row,
            serde_json::json!({"form": "v2", "type_id": contains_ty, "migration_source": pref_op}),
        );
        let sparse = mk(1010, &other_row, serde_json::json!({"form": "v2", "ends": ends, "migration_source": pref_op}));
        for batch in [[&typed, &sparse], [&sparse, &typed]] {
            assert_eq!(needs_for(batch, ident1_release), vec![CAP_IDENT1]);
        }
        assert_eq!(needs_for([&sparse], ident1_release), Vec::<String>::new(), "no type yet: no Contains row");

        // Provenance: the pref copy on the stable row carries no link clock; on any other row the
        // same write is an ordinary link control.
        let stable = crate::identity::fold_legacy_contains_link([&sourced(&legacy_row)]);
        assert_eq!((stable.link_hlc, stable.explicit_ends), (None, None));
        let ordinary = crate::identity::fold_legacy_contains_link([&other]);
        assert_eq!(ordinary.link_op_id.as_deref(), Some(other.id.as_str()));
        assert_eq!(ordinary.explicit_ends, Some(ends.clone()));
    }

    /// R2a1 r4 (Astra High, IDENTITY §3.6): the stable row is §3.6's pref copy only with exactly
    /// the member→group pair (in either order). Extra `from` or `to` ends, or a `to` end that is no
    /// group, make it an ordinary Contains row: ident1, and its sourced write is a link control,
    /// also when the row arrives before the Contains type does (a backfill over the whole log).
    #[test]
    fn the_stable_row_exemption_needs_exactly_the_member_to_group_pair() {
        let acct = crate::id::new_id(900, [1; 10]);
        let scope = format!("account:{acct}");
        let contains_ty = crate::identity::contains_type_id(&acct);
        let m1 = crate::id::new_id(903, [4; 10]);
        let m2 = crate::id::new_id(904, [5; 10]);
        let g1 = crate::id::new_id(905, [6; 10]);
        let g2 = crate::id::new_id(908, [9; 10]);
        let legacy_row = crate::identity::legacy_contains_id(&acct, &m1);
        let pref_op = crate::id::new_id(907, [8; 10]);
        let end = |role: &str, kind: &str, id: &str| serde_json::json!({"role": role, "kind": kind, "id": id});
        let sourced = |ends: serde_json::Value| -> Op {
            let payload =
                serde_json::json!({"form": "v2", "type_id": contains_ty, "ends": ends, "migration_source": pref_op});
            let mut o = local_op(1000, "relationship.set", &scope, Some(&legacy_row), payload);
            o.v = 2;
            assert!(matches!(crate::op::validate_new(&o), Ok(crate::op::Known::Yes(_))), "{o:?}");
            o
        };
        // The Contains template, unchanged, arriving after the row.
        let (_, [tv1, tv2]) = crate::identity::template_patches(&acct, "contains").unwrap();
        let ty = |t: u64, v: u32, payload: serde_json::Value| -> Op {
            let mut o = local_op(t, "reltype.set", &scope, Some(&contains_ty), payload);
            o.v = v;
            o
        };
        let (tv1, tv2) = (ty(1100, 1, tv1), ty(1101, 2, tv2));
        let ident1_release: &[&str] = &[CAP_SEAL1, CAP_IDENT1, CAP_IDENT2];

        // The exact pair, either order: the pref copy, no capability and no link clock.
        for ends in [
            serde_json::json!([end("from", "member", &m1), end("to", "group", &g1)]),
            serde_json::json!([end("to", "group", &g1), end("from", "member", &m1)]),
        ] {
            let row = sourced(ends);
            assert_eq!(needs_for([&row, &tv1, &tv2], ident1_release), Vec::<String>::new());
            assert_eq!(crate::identity::fold_legacy_contains_link([&row]).link_hlc, None);
        }
        // Not the pair: an extra `to`, an extra `from`, a `to` that is a member.
        for ends in [
            serde_json::json!([end("from", "member", &m1), end("to", "group", &g1), end("to", "group", &g2)]),
            serde_json::json!([end("from", "member", &m1), end("from", "member", &m2), end("to", "group", &g1)]),
            serde_json::json!([end("from", "member", &m1), end("to", "member", &m2)]),
        ] {
            let row = sourced(ends.clone());
            assert_eq!(needs_for([&row, &tv1, &tv2], ident1_release), vec![CAP_IDENT1], "{ends}");
            assert_eq!(needs_for([&row, &tv1, &tv2], ALL_CAPS), vec![CAP_IDENT1], "{ends}");
            let prov = crate::identity::fold_legacy_contains_link([&row]);
            assert_eq!(prov.link_op_id.as_deref(), Some(row.id.as_str()), "a link control: {ends}");
            assert_eq!(prov.explicit_ends, Some(ends));
        }
    }

    /// R2a1 r2 (Astra M2, IDENTITY §11.1): an accepted change to the Contains template needs ident4
    /// even once it is reverted. Every prefix the server ever derived from (live, one op at a time)
    /// and the whole history (backfill, rebuild replay) agree, in every arrival order.
    #[test]
    fn reverted_contains_template_edits_keep_ident4_in_backfill() {
        let acct = crate::id::new_id(900, [1; 10]);
        let scope = format!("account:{acct}");
        let contains_ty = crate::identity::contains_type_id(&acct);
        let (_, [tv1, tv2]) = crate::identity::template_patches(&acct, "contains").unwrap();
        let mk = |t: u64, v: u32, payload: serde_json::Value| -> Op {
            let mut o = local_op(t, "reltype.set", &scope, Some(&contains_ty), payload);
            o.v = v;
            assert!(matches!(crate::op::validate_new(&o), Ok(crate::op::Known::Yes(_))), "{o:?}");
            o
        };
        let v1 = mk(1000, 1, tv1);
        let v2 = mk(1001, 2, tv2);
        let edit = mk(1010, 2, serde_json::json!({"priority": 1}));
        let restore = mk(1020, 2, serde_json::json!({"priority": 0}));
        let ident4_release: &[&str] = &[CAP_SEAL1, CAP_IDENT2, CAP_IDENT4];
        assert_eq!(needs_for([&v1, &v2], ident4_release), Vec::<String>::new(), "the template alone");

        let ops = [&v1, &v2, &edit, &restore];
        let orders: [[usize; 4]; 6] =
            [[0, 1, 2, 3], [0, 1, 3, 2], [3, 2, 1, 0], [2, 0, 3, 1], [1, 3, 0, 2], [3, 0, 1, 2]];
        for enabled in [ident4_release, ALL_CAPS] {
            let whole = needs_for(ops, enabled);
            assert_eq!(whole, vec![CAP_IDENT4], "whole history");
            for order in orders {
                let arrived: Vec<&Op> = order.iter().map(|&i| ops[i]).collect();
                let mut live: BTreeSet<String> = BTreeSet::new();
                for k in 1..=arrived.len() {
                    live.extend(needs_for(arrived[..k].iter().copied(), enabled));
                }
                assert_eq!(live.into_iter().collect::<Vec<_>>(), whole, "live prefixes, order {order:?}");
                assert_eq!(needs_for(arrived.iter().copied(), enabled), whole, "replay, order {order:?}");
            }
        }
    }

    /// R2a1 r2 (Astra M3): a relation patch this core does not recognise (a retained malformed v2
    /// patch, an unknown version) projects nothing, so it derives nothing and lends no prefix
    /// context: the same `op::validate` rule as projection. A formerly opaque v2 patch that this
    /// core now supports (`see_messages`) counts.
    #[test]
    fn unrecognised_relation_patches_set_no_capability() {
        let acct = crate::id::new_id(900, [1; 10]);
        let scope = format!("account:{acct}");
        let contains_ty = crate::identity::contains_type_id(&acct);
        let m1 = crate::id::new_id(903, [4; 10]);
        let g1 = crate::id::new_id(905, [6; 10]);
        let legacy_row = crate::identity::legacy_contains_id(&acct, &m1);
        let other_row = crate::id::new_id(906, [7; 10]);
        let other_ty = crate::id::new_id(908, [9; 10]);
        let ends = serde_json::json!([
            {"role": "from", "kind": "member", "id": m1},
            {"role": "to", "kind": "group", "id": g1}
        ]);
        let mk = |t: u64, kind: &str, v: u32, entity: &str, payload: serde_json::Value| -> Op {
            let mut o = local_op(t, kind, &scope, Some(entity), payload);
            o.v = v;
            o
        };
        let known = |o: &Op| matches!(crate::op::validate(o), Ok(crate::op::Known::Yes(_)));
        let create = mk(
            1000,
            "relationship.set",
            2,
            &legacy_row,
            serde_json::json!({"form": "v2", "type_id": contains_ty, "ends": ends}),
        );
        assert!(known(&create));

        // Retained v2 patches with "inherit" (v3 only), and an unknown version: opaque here.
        let inherit_v2 =
            mk(1010, "relationship.set", 2, &legacy_row, serde_json::json!({"form": "v2", "see": "inherit"}));
        let future = mk(1011, "relationship.set", 4, &legacy_row, serde_json::json!({"form": "v2", "see": "both"}));
        let type_inherit = mk(1012, "reltype.set", 2, &other_ty, serde_json::json!({"see": "inherit"}));
        for o in [&inherit_v2, &future, &type_inherit] {
            assert!(!known(o), "{o:?} is not recognised");
            assert_eq!(needs_for([&create, o], ALL_CAPS), Vec::<String>::new(), "{o:?}");
        }
        // Nor do they lend prefix context: an opaque write of type and ends leaves a later sparse
        // patch with no Contains row to judge.
        let opaque_context = mk(
            1020,
            "relationship.set",
            2,
            &other_row,
            serde_json::json!({"form": "v2", "type_id": contains_ty, "ends": ends, "see": "inherit"}),
        );
        let sparse = mk(1030, "relationship.set", 2, &other_row, serde_json::json!({"form": "v2", "note": "n"}));
        assert!(!known(&opaque_context) && known(&sparse));
        assert_eq!(needs_for([&opaque_context, &sparse], ALL_CAPS), Vec::<String>::new());

        // A v2 see_messages patch, opaque to deploy 5's core and supported now, counts.
        let see_messages =
            mk(1040, "relationship.set", 2, &legacy_row, serde_json::json!({"form": "v2", "see_messages": "back"}));
        assert!(known(&see_messages));
        assert_eq!(needs_for([&create, &inherit_v2, &see_messages], ALL_CAPS), vec![CAP_IDENT4]);
    }
}
