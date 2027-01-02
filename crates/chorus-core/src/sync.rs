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

use crate::identity::held;
use crate::op::{self, Op, OpError, Scope};
use crate::server_auth::Record;
use crate::time::{self, ClockSample};

mod kept;
mod mem_access;
pub use kept::{AccessNotice, AccessNotices, CAP_ACCESS1, GONE, KnownChannels};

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
        /// The channels and threads this `access1` device holds something of ([`KnownChannels`],
        /// D-453, SYNC §6.5 "A lost chat"), so the server can say which of them are lost without
        /// naming a chat the device never saw. Omitted for non-`access1` devices.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        known_channels: KnownChannels,
        /// Those this device hides now, each since when ([`MemStore::access`]): a loss the server
        /// said only in a welcome is in no log, so a grant made while the device was away is news
        /// only the device can ask for.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        lost_channels: BTreeMap<String, i64>,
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
        /// The chats this account lost or got back that this device has not heard of (D-453), and on
        /// a `reconcile` every one it can't view now. Only for a device that stated [`CAP_ACCESS1`].
        #[serde(default, skip_serializing_if = "AccessNotices::is_empty")]
        access: AccessNotices,
    },
    /// [`AccessNotice`], live: before the `caught` that no longer counts the chat, and before the
    /// `scope` that takes its space away. Only for a device that stated [`CAP_ACCESS1`].
    Access {
        channel: String,
        space: String,
        state: String,
        since: i64,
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
    /// One chunk of an account's held evidence, for its own devices only (IDENTITY §8.3, I2a2a
    /// step 4; [`crate::identity::held_wire`]): ids, enums and numbers. A server sends it only when
    /// it enables `ident3` ([`CAP_IDENT3`]) and the device stated it in `hello.caps`.
    HeldEvidence {
        /// Names the snapshot the chunk belongs to.
        snapshot: String,
        chunk: u32,
        /// More chunks of this snapshot follow.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        more: bool,
        /// Chunk 0 only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        head: Option<Box<crate::identity::held_wire::Head>>,
        #[serde(default, skip_serializing_if = "crate::map::Map::is_empty")]
        items: BTreeMap<String, crate::identity::held::Pinned>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        applied: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ever_won: Vec<String>,
        /// The account's unproven (restored or imported) ops, as inclusive seq ranges.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unproven: Vec<(i64, i64)>,
        /// Own ledger-moving ops deleted for good, and otherwise purged ones
        /// ([`crate::identity::held_wire::Snapshot`]); a core from before them reads past them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        erased: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        purged: Vec<String>,
        /// A head-only advance ([`crate::identity::held_wire::advance_frame`]): the lists are those
        /// of the snapshot whose [`crate::identity::held_wire::lists_id`] this names; only the head
        /// moved. Set only on a single chunk 0 with no lists.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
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
/// server loader and the startup backfill (`accounts::ensure_release_needs`); I2a2c added
/// `CAP_IDENT3`; S1a and I3m add `CAP_IDENT1` and `CAP_IDENT4M` together, and the way back from those is
/// this list without the two (D-562).
pub const ENABLED_CAPS_FOR_RELEASE: &[&str] = &[CAP_SEAL1, CAP_IDENT1, CAP_IDENT2, CAP_IDENT3, CAP_IDENT4, CAP_IDENT4M];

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
/// reference evaluator, and device upgrade warnings). Purged ops are ignored, with two exceptions, since what an
/// account needs never shrinks in the app:
/// - a held change that was deleted for good (`op::is_held_erased`): its kind and version still count. Its fields
///   are gone, so `ident4m`, which reads one, goes with the last remap that names a maintainer (IDENTITY §4.5; the
///   server's `accounts::forget_erased_maintainer`).
/// - the tombstone of a turn-on (`held::is_purged_holds_on_pref`, D-546, D-558): it may be all that is left of it, and
///   the account's held changes go on without it. No other preference's tombstone counts.
pub fn needs_for<'a>(ops_with_prefix: impl IntoIterator<Item = &'a Op>, enabled_caps: &[&str]) -> Vec<String> {
    if enabled_caps.is_empty() {
        return Vec::new();
    }
    needs_of(ops_with_prefix.into_iter().collect(), enabled_caps)
}

/// [`needs_for`], in one copy for every kind of iterator (4 to 5 KB of wasm each).
fn needs_of(mut ops: Vec<&Op>, enabled_caps: &[&str]) -> Vec<String> {
    // A relation patch or time schedule this core does not recognise projects nothing (`model::apply_op` asks
    // `op::validate` the same), so it neither derives a capability nor lends prefix context: a
    // retained malformed v2 patch, an unknown version (R2a1 r2, Astra M3).
    let recognised = |o: &Op| {
        !matches!(o.kind.as_str(), "relationship.set" | "reltype.set" | "system.set")
            || matches!(op::validate(o), Ok(op::Known::Yes(_)))
    };
    let counts = |o: &Op| {
        !op::is_purged(&o.payload)
            || op::is_held_erased(&o.payload)
            || crate::identity::held::is_purged_holds_on_pref(o)
    };
    ops.retain(|o| counts(o) && recognised(o));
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
                // D-548: a plan is unpacked by an `ident3` server; its header says so
                if o.v >= 2 || payload.is_some_and(|p| p.contains_key("plan")) {
                    add(CAP_IDENT3);
                }
            }
            "remap.reverse" => add(CAP_IDENT2),
            // D-548 (plan review L7): the server's unpacking record counts as the header does
            "remap.unpacked" => add(CAP_IDENT3),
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
                } else if key == crate::identity::held::HOLDS_ON
                    && device.is_empty()
                    && (val.is_some_and(|v| *v == true) || op::is_purged(&o.payload))
                {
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
    /// Which chats this account lost or got back (D-453), before anything of a scope is swept or
    /// forgotten: what the device holds of a lost one is hidden and kept. `restored`: the server's epoch
    /// changed, and the list is all it knows. Whether anything of it was news. A store that keeps
    /// nothing hidden keeps the default.
    fn take_access(&mut self, _notices: Vec<AccessNotice>, _restored: bool) -> bool {
        false
    }
    /// The digests of `scope` agree. Keep omissions hidden, trim expired rows and report whether
    /// this account has copies to offer a restored server.
    fn settle_kept(&mut self, _scope: &str, _window: Option<i64>) -> bool {
        false
    }
    /// Keep confirmed/restoring ops of a lost `space:` scope hidden instead of forgetting them
    /// when the server has no notice row (backup predating a grant, or pre-notice upgrade).
    fn keep_scope(&mut self, _scope: &str, _factor: i64) {}
    /// Keep confirmed ops of whole channels omitted from a repair of `scope` hidden instead of
    /// sweeping them (e.g. a loss that predated the server's notice log while this device was offline).
    fn keep_omitted_channels(&mut self, _scope: &str, _keep: &BTreeSet<String>) {}
    /// What `hello.known_channels` of an `access1` device says.
    fn known_channels(&self) -> KnownChannels {
        BTreeMap::new()
    }
    /// What `hello.lost_channels` of an `access1` device says.
    fn lost_channels(&self) -> BTreeMap<String, i64> {
        BTreeMap::new()
    }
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

/// The table of the wait for an account's turn-on ([`turn_on_made`]): a name for the send order only, no
/// projection table, so [`deps`] and the parent states never see it.
const TURN_ON: &str = "held review";

/// §8.2's barrier (D-551) in the send order's own terms: the account's turn-on brings "held review" of
/// the account into being, and each of its front and remap ops names it. So none of them leaves while a
/// turn-on of this device is unaccepted, wherever the two sit in the outbox. Without `ident3` no device
/// writes a turn-on, and nothing waits.
fn turn_on_made(op: &Op) -> Option<Dep> {
    held::is_turn_on(op).then(|| Dep { table: TURN_ON, id: op.scope.clone() })
}

fn turn_on_named(op: &Op) -> Option<Dep> {
    held::waits_for_turn_on(op).then(|| Dep { table: TURN_ON, id: op.scope.clone() })
}

/// What the send order waits for of `op` ([`Creators`]): the entity it creates, or the turn-on.
fn made_for_send(op: &Op) -> Option<Dep> {
    created_dep(op).or_else(|| turn_on_made(op))
}

/// What this connection knows of the account's turn-on, beside what the outbox holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TurnOn {
    /// Nothing more to learn: only an unaccepted turn-on in the outbox is waited for.
    #[default]
    Settled,
    /// Nobody has said yet whether the account has held review on: what depends on it waits.
    Asking,
    /// The server does not let the account turn it on now ([`ClientEngine::parked`]): ordinary switches go,
    /// as for any account without it.
    Refused,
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
    /// Whether the account's front and remap ops wait for more than the outbox shows.
    turn_on: TurnOn,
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
        if dep.table == TURN_ON {
            match self.turn_on {
                TurnOn::Settled => {}
                // out of this queue's hands, like a restore copy: no op here can end the wait
                TurnOn::Asking => return vec![(String::new(), true)],
                TurnOn::Refused => return Vec::new(),
            }
        }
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
        // a restore copy goes back in its old order, the turn-on's own copy among them
        let mut named = deps(op);
        if let Some(on) = turn_on_named(op).filter(|_| !restore) {
            named.insert(on);
        }
        for dep in named {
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
    /// Scopes with a chat that came back on this connection: a digest that agrees may be from before, so
    /// one more check comes before offering restore copies ([`ClientStore::settle_kept`]).
    returned: BTreeSet<String>,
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
    /// D-557. Last correlated answer was a pause. Unlike the deadline it lasts through a retry flight.
    paused_reviews: BTreeSet<String>,
    /// Pending ops (of either queue) this engine found waiting on an entity it has not had
    /// accepted, with the `(table, entity)` dependency that blocks each and whether the op is a
    /// restore copy. They are skipped without spending the scan budget, so a head of blocked ops
    /// cannot starve the outbox behind them; an entry goes when its blocker is no longer
    /// unaccepted. Bounded by the outbox (one entry per waiting op).
    blocked_pending: BTreeMap<String, (Dep, bool)>,
    /// Ops of units the pump found too heavy to send in one push ([`UNIT_MAX_BYTES`], a unit an
    /// older build queued): refused on the device at the next frame, never sent (Astra d547 H3).
    too_heavy: BTreeSet<String>,
    /// Ops the server refused `upgrade_required` *for now* (`retry`: the account is not let in to what they
    /// need, I2a2c). Nothing on this connection can change that, so they stay in the outbox and go again
    /// after the next Welcome.
    parked: BTreeSet<String>,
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
            returned: BTreeSet::new(),
            window: None,
            fence: None,
            caps: Vec::new(),
            held: BTreeMap::new(),
            paused_reviews: BTreeSet::new(),
            blocked_pending: BTreeMap::new(),
            too_heavy: BTreeSet::new(),
            parked: BTreeSet::new(),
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
            known_channels: if self.access1() { store.known_channels() } else { BTreeMap::new() },
            lost_channels: if self.access1() { store.lost_channels() } else { BTreeMap::new() },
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

    /// What this connection knows of the account's turn-on ([`TurnOn`]).
    pub(crate) fn turn_on(&self) -> TurnOn {
        self.creators.turn_on
    }

    pub(crate) fn set_turn_on(&mut self, turn_on: TurnOn) {
        self.creators.turn_on = turn_on;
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
                let mut taken: BTreeSet<String> = crate::sort::set(
                    self.in_flight
                        .values()
                        .flat_map(|f| f.ids.iter().map(|(id, _)| id.clone()))
                        .chain(self.held.keys().cloned()),
                );
                for id in &self.parked {
                    taken.insert(id.clone());
                }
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
                // the turn-on goes in a push of its own (§8.2): what waits for it waits for nothing else
                if !restore && held::is_turn_on(&op) {
                    if chosen.is_empty() {
                        self.blocked_pending.remove(&op.id);
                        chosen.push(op);
                    }
                    full = true;
                    break;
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

    /// How many ops of the outbox nothing on this connection can move now: those with a time to go at
    /// ([`ClientEngine::held`]: slow mode, a server that asked to be asked later), those kept until another
    /// connection ([`ClientEngine::parked`]) and, once nothing is on its way, those that wait for one of these. One
    /// that is no longer on its way counts nothing. (What waits for the turn-on may go as soon as the evidence is
    /// here, so it isn't counted.)
    pub fn deferred_count(&self, store: &dyn ClientStore) -> usize {
        let parked = self.parked.iter().filter(|id| !self.held.contains_key(*id));
        let behind = self.blocked_pending.iter().filter(|(id, (dep, _))| {
            self.in_flight.is_empty()
                && dep.table != TURN_ON
                && !self.held.contains_key(*id)
                && !self.parked.contains(*id)
        });
        let ids = self.held.keys().chain(parked).chain(behind.map(|(id, _)| id));
        ids.filter(|id| store.unaccepted(id)).count()
    }

    /// Whether `scope` is being pulled or repaired: its live delivery is paused until `caught`.
    pub(crate) fn is_pulling(&self, scope: &str) -> bool {
        self.pulls_out.contains_key(scope) || self.repairing.contains_key(scope)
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
            // (a repair with no pull out had its answer while a restore copy was pending: it needs another)
            if !live.contains(&scope) || self.pulls_out.contains_key(&scope) {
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

    /// Whether this device stated `access1` (D-453 lost-chat retention).
    fn access1(&self) -> bool {
        self.caps.iter().any(|c| c == CAP_ACCESS1)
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
                if self.access1() {
                    store.keep_omitted_channels(scope, &seen);
                }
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
            if self.returned.remove(scope) || store.settle_kept(scope, self.window) {
                self.deferred.insert(scope.to_string());
            }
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

    /// A delivery, a cancelled unit or another tab can settle an op without an ack.
    pub(crate) fn review_paused(&mut self, store: &dyn ClientStore) -> bool {
        self.paused_reviews.retain(|id| store.unaccepted(id));
        !self.paused_reviews.is_empty()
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
            Frame::Welcome { epoch, account_id, offset_ms, scopes, max_seq, reconcile, read_only, access, .. } => {
                self.last_offset_ms = offset_ms;
                if self.account_id.as_ref() != Some(&account_id) {
                    self.paused_reviews.clear();
                }
                store.set_account(&account_id);
                self.account_id = Some(account_id);
                self.read_only = read_only;
                store.set_epoch(&epoch);
                store.take_access(access.list(), reconcile);
                self.returned.clear();
                // scopes the account lost while this device was away
                for gone in store.scopes().into_iter().filter(|s| !scopes.contains(s)) {
                    if self.access1() {
                        store.keep_scope(&gone, if reconcile { 0 } else { -1 });
                    }
                    store.forget(&gone);
                }
                self.repairing.clear();
                self.repair_attempts.clear();
                self.deferred.clear();
                self.parked.clear();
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
                    self.paused_reviews.remove(&r.id);
                    // a retry of a row no longer on its way (confirmed meanwhile, refused, given up)
                    // holds and counts nothing; a hold it had goes (r17, M2)
                    if r.error.as_ref().is_some_and(|e| e.retry) && !store.unaccepted(&r.id) {
                        self.held.remove(&r.id);
                        self.unknown_parent_since.remove(&r.id);
                        self.unknown_parent_retries.remove(&r.id);
                        continue;
                    }
                    if r.error.as_ref().is_some_and(|e| e.retry && e.code == "held_paused") {
                        self.paused_reviews.insert(r.id.clone());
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
                        (_, _, Some(e)) if e.code == UPGRADE_REQUIRED => {
                            if let Some(ms) = e.retry_after_ms {
                                self.held.insert(r.id.clone(), self.now.saturating_add(ms));
                            } else {
                                self.parked.insert(r.id.clone());
                            }
                            if sent(&r.id).and_then(|s| s.frozen).is_some_and(|o| held::is_turn_on(o)) {
                                self.creators.turn_on = TurnOn::Refused;
                            }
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
                    // kept copies a restored server may not have go to it now
                    if store.restore_pending() {
                        out.extend(self.pump_with(store, egress));
                    }
                }
            }
            Frame::Access { channel, space, state, since } => {
                let back = state == "back";
                if store.take_access(vec![AccessNotice { channel, space, state, since }], false) && back {
                    // the check that finds what to pull again (`after_restore`, below); of every scope: what
                    // could not be placed while the chat was lost may be of another space
                    for scope in store.scopes() {
                        self.returned.insert(scope.clone());
                        self.deferred.insert(scope);
                    }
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
                    if self.access1() {
                        store.keep_scope(r, -1);
                    }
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
    /// The chats this account lost, each with since when; negative, got back then (D-453).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub access: BTreeMap<String, i64>,
    /// What this device holds of the chats it lost, hidden ([`kept`]): rows of the same storage.
    #[serde(skip)]
    pub kept: BTreeMap<String, Record>,
    #[serde(skip)]
    pub(crate) lost: kept::Lost,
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
    /// The account's held evidence (I2a2a step 4, [`crate::replica::held`]): only on a connection
    /// where this device and the server both said `ident3`, so absent (and not saved) otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_sync: Option<Box<crate::replica::held::HeldSync>>,
    /// The `remap.unpacked` records whose refused entries the person has seen and let go on this device
    /// ([`crate::replica::Replica::dismiss_issue`]).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub outcomes_seen: BTreeSet<String>,
    /// The ids in `ops` of the remaps with a plan and the server's records of unpacking them (D-548), so that
    /// *Sync issues*, read after every change, never walks the log. Kept by [`MemStore::put_row`]; an id whose
    /// row left is passed over.
    #[serde(skip)]
    pub(crate) planned: BTreeSet<String>,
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
    let Ok(op) = crate::json::from_value::<Op>(entry.clone()) else { return false };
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
        self.put_row(Record::Unsigned(op));
    }

    /// Whether `o` is the tombstone of a change this account deleted for good, which nothing replaces: the
    /// marker ([`crate::op::is_held_erased`]) where an erase reaches
    /// ([`crate::identity::held::erase_reaches`]). Under any other op the marker is a tombstone like an
    /// operator's: the server's content still takes its place (D-553).
    pub(crate) fn erased_for_good(&self, o: &Op) -> bool {
        crate::op::is_held_erased(&o.payload) && crate::identity::held::erase_reaches(o, self.account.as_deref())
    }

    /// The one place a row enters `ops`, wherever it comes from: the server, the disk, another tab, a
    /// takeover. So here a change deleted for good stays deleted (I2a2c E2): a copy of
    /// an op whose row is its tombstone ([`MemStore::erased_for_good`]), or which the adopted held
    /// evidence lists as erased, comes in as that tombstone, without its content.
    pub(crate) fn put_row(&mut self, mut record: Record) {
        if !self.erased_for_good(record.op())
            && (self.ops.get(&record.id).is_some_and(|r| self.erased_for_good(r.op()))
                || self.held_sync.as_ref().is_some_and(|h| h.erases(&record)))
        {
            // a receipt was for the body that goes
            let payload = crate::op::held_erased_payload();
            record = Record::Unsigned(Op { payload, ..record.op().clone() });
            self.touched.insert(record.id.clone());
            self.dirty.insert(record.id.clone());
        }
        if record.kind == "remap.unpacked" || (record.kind == "remap.create" && record.v > 1) {
            self.planned.insert(record.id.clone());
        }
        if let Some(record) = self.keep_if_lost(record) {
            self.ops.insert(record.id.clone(), record);
        }
    }

    /// Whether `o` only says that a change was deleted for good: its tombstone, or the decision to. A restored
    /// server that has neither on its own record refuses both copies for good. There is nothing in them for the
    /// person to read or send again, so they are no sync issue: they go, and what the server has counts. A decision
    /// with anything else in it does say more, and stays one.
    fn tells_of_an_erase(&self, o: &Op) -> bool {
        use crate::identity::held::{erase_reaches, is_erase, resolution_problem};
        self.erased_for_good(o)
            || (is_erase(o) && erase_reaches(o, self.account.as_deref()) && resolution_problem(&o.payload).is_none())
    }

    /// Give up an op for good, in every tab (r7 O0): out of both queues, and a tombstone saved with the
    /// outbox, so a tab that missed this removal cannot send its copy after taking over.
    pub(crate) fn give_up(&mut self, id: &str) {
        self.ops.remove(id);
        self.local_order.retain(|x| x != id);
        self.restoring.remove(id);
        // nor a sync issue for it (a companion an older server refused alone: Helium r3 #4)
        self.rejected.remove(id);
        self.dropped.insert(id.into());
        self.dirty.remove(id);
        self.touched.insert(id.into());
        self.removed.insert(id.into());
        self.meta_dirty = true;
    }

    /// The rows the adopted held evidence lists as erased lose their content ([`MemStore::put_row`]).
    pub(crate) fn drop_erased(&mut self) {
        let Some(snap) = self.held_sync.as_ref().and_then(|h| h.adopted.as_ref()) else { return };
        for id in snap.erased.clone() {
            if let Some(r) = self.ops.get(&id).filter(|r| !crate::op::is_held_erased(&r.payload)).cloned() {
                self.put_row(r);
            }
        }
    }

    /// Whether `o` is a new op of this device that is still to go, now or once an upgrade lets it
    /// ([`ClientStore::relist_upgraded`]).
    pub(crate) fn may_still_go(&self, o: &Op) -> bool {
        o.seq.is_none()
            && !self.dropped.contains(&o.id)
            && !self.is_restoring(&o.id)
            && self.rejected.get(&o.id).is_none_or(|e| e.code == UPGRADE_REQUIRED)
    }

    /// Replace the whole server record under its ID: the authoritative delivery, the one way an
    /// awaiting copy is settled with content (its marker goes in the same change).
    ///
    /// So it is also the one way a change deleted for good comes back: the server was restored to before the
    /// erase, and its own record does not name it (IDENTITY §8.7). A tombstone this device has from before is a copy
    /// like any other, or it alone would go on without a change that everybody else has. If the server does have it
    /// as deleted, the evidence of this epoch says so, and [`MemStore::put_row`] asks that.
    fn put_remote_record(&mut self, record: Record) {
        let id = &record.id;
        if self.ops.get(id).is_some_and(|r| self.erased_for_good(r.op())) {
            self.ops.remove(id);
        }
        if self.rejected.remove(id).is_some()
            | self.restoring.remove(id)
            | self.dropped.remove(id)
            | self.awaiting_canonical.remove(id)
        {
            self.meta_dirty = true;
        }
        self.dirty.insert(id.clone());
        self.touched.insert(id.clone());
        self.put_row(record);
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
        self.touch_unsent();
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
        removed.into_iter().filter(|id| !self.holds(id)).collect()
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
        let rows =
            self.dirty.iter().filter_map(|id| self.ops.get(id).or_else(|| self.kept.get(id))).map(copy).collect();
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
        self.ops.contains_key(id) || self.kept.contains_key(id)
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
    /// Whether `account` is the one this device syncs as (the last Welcome's). Not an op's author:
    /// [`MemStore::admits`] alone asks that.
    pub fn is_own_account(&self, account: &str) -> bool {
        self.account.as_deref() == Some(account)
    }

    pub fn readable(&self, id: &str, read: Read) -> Option<&Op> {
        self.ops.get(id).map(Record::op).filter(|o| self.admits(o, read))
    }

    fn admits(&self, o: &Op, read: Read) -> bool {
        (!matches!(read, Read::Content) || !self.unplaced_for_read(&o.id)) && self.admits_placed(o, read)
    }

    fn admits_placed(&self, o: &Op, read: Read) -> bool {
        // an awaiting copy (D-488) keeps the ceiling it had while it was a pending restore copy
        let restore_copy = if o.seq.is_none() { self.is_restoring(&o.id) } else { self.is_awaiting(&o.id) };
        let foreign_restore =
            restore_copy && o.account_id.as_deref().is_some_and(|author| self.account.as_deref() != Some(author));
        if foreign_restore {
            return false;
        }
        let refused = self.rejected.contains_key(&o.id);
        match read {
            // an unsent op of a chat this account lost stays in the outbox, out of view (D-453)
            Read::Content => !refused && !(o.seq.is_none() && self.is_lost(o)),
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
        if !self.access.is_empty() {
            field("lost", &mut self.access.iter().filter(|(_, since)| **since > 0).map(|(chat, _)| chat.as_str()));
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
        // (a kept row of a lost chat, D-453, outlives its scope)
        if !self.scopes.is_empty() && !self.scopes.contains(&o.scope) && o.seq.is_none_or(|s| s > 0) {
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
        // accepted just before the chat was lost
        if self.ops.get(id).is_some_and(|r| self.is_lost(r)) {
            self.hide(id.into(), 1);
        }
    }
    /// A refusal of a pending row: a protected copy only under [`MemStore::answers_restore_copy`],
    /// receipt-bearing ones included (it stays on the device, under the read rule's ceiling).
    fn reject_sent(&mut self, id: &str, error: AckError, sent: Option<Sent<'_>>) {
        let Some(record) = self.ops.get(id).filter(|r| r.seq.is_none()) else { return };
        if protected_record(record) && !self.answers_restore_copy(record, sent) {
            return;
        }
        if error.code != UPGRADE_REQUIRED && self.is_restoring(id) && self.tells_of_an_erase(record) {
            self.give_up(id);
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
        self.pending_records(false).filter_map(|o| made_for_send(o).map(|dep| (o.id.clone(), dep))).collect()
    }
    fn restoring_creates(&self) -> Vec<(String, Dep)> {
        self.pending_records(true).filter_map(|o| made_for_send(o).map(|dep| (o.id.clone(), dep))).collect()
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
        self.fold(scope, None)
    }
    fn digest_kept(&self, scope: &str, keep: &BTreeSet<String>) -> Digest {
        self.fold(scope, Some(keep))
    }
    fn restore_pending(&self) -> bool {
        self.pending_records(true).next().is_some()
    }
    fn reset_scope(&mut self, scope: &str) {
        self.cursors.insert(scope.into(), 0);
        self.meta_dirty = true;
    }
    fn trim(&mut self, window: i64) {
        self.sweep(&|r| outside_window(r, Some(window)));
    }
    fn take_access(&mut self, notices: Vec<AccessNotice>, restored: bool) -> bool {
        self.access_said(notices, restored)
    }
    fn settle_kept(&mut self, scope: &str, window: Option<i64>) -> bool {
        self.let_go_of_kept(scope, window)
    }
    fn keep_scope(&mut self, scope: &str, factor: i64) {
        self.keep_scope_hidden(scope, factor);
    }
    fn keep_omitted_channels(&mut self, scope: &str, keep: &BTreeSet<String>) {
        self.keep_omitted_channels_hidden(scope, keep);
    }
    fn known_channels(&self) -> KnownChannels {
        self.known_space_channels()
    }
    fn lost_channels(&self) -> BTreeMap<String, i64> {
        self.access.iter().filter(|(_, since)| **since > 0).map(|(chat, since)| (chat.clone(), *since)).collect()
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
        self.renumber(&|r| {
            if r.seq > Some(0) && outside_window(r, Some(window)) && ids.contains(&r.id) { -1 } else { 1 }
        });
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
        self.evict_all_but(scope, keep);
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
    /// Its hello stated [`CAP_ACCESS1`].
    access: bool,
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
    /// Which chats each account can't view (D-453, `mem_access.rs`).
    pub chats: mem_access::Chats,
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
            chats: Default::default(),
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
        self.notices_restored();
    }

    fn catch_up(&self, account: &str, scope: &str, after: i64, window: Option<i64>) -> Vec<Frame> {
        let unseen = self.unseen(account);
        let ops: Vec<Op> = self
            .scope_ops(scope, after)
            .filter(|o| !outside_window(o, window) && !unseen.contains(&o.id))
            .cloned()
            .collect();
        let to = self.max_seq(scope);
        let mut out: Vec<Frame> = ops
            .chunks(PAGE_OPS)
            .map(|c| Frame::Ops {
                scope: scope.into(),
                ops: c.to_vec(),
                to: c.last().and_then(|o| o.seq).unwrap_or(to),
            })
            .collect();
        out.push(Frame::Caught { scope: scope.into(), to, digest: self.digest_for(account, scope, window) });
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
                || (restore && conn.scopes.contains(&stored.scope) && !self.unseen(&conn.account).contains(&stored.id))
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
        let allowed = Scope::parse(&o.scope).is_some()
            && can(&author)
            && can(&conn.account)
            && (preserved || !self.about_hidden(&conn.account, &o));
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
            Frame::Hello { epoch, cursors, clock, window, caps, .. } => {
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
                let access = caps.iter().any(|c| c == CAP_ACCESS1);
                let notices = if access { self.notices(&account, reconcile) } else { Vec::new() }.into();
                let seen_by = account.clone();
                self.conns.insert(
                    device.into(),
                    Conn { account, sample, scopes: scopes.iter().cloned().collect(), window, access },
                );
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
                        access: notices,
                    },
                ));
                if !reconcile {
                    for s in &scopes {
                        let after = *cursors.get(s).unwrap_or(&0);
                        out.extend(
                            self.catch_up(&seen_by, s, after, window).into_iter().map(|f| (device.to_string(), f)),
                        );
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
                        if d != device
                            && c.scopes.contains(&o.scope)
                            && !outside_window(&o, c.window)
                            && !self.unseen(&c.account).contains(&o.id)
                        {
                            let seq = o.seq.unwrap_or(0);
                            out.push((d.clone(), Frame::Ops { scope: o.scope.clone(), ops: vec![o.clone()], to: seq }));
                        }
                    }
                }
            }
            Frame::Pull { scope, after } => {
                if let Some(c) = self.conns.get(device).filter(|c| c.scopes.contains(&scope)) {
                    let window = c.window;
                    let account = c.account.clone();
                    out.extend(
                        self.catch_up(&account, &scope, after, window).into_iter().map(|f| (device.to_string(), f)),
                    );
                }
            }
            Frame::Ping { .. } => out.push((device.into(), Frame::Pong { server_time: now })),
            _ => {}
        }
        out
    }
}

#[cfg(test)]
mod tests;
