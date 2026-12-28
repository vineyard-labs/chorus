//! Op envelope and catalogue (DATA_MODEL.md §2–3).
//!
//! The catalogue is data: each op kind maps to an entity and an action, and field-setting kinds
//! list the fields they may touch. Server and clients project with the same table, so a field a
//! client may not set can never reach storage.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::hlc::Hlc;
use crate::id::is_valid_id;
use crate::time::TimeSource;

/// Current payload schema version produced by this core for every kind.
pub const CURRENT_V: u32 = 1;
/// Maximum serialized payload size accepted (bytes). Message text limits are enforced separately.
pub const MAX_PAYLOAD_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Op {
    pub id: String,
    pub kind: String,
    #[serde(default = "one")]
    pub v: u32,
    pub scope: String,
    #[serde(default)]
    pub entity_id: Option<String>,
    pub hlc: Hlc,
    pub device_at: i64,
    #[serde(default)]
    pub tz_offset_min: i32,
    #[serde(default)]
    pub mono: Option<i64>,
    #[serde(default)]
    pub boot_id: Option<String>,
    #[serde(default)]
    pub time_source: TimeSource,
    #[serde(default)]
    pub seen_seq: i64,
    #[serde(default)]
    pub member_id: Option<String>,
    #[serde(default)]
    pub payload: Value,

    // Assigned by the server. Clients never send them; the server ignores them if they do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at: Option<i64>,

    /// The ids of the ops written together with this one as one unit, this one's included, in the
    /// order they were made (SYNC §6.5): they ride in one push batch and the server takes all of
    /// them or none. Empty for an op on its own. The writing device's: the server never stores it
    /// and never sends it on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unit: Vec<String>,
}

fn one() -> u32 {
    1
}

impl Op {
    /// Best known human time: corrected if the server has seen it, device time otherwise.
    pub fn time(&self) -> i64 {
        self.occurred_at.unwrap_or(self.device_at)
    }

    pub fn payload_obj(&self) -> Option<&Map<String, Value>> {
        self.payload.as_object()
    }

    pub fn entity(&self) -> Option<&str> {
        self.entity_id.as_deref()
    }
}

/// Whether two copies of an op are the same copy to every reader (D-488 phase 2C): every envelope
/// field and server stamp, and the payload compared by representation ([`same_value`]). The derived
/// `==` follows `serde_json`, which calls `0.0` and `-0.0` equal, so a server copy that differs from
/// the held one only there would be taken for it. A copy the server replaces under the same id and
/// stamps (an awaiting copy's canonical record, a purge) is a new copy here.
pub fn same_copy(a: &Op, b: &Op) -> bool {
    // destructured, so a new envelope field cannot be left out of the comparison
    let Op {
        id,
        kind,
        v,
        scope,
        entity_id,
        hlc,
        device_at,
        tz_offset_min,
        mono,
        boot_id,
        time_source,
        seen_seq,
        member_id,
        payload,
        seq,
        account_id,
        device_id,
        occurred_at,
        received_at,
        unit,
    } = a;
    *seq == b.seq
        && *occurred_at == b.occurred_at
        && *received_at == b.received_at
        && *account_id == b.account_id
        && *device_id == b.device_id
        && *id == b.id
        && *kind == b.kind
        && *v == b.v
        && *scope == b.scope
        && *entity_id == b.entity_id
        && *hlc == b.hlc
        && *device_at == b.device_at
        && *tz_offset_min == b.tz_offset_min
        && *mono == b.mono
        && *boot_id == b.boot_id
        && *time_source == b.time_source
        && *seen_seq == b.seen_seq
        && *member_id == b.member_id
        && *unit == b.unit
        && same_value(payload, &b.payload)
}

/// JSON equality by representation, as the record-auth canonical bytes see it: an integer is never
/// a float (`1` is not `1.0`), floats compare by their binary64 bits (`-0.0` is not `0.0`), object
/// members in any order, unknown keys included.
pub fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            match (x.as_f64().filter(|_| x.is_f64()), y.as_f64().filter(|_| y.is_f64())) {
                (Some(x), Some(y)) => x.to_bits() == y.to_bits(),
                (None, None) => x == y,
                _ => false,
            }
        }
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_value(x, y)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, x)| y.get(k).is_some_and(|y| same_value(x, y)))
        }
        _ => a == b,
    }
}

/// Whether `op` creates the entity it names (`Create` | `Append`, DATA_MODEL §3): the op a
/// dependent op waits for, and the one whose own id must never read as a dependency of itself
/// (ACCESS §3.1, D-443 one answer to "does this op make an entity").
pub fn creates(op: &Op) -> bool {
    creates_kind(&op.kind)
}

/// [`creates`] for a kind from [`CATALOGUE`], for callers that classify a kind rather than an op
/// (e.g. the purge sweep filtering the catalogue). The one place the `Create | Append` rule lives.
pub fn creates_kind(kind: &str) -> bool {
    spec(kind).is_some_and(|s| matches!(s.action, Action::Create | Action::Append))
}

/// Whether `op` may bring its entity into being for **client send ordering** (SYNC §6.5, D-443):
/// a create or append ([`creates`]), or a `set` on a table whose only writes are upserts
/// ([`set_upserts`]) — a draft, a bucket, a front: the first `set` is what makes the row, so a
/// dependent op naming it must wait like it waits for a create.
///
/// One helper, so the send rule and `creates` can never disagree about what a dependent must wait
/// for. The server's same-batch hold uses [`creates`] alone (D1/D-443): a `set` on an existing row
/// — a channel rename held for its avatar — must never hold its siblings back.
pub fn creates_for_send(op: &Op) -> bool {
    creates(op) || spec(&op.kind).is_some_and(|s| s.action == Action::Set && set_upserts(s.table))
}

fn nonempty_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// Which message an op acts on, matching its projector (D3 r7 Group A, D3 r8 Opus 7 / Hydrogen 7.1).
///
/// Validation, permission checks, foreign-space checks, related-write aside checks, and sync
/// visibility all call this so they can never disagree about which message an op touches:
/// - Entity-keyed message ops (`message.*`, `handover.ack`, `checklist.set`): `op.entity()`
///   unconditionally, matching the projector (`model.rs`) without falling back to `payload.message_id`.
/// - Reactions (`reaction.add`, `reaction.remove`): `payload.target_id` (the reaction set's key),
///   unless `target_type == "post"`, falling back to `payload.message_id` then non-empty `entity`.
/// - Read marks (`read.mark`, `read.set`): `payload.message_id` only, matching `model::read_mark_of`.
/// - Polls (`poll.vote`, `poll.nudge`): non-empty `entity` (may name a message or a post).
pub fn message_subject(op: &Op) -> Option<&str> {
    let k = op.kind.as_str();
    if k.starts_with("message.") || k.starts_with("handover.") || k.starts_with("checklist.") {
        op.entity()
    } else if k.starts_with("reaction.") {
        if nonempty_str(&op.payload, "target_type") == Some("post") {
            None
        } else {
            nonempty_str(&op.payload, "target_id")
                .or_else(|| nonempty_str(&op.payload, "message_id"))
                .or_else(|| op.entity().filter(|s| !s.is_empty()))
        }
    } else if k.starts_with("read.") {
        nonempty_str(&op.payload, "message_id")
    } else if matches!(k, "poll.vote" | "poll.nudge") {
        op.entity().filter(|s| !s.is_empty())
    } else {
        None
    }
}

/// Reason a non-preserved write's payload subject conflicts with its projected entity, if any
/// (D3 r7 Group A). Refused by `validate_new` and for non-preserved restore-window writes so no
/// new op can name one message in `entity_id` and another in `payload.message_id` / `target_id`
/// / `post_id`.
pub fn subject_mismatch(op: &Op) -> Option<&'static str> {
    let differs = |key: &str| op.payload.get(key).is_some_and(|v| !v.is_null() && v.as_str() != op.entity());
    match op.kind.as_str() {
        "message.send" | "message.forward" | "message.edit" | "message.delete" | "message.restore" | "message.pin"
        | "message.unpin" | "message.poll_close" | "message.poll_tally" | "handover.ack" | "checklist.set" => {
            if differs("message_id") {
                Some("message_id must be the op's entity, the message it changes")
            } else if differs("target_id") {
                Some("target_id must be the op's entity, the message it changes")
            } else {
                None
            }
        }
        "post.create"
        | "post.edit"
        | "post.delete"
        | "post.restore"
        | "post.set_visibility"
        | "post.poll_close"
        | "post.poll_tally" => {
            if differs("post_id") {
                Some("post_id must be the op's entity, the post it changes")
            } else if differs("message_id") {
                Some("message_id must be the op's entity, the post it changes")
            } else if differs("target_id") {
                Some("target_id must be the op's entity, the post it changes")
            } else {
                None
            }
        }
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scope {
    Server,
    Account(String),
    Space(String),
}

impl Scope {
    pub fn parse(s: &str) -> Option<Scope> {
        if s == "server" {
            return Some(Scope::Server);
        }
        let (kind, id) = s.split_once(':')?;
        if !is_valid_id(id) {
            return None;
        }
        match kind {
            "account" => Some(Scope::Account(id.to_string())),
            "space" => Some(Scope::Space(id.to_string())),
            _ => None,
        }
    }
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Scope::Server => f.write_str("server"),
            Scope::Account(id) => write!(f, "account:{id}"),
            Scope::Space(id) => write!(f, "space:{id}"),
        }
    }
}

/// Which kind of scope an entity lives in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeKind {
    Server,
    Account,
    Space,
}

/// Merge strategy (DATA_MODEL.md §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Create a row; payload is its initial fields (LWW-F from then on).
    Create,
    /// Set some fields (LWW-F).
    Set,
    /// Set `deleted_at` = op time (LWW-F).
    Delete,
    /// Clear `deleted_at` (LWW-F).
    Restore,
    Archive,
    Unarchive,
    /// LWW element set: add / remove the element named by the payload key fields.
    SetAdd,
    SetRemove,
    /// Append-only: a new row keyed by the op id (messages, posts, attachments…).
    Append,
    /// A new revision of an appended row.
    Revise,
    /// Front timeline ops.
    Front,
    /// Independent front configuration and presence (D-080).
    NamedFront,
    /// Kind-specific logic (read marks, reviews, pins, drafts, prefs…).
    Special,
    /// Server-only administrative ops.
    Admin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KindSpec {
    pub v: u32,
    pub kind: &'static str,
    /// Table the op affects (DATA_MODEL.md §4).
    pub table: &'static str,
    pub scope: ScopeKind,
    pub action: Action,
    /// Fields a create/set may carry. Empty for actions that don't carry fields.
    pub fields: &'static [&'static str],
    /// Subset of `fields` accepted only on create.
    pub create_only: &'static [&'static str],
}

const MEMBER_FIELDS: &[&str] = &[
    "name",
    "display_name",
    "pronouns",
    "description",
    "description_entities",
    "color",
    "avatar_blob",
    "banner_blob",
    "birthday",
    "sigils",
    "proxy_tags",
    "pinned_post_id",
    "sort_key",
    "is_locked",
    "visibility",
    "field_visibility",
    "notify_policy",
    "short_id",
    "pk_id",
    "is_self",
    "handles",
];
const SYSTEM_FIELDS: &[&str] =
    &["name", "tag", "description", "description_entities", "color", "timezone", "terminology"];
const ACCOUNT_FIELDS: &[&str] = &["display_name", "handle", "avatar_blob", "settings"];
const GROUP_FIELDS: &[&str] = &[
    "kind",
    "parent_id",
    "name",
    "description",
    "description_entities",
    "color",
    "icon",
    "avatar_blob",
    "can_front",
    "sort_key",
    "visibility",
];
const STATE_FIELDS: &[&str] = &["name", "description", "color", "icon", "sort_key"];
const FIELD_DEF_FIELDS: &[&str] = &["name", "type", "options", "default_visibility", "sort_key"];
const SPACE_FIELDS: &[&str] = &["kind", "name", "icon", "color", "description", "settings"];
const CHANNEL_FIELDS: &[&str] = &[
    "space_id",
    "kind",
    "category",
    "name",
    "topic",
    "avatar_blob",
    "icon",
    "color",
    "parent_message_id",
    "member_ids",
    "settings",
    "sort_key",
    // D-132: the channel's role, set when it is made (create-only)
    "special",
];
/// A channel's role (D-132): one of each, server-made, in an internal space only.
pub const SPECIALS: &[&str] = &["handover", "notes"];
const CHANNEL_CREATE_ONLY: &[&str] = &["space_id", "kind", "parent_message_id", "special"];
const V2_RELTYPE_FIELDS: &[&str] = &[
    "arity",
    "directional",
    "reciprocal",
    "transitive",
    "exclusive",
    "priority",
    "ends",
    "template",
    "see",
    "act",
    "side",
    "shown",
    "listed",
    "posts",
    "see_messages",
    "inseparable",
    "one_shown",
    "present",
];
const RELTYPE_FIELDS: &[&str] = &["name", "inverse_name", "is_symmetric", "color", "icon"];
const V2_REL_FIELDS: &[&str] = &[
    "ends",
    "since_at",
    "until_at",
    "certain",
    "priority",
    "condition",
    "supersedes",
    "form",
    "type_id",
    "note",
    "to_label",
    "visibility",
    "migration_source",
    "see",
    "act",
    "side",
    "shown",
    "listed",
    "posts",
    "see_messages",
    "inseparable",
    "one_shown",
    "present",
];
const REL_FIELDS: &[&str] = &["from_member_id", "to_kind", "to_id", "to_label", "type_id", "note", "visibility"];
const LIST_FIELDS: &[&str] = &["name", "description", "visibility"];
const FEED_FIELDS: &[&str] = &["name", "description", "query", "query_ast", "visibility"];
const BUCKET_FIELDS: &[&str] = &["name", "icon", "color", "sort_key", "ceiling"];
const STAGE_FIELDS: &[&str] = &["name", "definition"];
const DRAFT_FIELDS: &[&str] = &["context", "authors", "text", "entities"];
const EMOJI_FIELDS: &[&str] = &["name", "aliases", "category", "blob_hash", "is_animated"];
const ATTACHMENT_SET_FIELDS: &[&str] = &["alt_text", "is_spoiler"];
const POST_SET_FIELDS: &[&str] = &["visibility"];

macro_rules! k {
    ($kind:literal, $table:literal, $scope:ident, $action:ident) => {
        KindSpec {
            v: 1,
            kind: $kind,
            table: $table,
            scope: ScopeKind::$scope,
            action: Action::$action,
            fields: &[],
            create_only: &[],
        }
    };
    ($kind:literal, $table:literal, $scope:ident, $action:ident, $fields:expr) => {
        KindSpec {
            v: 1,
            kind: $kind,
            table: $table,
            scope: ScopeKind::$scope,
            action: Action::$action,
            fields: $fields,
            create_only: &[],
        }
    };
    ($kind:literal, $table:literal, $scope:ident, $action:ident, $fields:expr, $co:expr) => {
        KindSpec {
            v: 1,
            kind: $kind,
            table: $table,
            scope: ScopeKind::$scope,
            action: Action::$action,
            fields: $fields,
            create_only: $co,
        }
    };
}

pub static CATALOGUE: &[KindSpec] = &[
    k!("account.set", "account", Account, Set, ACCOUNT_FIELDS),
    KindSpec { v: 2, ..k!("system.set", "system", Account, Set, SYSTEM_FIELDS) },
    k!("member.create", "member", Account, Create, MEMBER_FIELDS, &["is_self"]),
    k!("member.set", "member", Account, Set, MEMBER_FIELDS, &["is_self"]),
    k!("member.archive", "member", Account, Archive),
    k!("member.unarchive", "member", Account, Unarchive),
    k!("member.delete", "member", Account, Delete),
    k!("member.restore", "member", Account, Restore),
    k!("group.create", "member_group", Account, Create, GROUP_FIELDS),
    k!("group.set", "member_group", Account, Set, GROUP_FIELDS),
    k!("group.delete", "member_group", Account, Delete),
    k!("group.restore", "member_group", Account, Restore),
    k!("group.add_member", "group_membership", Account, SetAdd),
    k!("group.remove_member", "group_membership", Account, SetRemove),
    k!("state.create", "custom_state", Account, Create, STATE_FIELDS),
    k!("state.set", "custom_state", Account, Set, STATE_FIELDS),
    k!("state.delete", "custom_state", Account, Delete),
    k!("state.restore", "custom_state", Account, Restore),
    k!("field.define", "field_def", Account, Create, FIELD_DEF_FIELDS, &["type"]),
    k!("field.set_def", "field_def", Account, Set, FIELD_DEF_FIELDS, &["type"]),
    k!("field.delete_def", "field_def", Account, Delete),
    k!("field.set_value", "field_value", Account, Special),
    k!("front.switch", "switch", Account, Front),
    k!("front.add", "switch", Account, Front),
    k!("front.remove", "switch", Account, Front),
    k!("front.update", "switch", Account, Front),
    k!("front.retract", "switch", Account, Front),
    k!("front.unretract", "switch", Account, Front),
    k!("front.amend", "switch", Account, Front),
    // IDENTITY §3.1 (D-536): event versions are dispatched from the payload ([`event_version`]).
    // v2 = I2's held resolutions (`held:` review ids); v1 stays D-037's review cards.
    KindSpec { v: 2, ..k!("front.review_resolve", "front_review", Account, Special) },
    k!("front.define", "named_front", Account, NamedFront),
    k!("front.layer", "front_layer", Account, NamedFront),
    // v2 = I2's `history_only` replacement carrying `replaces`, frozen at step 2; I6 takes v3, which
    // this core stores opaque (D-536, IDENTITY §3.1).
    KindSpec { v: 2, ..k!("front.change", "named_front", Account, NamedFront) },
    k!("space.create", "space", Space, Create, SPACE_FIELDS, &["kind"]),
    k!("space.set", "space", Space, Set, SPACE_FIELDS, &["kind"]),
    k!("space.delete", "space", Space, Delete),
    k!("space.restore", "space", Space, Restore),
    k!("space.join", "space_member", Space, SetAdd),
    k!("space.leave", "space_member", Space, SetRemove),
    k!("space.set_role", "space_member", Space, Special),
    k!("space.set_roles", "space", Space, Special),
    // D-133: space-wide overrides (admins), and what each account shares in the space (its own)
    k!("space.set_permission", "space_permission", Space, Special),
    k!("space.set_sharing", "space_sharing", Space, Special),
    k!("channel.create", "channel", Space, Create, CHANNEL_FIELDS, CHANNEL_CREATE_ONLY),
    k!("channel.set", "channel", Space, Set, CHANNEL_FIELDS, CHANNEL_CREATE_ONLY),
    k!("channel.archive", "channel", Space, Archive),
    k!("channel.unarchive", "channel", Space, Unarchive),
    k!("channel.delete", "channel", Space, Delete),
    k!("channel.restore", "channel", Space, Restore),
    k!("channel.set_permission", "channel_permission", Space, Special),
    k!("message.send", "message", Space, Append),
    k!("message.forward", "message", Space, Append),
    k!("message.edit", "message", Space, Revise),
    k!("message.delete", "message", Space, Delete),
    k!("message.restore", "message", Space, Restore),
    k!("message.pin", "message", Space, Special),
    k!("message.unpin", "message", Space, Special),
    // D-132: a member took a handover / ticked an item of its checklist; entity = the message
    k!("handover.ack", "handover_ack", Space, Special),
    k!("checklist.set", "checklist_item_state", Space, Special),
    k!("reaction.add", "reaction", Space, SetAdd),
    k!("reaction.remove", "reaction", Space, SetRemove),
    k!("read.mark", "read_state", Space, Special),
    k!("read.set", "read_state", Space, Special),
    k!("attachment.create", "attachment", Space, Append),
    k!("attachment.set", "attachment", Space, Set, ATTACHMENT_SET_FIELDS),
    k!("post.create", "post", Account, Append),
    k!("post.edit", "post", Account, Revise),
    k!("post.delete", "post", Account, Delete),
    k!("post.restore", "post", Account, Restore),
    k!("post.set_visibility", "post", Account, Set, POST_SET_FIELDS),
    k!("post.react", "reaction", Account, SetAdd),
    k!("post.unreact", "reaction", Account, SetRemove),
    k!("post.attachment", "attachment", Account, Append),
    k!("draft.set", "draft", Account, Set, DRAFT_FIELDS),
    k!("draft.delete", "draft", Account, Delete),
    k!("highlight.add", "highlight", Account, SetAdd),
    k!("highlight.remove", "highlight", Account, SetRemove),
    k!("highlight.reorder", "highlight", Account, Special),
    // polls (D-081, D-086): a vote is private to the voter's account; tallies are server-derived
    k!("poll.vote", "poll_vote", Account, Special),
    k!("message.poll_tally", "poll_tally", Space, Special),
    k!("post.poll_tally", "poll_tally", Account, Special),
    // D-136: the parent's author closes a poll early, in the parent's scope; there is no reopen
    k!("message.poll_close", "poll_close", Space, Special),
    k!("post.poll_close", "poll_close", Account, Special),
    // D-136: our own members reminded to vote, private to the account like a vote
    k!("poll.nudge", "poll_nudge", Account, Special),
    KindSpec { v: 2, ..k!("reltype.set", "relationship_type", Account, Set, RELTYPE_FIELDS) },
    k!("reltype.delete", "relationship_type", Account, Delete),
    KindSpec { v: 3, ..k!("relationship.set", "relationship", Account, Set, REL_FIELDS) },
    k!("relationship.delete", "relationship", Account, Delete),
    // IDENTITY §3.2 (I3a, D-520): a remap is made once, immutable like a message (a second create
    // for its id is refused at ingest); changing it is a reversal plus a new remap. The reversal is
    // LWW by canonical (HLC, id) on the remap row, keyed by the op's entity.
    // Append kinds carry no allowlist here (the seal tables read one as leaf paths, and `entries`
    // is a list); `lineage::create_problem` refuses a key outside `CREATE_FIELDS` instead.
    // v2 (D-548) carries a `plan` the server unpacks; the version is what the payload is
    // ([`event_version`]), so a v1 remap stays v1.
    KindSpec { v: 2, ..k!("remap.create", "remap", Account, Append) },
    k!("remap.reverse", "remap", Account, Special),
    // D-548: the server's record of one unpacked part of a plan; server-only (ingest refuses it from
    // a device) and never projected: the log is where it lives.
    k!("remap.unpacked", "remap_unpacked", Account, Special),
    k!("list.set", "member_list", Account, Set, LIST_FIELDS),
    k!("list.delete", "member_list", Account, Delete),
    k!("list.add", "member_list_item", Account, SetAdd),
    k!("list.remove", "member_list_item", Account, SetRemove),
    k!("feed.set", "feed", Account, Set, FEED_FIELDS),
    k!("feed.delete", "feed", Account, Delete),
    k!("bucket.set", "bucket", Account, Set, BUCKET_FIELDS),
    k!("bucket.delete", "bucket", Account, Delete),
    k!("bucket.assign", "bucket_assignment", Account, SetAdd),
    k!("bucket.unassign", "bucket_assignment", Account, SetRemove),
    k!("follow.request", "follow", Account, Special),
    k!("follow.accept", "follow", Account, Special),
    k!("follow.set_ceiling", "follow", Account, Special),
    k!("follow.set_prefs", "follow", Account, Special),
    k!("follow.end", "follow", Account, Special),
    k!("stage.save", "stage", Account, Set, STAGE_FIELDS),
    k!("stage.delete", "stage", Account, Delete),
    k!("pref.set", "pref", Account, Special),
    // ENCRYPTION §4.8 (E2a): stage 1's key records, keyed by their payload and checked from plain
    // fields only (`keys::records`); projected by the server, stored unprojected by clients until E2b
    k!("key.root", "key_root", Account, Special),
    k!("key.wrap", "key_wrap", Account, Special),
    k!("key.device", "key_device", Account, Special),
    k!("key.recovery", "key_recovery", Account, Special),
    k!("emoji.create", "custom_emoji", Server, Create, EMOJI_FIELDS),
    k!("emoji.set", "custom_emoji", Server, Set, EMOJI_FIELDS),
    k!("emoji.delete", "custom_emoji", Server, Delete),
    k!("emoji.restore", "custom_emoji", Server, Restore),
];

/// Tables with no create op (drafts, buckets, stages, feeds…): their `.set` is an upsert, so the
/// first set makes the row exist.
pub fn set_upserts(table: &str) -> bool {
    !CATALOGUE.iter().any(|k| k.table == table && matches!(k.action, Action::Create | Action::Append))
}

impl KindSpec {
    pub fn fields_at(&self, version: u32) -> &'static [&'static str] {
        match (self.kind, version) {
            ("system.set", 2) => &["time_rules"],
            ("reltype.set", 2) => V2_RELTYPE_FIELDS,
            ("relationship.set", 2 | 3) => V2_REL_FIELDS,
            _ => self.fields,
        }
    }
}

/// I6's `front.change` fields (IDENTITY §3.2 `front.change` v3): any of them, at the top level or
/// on an entry, makes the change v3.
const FRONT_V3_FIELDS: &[&str] = &["layer_ids", "blend_id", "annotation", "break_locks", "break_stuck"];

/// The payload version of an **event** op (D-536, IDENTITY §3.1), dispatched explicitly from what
/// the payload is, never from a field diff: `front.change` is v3 with any I6 field, v2 when it
/// carries `replaces` (I2's replacement), else v1; `front.review_resolve` is v2 for a `held:` review
/// id, else v1 (a D-037 card); `remap.create` is v2 when it carries a `plan` (D-548), else v1.
/// `None` for every other kind. Validation then refuses an op whose `v` disagrees
/// (`validate_new`), and the front fold never folds one ([`crate::front_history`]), so a v1 op
/// cannot smuggle v2 content past an old core and an ordinary switch is never stamped v2.
pub fn event_version(kind: &str, payload: &Value) -> Option<u32> {
    match kind {
        "remap.create" => Some(if payload.get("plan").is_some() { 2 } else { 1 }),
        "front.change" => {
            let v3 = |o: &Value| o.as_object().is_some_and(|m| FRONT_V3_FIELDS.iter().any(|k| m.contains_key(*k)));
            let resume_layer = payload["action"] == "resume" && payload.get("layer_id").is_some();
            let entries = payload.get("entries").and_then(Value::as_array).into_iter().flatten();
            if v3(payload) || resume_layer || payload.get("entry").is_some_and(v3) || entries.into_iter().any(v3) {
                Some(3)
            } else if payload.get("replaces").is_some() {
                Some(2)
            } else {
                Some(1)
            }
        }
        "front.review_resolve" => {
            Some(if payload["review_id"].as_str().is_some_and(crate::identity::held::is_item) { 2 } else { 1 })
        }
        _ => None,
    }
}

/// The version an event op should carry, when its `v` (one this core knows) says otherwise.
fn mislabelled(op: &Op) -> Option<u32> {
    let known = spec(&op.kind).is_some_and(|s| op.v <= s.v);
    event_version(&op.kind, &op.payload).filter(|v| known && *v != op.v)
}

/// The `v` a device stamps on a new op. Events take [`event_version`]; a local sparse patch uses
/// v2 only when it carries a field v1 cannot express, and v3 for `relationship.set` carrying a
/// D-537 `"inherit"` override-reset token.
pub fn patch_version(kind: &str, payload: &Value) -> u32 {
    if let Some(v) = event_version(kind, payload) {
        return v;
    }
    if let Some(s) = spec(kind)
        && s.v >= 2
        && payload.as_object().is_some_and(|p| p.keys().any(|k| !s.fields.contains(&k.as_str())))
    {
        if kind == "relationship.set" && crate::identity::payload_has_inherit(payload) { 3 } else { 2 }
    } else {
        CURRENT_V
    }
}

pub fn spec(kind: &str) -> Option<&'static KindSpec> {
    CATALOGUE.iter().find(|k| k.kind == kind)
}

/// The row an op writes into, for the rule that an entity lives in the scope it was made in
/// (SYNC.md §3, D-443). Element sets keyed by the entity id belong to their parent row (a bucket's
/// assignments are the bucket's); sets keyed by the payload alone (reactions, highlights) have no
/// such row. `follow.set_prefs` (D-066) returns `None` here because it lives in the *follower's*
/// scope rather than the target's (checked via [`follow_prefs_scope_ok`]); `poll.vote` and
/// `poll.nudge` (D-086) return `None` because they live in the voter's own scope. Derived poll
/// tallies (`message.poll_tally`, `post.poll_tally`) always live in their parent's own scope.
pub fn home_table(spec: &KindSpec) -> Option<&'static str> {
    use Action::*;
    match spec.action {
        Create | Set | Delete | Restore | Archive | Unarchive | Append | Revise => Some(spec.table),
        SetAdd | SetRemove => match spec.table {
            "group_membership" => Some("member_group"),
            "member_list_item" => Some("member_list"),
            "bucket_assignment" => Some("bucket"),
            "space_member" => Some("space"),
            _ => None,
        },
        // a follower's prefs are the one op on a follow kept in the follower's scope (D-066,
        // checked by `follow_prefs_scope_ok`); poll votes and nudges live in the voter's own scope
        // (D-086). Derived tallies always live in the parent message/post's scope.
        Special => match spec.kind {
            "follow.request" | "follow.accept" | "follow.set_ceiling" | "follow.end" => Some("follow"),
            "message.pin" | "message.unpin" | "handover.ack" | "checklist.set" | "message.poll_close"
            | "message.poll_tally" => Some("message"),
            "post.poll_close" | "post.poll_tally" => Some("post"),
            "space.set_role" | "space.set_roles" | "space.set_permission" | "space.set_sharing" => Some("space"),
            "channel.set_permission" => Some("channel"),
            // a reversal changes the remap row its own account made (IDENTITY §3.2)
            "remap.reverse" => Some("remap"),
            // ENCRYPTION §4.8: a key record's row is keyed by its payload (an epoch, `kid|to`, a
            // device, a rid), not by an entity made in some scope, and lives only in the owning
            // account's own scope, which `keys::records::author` checks: no entity row to compare.
            "key.root" | "key.wrap" | "key.device" | "key.recovery" => None,
            _ => None,
        },
        Front | NamedFront | Admin => None, // fronts.rs: only in the owning account's scope
    }
}

/// Whether a `follow.set_prefs` op's scope matches the follow's own follower account (D-066,
/// D-443). Both the server (`ingest::foreign_scope`) and the reference evaluator
/// (`gates::check_foreign_scope`) call this one helper so a forged replay in another account's
/// scope cannot overwrite someone else's follow preferences.
pub fn follow_prefs_scope_ok(scope: &str, follower_account: &str) -> bool {
    !follower_account.is_empty() && scope.strip_prefix("account:") == Some(follower_account)
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OpError {
    #[error("invalid id: {0}")]
    BadId(String),
    #[error("invalid scope: {0}")]
    BadScope(String),
    #[error("op kind {kind} does not belong in scope {scope}")]
    WrongScope { kind: String, scope: String },
    #[error("missing entity_id")]
    MissingEntity,
    #[error("payload must be a JSON object")]
    PayloadNotObject,
    #[error("payload too large")]
    PayloadTooLarge,
    #[error("field {0} is not settable by {1}")]
    FieldNotAllowed(String, String),
    #[error("field {0} can only be set when creating")]
    CreateOnly(String),
    #[error("admin ops cannot be sent by clients")]
    AdminOnly,
    #[error("invalid payload: {0}")]
    BadPayload(String),
    /// A unit too heavy to send in one push (`sync::UNIT_MAX_BYTES`): the text is a sentence the
    /// person reads as it is.
    #[error("{}", crate::sync::UNIT_TOO_LARGE_TEXT)]
    UnitTooLarge,
}

impl OpError {
    /// API error code (API.md §1).
    pub fn code(&self) -> &'static str {
        match self {
            OpError::PayloadTooLarge | OpError::UnitTooLarge => "too_large",
            OpError::AdminOnly => "forbidden",
            _ => "bad_request",
        }
    }
}

/// Outcome of envelope validation.
#[derive(Debug, PartialEq)]
pub enum Known {
    /// A kind this core understands, at a version it can project.
    Yes(&'static KindSpec),
    /// Unknown kind or newer payload version: store and forward, don't project (DATA_MODEL.md §2).
    Opaque,
}

/// The structural payload fields a purged op's tombstone KEEPS (D-457, D-463): where the content
/// was and who could see it, never what it said. A projection rebuild keeps the channel and thread
/// structure that depends on them, and the aside check can still evaluate an erased ancestor. One
/// list, shared with the server's data registry (`data_locations::TOMBSTONE_KEYS`), so core and
/// server agree on what a tombstone is (D-443).
pub const TOMBSTONE_KEYS: &[&str] =
    &["channel_id", "reply_to", "visibility", "thread_id", "parent_message_id", "space_id"];

/// The structural payload field a purged `pref.set` tombstone keeps (D-546): the preference name
/// only, never its value, and never kept on any other op kind (such as `key.*`).
pub const PREF_TOMBSTONE_KEY: &str = "key";

/// The payload keys a reply or forward reference may come in as — one list for the projector and
/// every access reader (1a review r4). The stored reference is folded from `reply_to` (and
/// `forward_of_id`), while `reply_to_id` is the managed SQL column (`model::MANAGED_FIELDS`): the
/// fold drops it and no reader may treat it as a reference, or an ignored field would change an
/// access answer (a hidden target refused, an unarrived id accepted, and nothing stored either way).
pub const REFERENCE_KEYS: [&str; 2] = ["reply_to", "forward_of_id"];

/// A payload the server admin erased (DATA_MODEL.md §2): any JSON object carrying the marker is a
/// tombstone, whatever structural fields [`TOMBSTONE_KEYS`] it also keeps. This is the one core-side
/// answer, and the server's `data_locations::is_purged_sql` asks the same question in SQL (D-443);
/// an exact payload comparison would stop recognising a tombstone once the structure came back.
pub fn is_purged(payload: &serde_json::Value) -> bool {
    payload.as_object().is_some_and(|m| m.get("purged") == Some(&serde_json::Value::Bool(true)))
}

/// The exact payload written for a D-262 held erase (IDENTITY §8.7, I2a2c E1):
/// `{"purged": true, "held_erase": true}`. One choke point with [`is_held_erased`] (D-443).
pub fn held_erased_payload() -> serde_json::Value {
    serde_json::json!({"purged": true, "held_erase": true})
}

/// Whether `payload` is a D-262 held-erase tombstone (`{"purged": true, "held_erase": true}`, E1):
/// the one choke point (D-443). Unmarked CLI purge tombstones (`{"purged": true, ...}`, D-463) and
/// any payload with other fields answer `false`.
pub fn is_held_erased(payload: &serde_json::Value) -> bool {
    payload.as_object().is_some_and(|m| {
        m.len() == 2
            && m.get("purged") == Some(&serde_json::Value::Bool(true))
            && m.get("held_erase") == Some(&serde_json::Value::Bool(true))
    })
}

/// Structural validation every op passes before permission checks.
pub fn validate(op: &Op) -> Result<Known, OpError> {
    // A former core accepted v2 as opaque. Never materialize a malformed
    // preserved patch, or fail the entire restore when the log contains one.
    match validate_inner(op) {
        Err(OpError::BadPayload(_) | OpError::FieldNotAllowed(_, _) | OpError::PayloadNotObject)
            if (op.kind == "reltype.set" && op.v == 2)
                || (op.kind == "relationship.set" && matches!(op.v, 2 | 3))
                || (op.kind == "system.set" && op.v == 2) =>
        {
            Ok(Known::Opaque)
        }
        result => result,
    }
}

/// [`validate`] for an op pushed back in a restore window, which may be older than today's value rules
/// and may be a tombstone: the marker of a change deleted for good only where an erase reaches
/// ([`crate::identity::held::erase_reaches`], D-553). No server ever stored one anywhere else.
pub fn validate_restored(op: &Op) -> Result<Known, OpError> {
    if is_held_erased(&op.payload) && !crate::identity::held::erase_reaches(op, None) {
        return Err(OpError::BadPayload(format!("a {} can't have been deleted for good", op.kind)));
    }
    validate(op)
}

fn validate_inner(op: &Op) -> Result<Known, OpError> {
    if !is_valid_id(&op.id) {
        return Err(OpError::BadId(op.id.clone()));
    }
    unit_shape(op)?;
    let scope = Scope::parse(&op.scope).ok_or_else(|| OpError::BadScope(op.scope.clone()))?;
    if let Some(e) = &op.entity_id
        && !is_valid_id(e)
    {
        return Err(OpError::BadId(e.clone()));
    }
    if let Some(m) = &op.member_id
        && !is_valid_id(m)
    {
        return Err(OpError::BadId(m.clone()));
    }
    if !(op.payload.is_object() || op.payload.is_null()) {
        return Err(OpError::PayloadNotObject);
    }
    if serde_json::to_vec(&op.payload).map(|v| v.len()).unwrap_or(usize::MAX) > MAX_PAYLOAD_BYTES {
        return Err(OpError::PayloadTooLarge);
    }
    if op.kind.starts_with("admin.") {
        return Err(OpError::AdminOnly);
    }
    // erased by the server admin (`chorus-server purge`, D-053): kept for its id, never projected
    if is_purged(&op.payload) {
        return Ok(Known::Opaque);
    }
    let Some(spec) = spec(&op.kind) else { return Ok(Known::Opaque) };
    // D-536: an event whose `v` is not what its payload is (a v1 op smuggling v2 content, a v2 label
    // on a D-037 card) is never projected; a new write of one is refused by `validate_new`
    if op.v > spec.v || mislabelled(op).is_some() {
        return Ok(Known::Opaque);
    }
    let scope_ok = matches!(
        (spec.scope, &scope),
        (ScopeKind::Server, Scope::Server)
            | (ScopeKind::Account, Scope::Account(_))
            | (ScopeKind::Space, Scope::Space(_))
    );
    if !scope_ok {
        return Err(OpError::WrongScope { kind: op.kind.clone(), scope: op.scope.clone() });
    }
    // Every op names the object it touches, except a few whose key lives in the payload.
    let entity_in_payload = matches!(spec.action, Action::SetAdd | Action::SetRemove | Action::Special)
        || matches!(op.kind.as_str(), "front.retract" | "front.unretract" | "front.amend" | "front.layer");
    if op.entity_id.is_none() && !entity_in_payload {
        return Err(OpError::MissingEntity);
    }
    if matches!(spec.action, Action::Create | Action::Set) {
        let obj = op.payload_obj().ok_or(OpError::PayloadNotObject)?;
        for key in obj.keys() {
            let fields = spec.fields_at(op.v);
            if !fields.contains(&key.as_str()) {
                return Err(OpError::FieldNotAllowed(key.clone(), op.kind.clone()));
            }
            if spec.action == Action::Set && spec.create_only.contains(&key.as_str()) {
                return Err(OpError::CreateOnly(key.clone()));
            }
        }
        if matches!(op.kind.as_str(), "emoji.create" | "emoji.set")
            && (op.kind == "emoji.create" || obj.contains_key("name"))
            && !obj.get("name").and_then(Value::as_str).is_some_and(crate::emoji::valid_name)
        {
            return Err(OpError::BadPayload("emoji name must be 2–32 lowercase letters, digits or underscores".into()));
        }
    }
    if (op.kind == "reltype.set" && op.v == 2) || (op.kind == "relationship.set" && matches!(op.v, 2 | 3)) {
        crate::identity::validate_patch(op)?;
    }
    if op.kind == "system.set"
        && op.v == 2
        && !op.payload.get("time_rules").is_some_and(crate::identity::condition::valid_time_rules)
    {
        return Err(OpError::BadPayload("invalid time_rules schedule".into()));
    }
    Ok(Known::Yes(spec))
}

/// The same envelope as [`validate`], rejecting malformed v2 relations instead of retaining
/// them as opaque, plus the value rules (`FIELD_RULES`, [`payload_shape`]) for an op being created or
/// received now: clients run it when creating an op, the server at ingest. Projection runs only
/// [`validate`], so an op stored before a rule existed keeps projecting as it always did.
/// `Op::unit` (SYNC §6.5): empty, or 2 to [`crate::sync::MAX_UNIT`] different op ids naming this op.
pub fn unit_shape(op: &Op) -> Result<(), OpError> {
    if op.unit.is_empty() {
        return Ok(());
    }
    let ids: crate::map::Set<&str> = op.unit.iter().map(String::as_str).collect();
    if op.unit.len() < 2
        || op.unit.len() > crate::sync::MAX_UNIT
        || ids.len() != op.unit.len()
        || !ids.contains(op.id.as_str())
        || !op.unit.iter().all(|id| is_valid_id(id))
    {
        return Err(OpError::BadPayload(format!(
            "a unit names 2 to {} different op ids, this one among them",
            crate::sync::MAX_UNIT
        )));
    }
    Ok(())
}

pub fn validate_new(op: &Op) -> Result<Known, OpError> {
    // Only the server admin's purge writes a tombstone (D-053, [`TOMBSTONE_KEYS`]). A device that could
    // push one would keep any structural fields it liked (a channel, a thread parent) while dropping
    // the content and the value rules - a forged "erased" op nobody may ever read. Replay, restore
    // and import never come through here: they run [`validate`], which still accepts one.
    if is_purged(&op.payload) {
        return Err(OpError::BadPayload("a purge tombstone is written by the server, not sent by a device".into()));
    }
    let known = validate_inner(op)?;
    if let Some(v) = mislabelled(op) {
        return Err(OpError::BadPayload(format!("this {} is version {v}, not {}", op.kind, op.v)));
    }
    if op.kind == "reltype.delete"
        && let Some(account) = op.scope.strip_prefix("account:")
        && op.entity().is_some_and(|id| crate::identity::is_permanent_template(account, id))
    {
        return Err(OpError::BadPayload("cannot delete a relationship template".into()));
    }
    if matches!(known, Known::Yes(_)) {
        payload_shape(op)?;
    }
    Ok(known)
}

/// Value rules for payload keys whose projection can only store certain values (new ops only,
/// [`validate_new`]) (DATA_MODEL.md
/// §2, "Payload rules"). Found by `chorus-server/tests/ingest_fuzz.rs`: an op that passes here must
/// project on every client and on the server.
fn payload_shape(op: &Op) -> Result<(), OpError> {
    let p = &op.payload;
    let bad = |msg: &str| Err(OpError::BadPayload(msg.into()));
    let one_of = |key: &str, allowed: &[&str], required: bool| -> Result<(), OpError> {
        match p.get(key) {
            None | Some(Value::Null) if !required => Ok(()),
            Some(Value::String(v)) if allowed.contains(&v.as_str()) => Ok(()),
            _ => Err(OpError::BadPayload(format!("{key} must be one of {}", allowed.join(", ")))),
        }
    };
    let nonempty = |key: &str| -> Result<(), OpError> {
        match p.get(key) {
            Some(Value::String(v)) if !v.is_empty() => Ok(()),
            _ => Err(OpError::BadPayload(format!("{key} is required"))),
        }
    };
    // present means of the right type: `null` is not "leave it out" for these
    let typed = |key: &str, ok: fn(&Value) -> bool, what: &str| -> Result<(), OpError> {
        match p.get(key) {
            None => Ok(()),
            Some(v) if ok(v) => Ok(()),
            _ => Err(OpError::BadPayload(format!("{key} must be {what}"))),
        }
    };
    let strings = |v: &Value| v.as_array().is_some_and(|a| a.iter().all(Value::is_string));
    if let Some(spec) = spec(&op.kind)
        && matches!(spec.action, Action::Create | Action::Set | Action::Append | Action::Revise)
        && let Some(obj) = p.as_object()
    {
        for (table, field, rules) in FIELD_RULES {
            if *table != spec.table {
                continue;
            }
            if let Some(v) = obj.get(*field)
                && let Some(why) = broken(v, rules)
            {
                return Err(OpError::BadPayload(format!("{field} must be {why}")));
            }
        }
    }
    if let Some(why) = subject_mismatch(op) {
        return bad(why);
    }
    match op.kind.as_str() {
        "front.review_resolve" if op.v == 2 => {
            if let Some(why) = crate::identity::held::resolution_problem(p) {
                return bad(&why);
            }
        }
        "front.review_resolve" => {
            nonempty("review_id")?;
            if p["review_id"].as_str().is_some_and(|id| id.trim().is_empty()) {
                return bad("review_id is required");
            }
            one_of("resolution", crate::front::REVIEW_RESOLUTIONS, true)?;
        }
        "front.define" | "front.layer" | "front.change" => crate::front_history::validate_new(op)?,
        "message.send" | "message.forward" | "message.edit" | "post.create" | "post.edit" => {
            typed("text", Value::is_string, "text")?;
            typed("entities", Value::is_array, "a list")?;
            typed("tags", strings, "a list of tags")?;
            if let Some(a) = p.get("authors")
                && !a.is_null()
                && !a.as_array().is_some_and(|xs| xs.iter().all(|x| x.as_str().is_some_and(|s| !s.is_empty())))
            {
                return bad("authors must be a list of non-empty member ids");
            }
            ranges(p)?;
            // headings: posts and journal entries only, one whole line, level 1 or 2 (D-134)
            let text = p.get("text").and_then(Value::as_str);
            let allowed = op.kind.starts_with("post.");
            for e in p.get("entities").and_then(Value::as_array).into_iter().flatten() {
                if let Some(why) = crate::text::heading_problem(e, text, allowed) {
                    return bad(why);
                }
            }
            if let Some(poll) = p.get("poll") {
                if op.kind.ends_with(".edit") {
                    return bad("a poll cannot be changed after it is created");
                }
                if !poll.is_null() && crate::poll::definition(poll).is_none() {
                    return bad(crate::poll::POLL_RULE);
                }
            }
            // D-132: a handover is fixed when it is sent, and only `message.send` makes one
            if let Some(h) = p.get("handover") {
                if op.kind != "message.send" {
                    return bad("only message.send carries a handover, fixed when it is sent");
                }
                if !h.is_null() && crate::handover::definition(h).is_none() {
                    return bad(crate::handover::RULE);
                }
            }
        }
        // D-132: entity = the handover message, which `message_id` repeats (purge finds it by that)
        "handover.ack" | "checklist.set" => {
            if op.entity_id.is_none() {
                return Err(OpError::MissingEntity);
            }
            if p.get("message_id").and_then(Value::as_str) != op.entity() {
                return bad("message_id must be the handover message (the op's entity)");
            }
            nonempty("member_id")?;
            if op.kind == "checklist.set" {
                nonempty("item_id")?;
                if !p.get("done").is_some_and(Value::is_boolean) {
                    return bad("done must be true or false");
                }
            }
        }
        "poll.vote" => {
            if op.entity_id.is_none() {
                return Err(OpError::MissingEntity);
            }
            nonempty("member_id")?;
            if crate::poll::choices(p.get("choices").unwrap_or(&Value::Null)).is_none() {
                return bad("choices must be a list of different option ids");
            }
        }
        "message.poll_close" | "post.poll_close" => {
            if op.entity_id.is_none() {
                return Err(OpError::MissingEntity);
            }
            // a message's close is delivered like its message: by channel (D-136)
            if op.kind == "message.poll_close" {
                nonempty("channel_id")?;
            }
        }
        "poll.nudge" => {
            if op.entity_id.is_none() {
                return Err(OpError::MissingEntity);
            }
            if crate::poll::nudged(p.get("member_ids").unwrap_or(&Value::Null)).is_none() {
                return bad("member_ids must be 1 to 30 different member ids");
            }
            typed("by_member_id", Value::is_string, "text")?;
        }
        // IDENTITY §3.2 (I3a): the record's own rules; the server adds what needs its tables
        "remap.create" => {
            if let Some(why) = crate::identity::lineage::create_problem(p) {
                return bad(&why);
            }
        }
        "remap.reverse" => {
            if op.entity_id.is_none() {
                return Err(OpError::MissingEntity);
            }
            if let Some(why) = crate::identity::lineage::reverse_problem(p) {
                return bad(&why);
            }
        }
        // D-548: codes only; that no device writes one is ingest's (`ServerOnlyMarker`)
        "remap.unpacked" => {
            if let Some(why) = crate::identity::plan::unpacked_problem(p) {
                return bad(&why);
            }
        }
        "field.define" | "field.set_def" => one_of("type", FIELD_TYPES, false)?,
        "member.create" | "member.set" => {
            if let Some(why) = p.get("handles").and_then(crate::handles::claims_problem) {
                return bad(why);
            }
        }
        "space.set_role" => {
            nonempty("account_id")?;
            nonempty("role")?;
        }
        "space.set_roles" => {
            let role_ok = |r: &Value| {
                r.get("id").and_then(Value::as_str).is_some_and(|id| !id.is_empty())
                    && r.get("perms").is_none_or(|x| {
                        x.as_array()
                            .is_some_and(|a| a.iter().all(|x| x.as_str().is_some_and(|x| PERMISSIONS.contains(&x))))
                    })
            };
            if !p.get("roles").and_then(Value::as_array).is_some_and(|a| a.iter().all(role_ok)) {
                return bad("roles must be a list of {id, name, perms}");
            }
        }
        "channel.create" | "channel.set" => {
            one_of("kind", &["text", "thread", "member_dm"], false)?;
            // a special channel (D-132) is a plain text channel, never a thread
            if p.get("special").is_some_and(|s| !s.is_null())
                && (p.get("kind").is_some_and(|k| k != "text")
                    || p.get("parent_message_id").is_some_and(|m| !m.is_null()))
            {
                return bad("a special channel is a text channel");
            }
            if let Some(v) = p.get("member_ids")
                && !v.is_null()
                && !v.as_array().is_some_and(|ids| ids.iter().all(Value::is_string))
            {
                return bad("member_ids must be a list of member ids or null");
            }
            if let Some(v) = p.get("avatar_blob")
                && !v.is_null()
                && !v.as_str().is_some_and(|s| {
                    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                })
            {
                return bad("avatar_blob must be a lowercase SHA-256 hash or null");
            }
            // slow mode (Q17): whole seconds, at most 6 h; 0 or absent = off
            if let Some(v) = p.get("settings").and_then(|s| s.get("slow_mode_s"))
                && !v.is_null()
                && !v.as_u64().is_some_and(|n| n <= 21_600)
            {
                return bad("settings.slow_mode_s must be 0–21600 seconds");
            }
        }
        "channel.set_permission" | "space.set_permission" => {
            if op.entity_id.is_none() {
                return Err(OpError::MissingEntity);
            }
            one_of("target_type", &["role", "account"], true)?;
            nonempty("target_id")?;
            // invite and history are whole-space permissions (D-133), but for a guest's history (D-454)
            let place = match (op.kind.as_str(), p.get("target_type").and_then(Value::as_str)) {
                ("space.set_permission", _) => crate::perms::OverrideFor::Space,
                (_, Some("account")) => crate::perms::OverrideFor::ChannelAccount,
                _ => crate::perms::OverrideFor::ChannelRole,
            };
            for key in ["allow", "deny"] {
                if let Some(why) = crate::perms::list_problem(p.get(key), place) {
                    return bad(&format!("{key} {why}"));
                }
            }
        }
        // what an account shares in a space: about itself only, so no account id (D-133)
        "space.set_sharing" => {
            if op.entity_id.is_none() {
                return Err(OpError::MissingEntity);
            }
            let Some(obj) = p.as_object() else { return Err(OpError::PayloadNotObject) };
            if obj.is_empty() {
                return bad("say what to share");
            }
            for (key, v) in obj {
                let ok = match key.as_str() {
                    "member_names" | "fronts" => v.is_boolean() || v.is_null(),
                    "fronts_delay_min" => v.is_null() || v.as_u64().is_some_and(|n| n <= FRONTS_DELAY_MAX_MIN),
                    _ => return bad(&format!("{key} is not a sharing setting")),
                };
                if !ok {
                    return bad(&format!(
                        "{key} must be {}",
                        if key == "fronts_delay_min" { "0–1440 minutes" } else { "true or false" }
                    ));
                }
            }
        }
        "reaction.add" | "reaction.remove" => {
            one_of("target_type", &["message", "post"], true)?;
            nonempty("target_id")?;
            nonempty("emoji")?;
        }
        // a member's state (D-138): its shape, so a malformed audience never reaches a friend
        "pref.set" => {
            if let Some(key) = p.get("key").and_then(Value::as_str) {
                if key == crate::identity::held::HOLDS_ON {
                    // IDENTITY §3.2/§8.2: an account-scoped bool; its first `true` is the immutable
                    // turn-on `T_held` (a later `false` is accepted and ignored by the ledger)
                    if p.get("device").and_then(Value::as_str) != Some("") {
                        return bad("identity.holds_on is account-wide (device \"\")");
                    }
                    if !p.get("value").is_some_and(Value::is_boolean) {
                        return bad("identity.holds_on is true or false");
                    }
                } else if key == "identity.fronting_layers" {
                    // D-260/§3.2: null or absent is the default; otherwise a list of 1–16 unique
                    // layer ids. An empty list is refused: a setting naming no layer would
                    // silently empty the fronting count, the chat-alert pool and `access`.
                    let value = p.get("value").unwrap_or(&Value::Null);
                    if !value.is_null() {
                        let Some(items) = value.as_array() else {
                            return bad("identity.fronting_layers must be a list of layer ids or null");
                        };
                        if items.is_empty() {
                            return bad("identity.fronting_layers cannot be empty");
                        }
                        if items.len() > 16 {
                            return bad("identity.fronting_layers takes at most 16 layer ids");
                        }
                        let mut seen = crate::map::Set::new();
                        for item in items {
                            let Some(id) = item.as_str().filter(|id| !id.is_empty()) else {
                                return bad("every identity.fronting_layers entry must be a layer id");
                            };
                            if !seen.insert(id) {
                                return bad("identity.fronting_layers names a layer twice");
                            }
                        }
                    }
                } else if key.starts_with(crate::member_state::KEY_PREFIX) {
                    if crate::member_state::member_of(key).is_none() {
                        return bad("member_status needs a member id");
                    }
                    if let Some(why) = crate::member_state::shape_problem(p.get("value").unwrap_or(&Value::Null)) {
                        return bad(why);
                    }
                } else if let Some(channel) = key.strip_prefix(crate::identity::access::CHAT_EXCLUDE_PREFIX) {
                    if channel.is_empty() {
                        return bad("chat_exclude needs a channel id");
                    }
                    if let Some(why) =
                        crate::identity::access::chat_exclude_shape_problem(p.get("value").unwrap_or(&Value::Null))
                    {
                        return bad(why);
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// What a payload field may hold, from the column it is stored in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// never `null` (the column is NOT NULL)
    NotNull,
    /// a JSON object or list (the column holds JSON)
    Json,
    /// `true` or `false`
    Bool,
    /// one of these strings
    OneOf(&'static [&'static str]),
}

/// Payload fields whose column constrains them (DATA_MODEL.md §4), per table. Every op that
/// writes the table obeys them, so what the server accepts it can also store and rebuild.
/// `chorus-server/tests/ingest_fuzz.rs` checks this list against the SQL schema.
pub const FIELD_RULES: &[(&str, &str, &[Rule])] = {
    use Rule::*;
    &[
        ("account", "settings", &[Json, NotNull]),
        ("attachment", "is_spoiler", &[Bool, NotNull]),
        ("bucket", "ceiling", &[Json, NotNull]),
        ("channel", "kind", &[OneOf(&["text", "thread", "member_dm"])]),
        ("channel", "special", &[OneOf(SPECIALS)]),
        ("channel", "member_ids", &[Json]),
        ("channel", "settings", &[Json, NotNull]),
        ("custom_emoji", "aliases", &[Json, NotNull]),
        ("custom_emoji", "is_animated", &[Bool, NotNull]),
        ("draft", "entities", &[Json, NotNull]),
        ("feed", "visibility", &[Json, NotNull]),
        ("field_def", "type", &[OneOf(FIELD_TYPES)]),
        ("field_def", "options", &[Json, NotNull]),
        ("field_def", "default_visibility", &[Json, NotNull]),
        ("member", "sigils", &[Json, NotNull]),
        ("member", "proxy_tags", &[Json, NotNull]),
        ("member", "is_self", &[Bool, NotNull]),
        ("member", "is_locked", &[Bool, NotNull]),
        ("member", "visibility", &[Json, NotNull]),
        ("member", "field_visibility", &[Json, NotNull]),
        ("member", "notify_policy", &[Json, NotNull]),
        ("member", "handles", &[Json, NotNull]),
        ("member_group", "kind", &[OneOf(&["subsystem", "group"])]),
        ("member_group", "can_front", &[Bool, NotNull]),
        ("member_group", "visibility", &[Json, NotNull]),
        ("member_list", "visibility", &[Json, NotNull]),
        ("message", "sent_offline", &[Bool, NotNull]),
        ("message", "kind", &[NotNull]),
        ("message", "text", &[NotNull]),
        ("message", "entities", &[Json, NotNull]),
        ("post", "text", &[NotNull]),
        ("post", "entities", &[Json, NotNull]),
        ("post", "tags", &[Json, NotNull]),
        ("post", "visibility", &[Json, NotNull]),
        ("post", "sent_offline", &[Bool, NotNull]),
        ("message", "poll", &[Json]),
        ("message", "handover", &[Json]),
        ("post", "poll", &[Json]),
        ("relationship", "visibility", &[Json, NotNull]),
        // IDENTITY §3.3 (I3a); the rest of a remap is checked by `lineage::create_problem`
        ("remap", "scope", &[OneOf(&["full", "partial", "local"])]),
        ("remap", "companion_ids", &[Json, NotNull]),
        ("relationship_type", "is_symmetric", &[Bool, NotNull]),
        ("space", "kind", &[OneOf(&["internal", "shared", "dm"])]),
        ("space", "settings", &[Json, NotNull]),
        ("space", "roles", &[Json, NotNull]),
        ("system", "terminology", &[Json, NotNull]),
    ]
};

/// Why `v` breaks `rules`, if it does.
fn broken(v: &Value, rules: &[Rule]) -> Option<String> {
    for r in rules {
        let ok = match r {
            Rule::NotNull => !v.is_null(),
            Rule::Json => v.is_null() || v.is_object() || v.is_array(),
            Rule::Bool => v.is_null() || v.is_boolean(),
            Rule::OneOf(allowed) => v.is_null() || v.as_str().is_some_and(|s| allowed.contains(&s)),
        };
        if !ok {
            return Some(match r {
                Rule::NotNull => "set (not null)".into(),
                Rule::Json => "an object or a list".into(),
                Rule::Bool => "true or false".into(),
                Rule::OneOf(allowed) => format!("one of {}", allowed.join(", ")),
            });
        }
    }
    None
}

/// Custom field types (DATA_MODEL `field_def.type`).
pub const FIELD_TYPES: &[&str] = &[
    "text",
    "long_text",
    "number",
    "date",
    "select",
    "multi_select",
    "boolean",
    "color",
    "url",
    "member_ref",
    "rating",
];

/// Entities and segments are `{offset, length}` ranges in UTF-16 units that stay inside the text
/// (when the op carries it), so every renderer can slice with them. Entities are objects with a
/// `type` (unknown types from newer clients pass); segments name their `authors`.
fn ranges(p: &Value) -> Result<(), OpError> {
    let len = p.get("text").and_then(Value::as_str).map(crate::text::utf16_len);
    let range = |x: &Value, what: &str| -> Result<(), OpError> {
        let n = |k: &str| x.get(k).and_then(Value::as_u64).filter(|v| *v <= u32::MAX as u64);
        let (Some(offset), Some(length)) = (n("offset"), n("length")) else {
            return Err(OpError::BadPayload(format!("each {what} needs a whole-number offset and length")));
        };
        if len.is_some_and(|len| offset + length > len as u64) {
            return Err(OpError::BadPayload(format!("a {what} runs past the end of the text")));
        }
        Ok(())
    };
    for e in p.get("entities").and_then(Value::as_array).into_iter().flatten() {
        if !e.get("type").is_some_and(Value::is_string) {
            return Err(OpError::BadPayload("each entity needs a type".into()));
        }
        range(e, "entity")?;
    }
    match p.get("segments") {
        None | Some(Value::Null) => {}
        Some(Value::Array(segs)) => {
            for g in segs {
                if !g
                    .get("authors")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().all(|x| x.as_str().is_some_and(|s| !s.is_empty())))
                {
                    return Err(OpError::BadPayload("each segment needs a list of non-empty authors".into()));
                }
                range(g, "segment")?;
            }
        }
        _ => return Err(OpError::BadPayload("segments must be a list".into())),
    }
    Ok(())
}

/// Shared-space permissions (SPEC §5.1, D-047, D-133); the rule is [`crate::perms`].
pub use crate::perms::PERMISSIONS;

/// ENCRYPTION §2's field classes (§2.1 names them `op::SEALED` and `op::PLAIN_PATHS`); the tables
/// and the completeness test live in [`crate::seal::classes`].
pub use crate::seal::classes::{KeyRule, PLAIN_PATHS, SEALED};

/// What a `space.set_sharing` payload may say (D-133), each LWW per (space, account, field).
pub const SHARING_FIELDS: &[&str] = &["member_names", "fronts", "fronts_delay_min"];

/// The longest delay a space's fronting status may have: a day, in minutes.
pub const FRONTS_DELAY_MAX_MIN: u64 = 1440;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::new_id;
    use serde_json::json;

    pub(crate) fn op(kind: &str, scope: &str, payload: Value) -> Op {
        Op {
            id: new_id(1_790_000_000_000, [1; 10]),
            kind: kind.into(),
            v: 1,
            scope: scope.into(),
            entity_id: Some(new_id(1_790_000_000_000, [2; 10])),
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
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        }
    }

    fn acct() -> String {
        format!("account:{}", new_id(1, [3; 10]))
    }

    /// D-488 phase 2C: copies are compared by representation. An integer is not the float of the
    /// same value, floats are their bits (signed zero), member order does not matter, unknown keys
    /// do, and so does every envelope field and stamp.
    #[test]
    fn same_copy_tells_numeric_tags_float_bits_and_every_field_apart() {
        let num = |s: &str| -> Value { serde_json::from_str(s).unwrap() };
        for (a, b) in [
            ("1", "1.0"),
            ("0", "0.0"),
            ("0.0", "-0.0"),
            ("9007199254740993", "9007199254740992"),
            ("9007199254740993", "9007199254740992.0"),
            ("18446744073709551615", "18446744073709551614"),
            ("-1", "-1.0"),
            ("5e-324", "0.0"),
        ] {
            assert!(!same_value(&num(a), &num(b)), "{a} vs {b}");
            assert!(same_value(&num(a), &num(a)) && same_value(&num(b), &num(b)), "{a} and {b} equal themselves");
        }
        assert_eq!(num("0.0"), num("-0.0"), "why: serde_json's own == calls the signed zeros equal");

        let base = op("pref.set", &acct(), json!({"key": "zoom", "value": 0.0, "extra": [1, {"x": 1.5}]}));
        let reordered: Value = serde_json::from_str(r#"{"extra":[1,{"x":1.5}],"value":0.0,"key":"zoom"}"#).unwrap();
        assert!(same_copy(&base, &Op { payload: reordered, ..base.clone() }), "member order is not a change");

        let changes: Vec<fn(&mut Op)> = vec![
            |o| o.payload["value"] = serde_json::from_str("-0.0").unwrap(),
            |o| o.payload["value"] = json!(0),
            |o| o.payload["extra"][1]["x"] = json!(1.5000000000000002),
            |o| o.payload["extra"] = json!([{"x": 1.5}, 1]),
            |o| o.payload["unknown"] = Value::Null,
            |o| o.payload = Value::Null,
            |o| o.id.push('x'),
            |o| o.kind = "pref.unset".into(),
            |o| o.v = 2,
            |o| o.scope.push('x'),
            |o| o.entity_id = None,
            |o| o.hlc = Hlc::new(1, 1, 1),
            |o| o.device_at += 1,
            |o| o.tz_offset_min = 60,
            |o| o.mono = Some(1),
            |o| o.boot_id = Some("b".into()),
            |o| o.time_source = TimeSource::User,
            |o| o.seen_seq = 1,
            |o| o.member_id = Some("m".into()),
            |o| o.seq = Some(1),
            |o| o.account_id = Some("a".into()),
            |o| o.device_id = Some("d".into()),
            |o| o.occurred_at = Some(1),
            |o| o.received_at = Some(1),
        ];
        for (i, change) in changes.into_iter().enumerate() {
            let mut other = base.clone();
            change(&mut other);
            assert!(!same_copy(&base, &other) && !same_copy(&other, &base), "change {i}");
            assert!(same_copy(&other, &other.clone()), "change {i} equals itself");
        }
    }

    /// Finding 1 (D-443): a tombstone that keeps the structural fields is still a tombstone in core,
    /// so replay, restore, rebuild, `front_history` and client sync all drop it. A device may not
    /// forge one, while replay ([`validate`]) still accepts one.
    #[test]
    fn a_structured_tombstone_is_purged_but_never_ingested() {
        let structured = json!({"purged": true, "channel_id": "c", "reply_to": "r",
                                "visibility": {"mode": "all"}, "thread_id": "t",
                                "parent_message_id": "p", "space_id": "s"});
        assert!(is_purged(&structured), "a tombstone with structural fields is still purged");
        let mut o = op("message.send", &format!("space:{}", new_id(1, [6; 10])), structured.clone());
        assert!(matches!(validate(&o), Ok(Known::Opaque)), "replay and restore accept the tombstone");
        assert!(validate_new(&o).is_err(), "a device cannot push a tombstone with structural fields");
        // a bare tombstone, and the marker alone, are the same answer
        assert!(is_purged(&json!({"purged": true})));
        assert!(matches!(validate(&op("post.create", &acct(), json!({"purged": true}))), Ok(Known::Opaque)));
        // and nothing else is
        assert!(!is_purged(&json!({"purged": false})));
        assert!(!is_purged(&json!({"text": "hi"})));
        assert!(!is_purged(&serde_json::Value::Null));
        // every structural field a tombstone may keep is listed once
        for key in ["channel_id", "reply_to", "visibility", "thread_id", "parent_message_id", "space_id"] {
            assert!(TOMBSTONE_KEYS.contains(&key), "{key} is not a structural tombstone field");
        }
        o.payload = json!({"text": "hello"});
        assert!(validate_new(&o).is_ok());
    }

    #[test]
    fn polls_validate_their_definition_votes_and_tallies() {
        let space = format!("space:{}", new_id(1, [5; 10]));
        let poll = json!({"options": [{"id": "a", "text": "Soup"}, {"id": "b", "text": "Rice"}]});
        let send = |poll: Value| {
            op("message.send", &space, json!({"channel_id": "c", "authors": ["m"], "text": "?", "poll": poll}))
        };
        assert!(validate_new(&send(poll.clone())).is_ok());
        assert!(validate_new(&send(json!({"options": []}))).is_err());
        let edit = op("message.edit", &space, json!({"text": "?", "poll": poll}));
        assert!(validate_new(&edit).is_err(), "options are fixed at creation");
        let vote = |choices: Value| op("poll.vote", &acct(), json!({"member_id": "m", "choices": choices}));
        assert!(validate_new(&vote(json!(["a"]))).is_ok());
        assert!(validate_new(&vote(json!([]))).is_ok(), "withdraw");
        assert!(validate_new(&vote(json!(["a", "a"]))).is_err());
        assert!(
            validate_new(&op("poll.vote", &space, json!({"member_id": "m", "choices": []}))).is_err(),
            "votes are account-scoped"
        );
        let tally = json!({"channel_id": "c", "counts": {"a": 1, "b": 0}, "voters": 1});
        assert!(validate_new(&op("message.poll_tally", &space, tally.clone())).is_ok());
        assert!(validate_new(&op("post.poll_tally", &acct(), tally.clone())).is_ok());
        // one editable vote per (poll, member); the latest tally is the total
        let mut v1 = vote(json!(["a"]));
        let mut v2 = vote(json!(["b"]));
        v2.id = new_id(1_790_000_000_001, [9; 10]);
        v2.hlc = Hlc::new(2, 0, 1);
        let mut t = op("message.poll_tally", &space, tally);
        t.entity_id = v1.entity_id.clone();
        t.id = new_id(1_790_000_000_002, [8; 10]);
        v1.account_id = Some("x".into());
        let p = crate::model::project([&v2, &v1, &t]);
        let row = &p.rows["poll_vote"][&format!("{}|m", v1.entity_id.as_deref().unwrap())];
        assert_eq!(row.fields["choices"], json!(["b"]));
        assert_eq!(p.rows["poll_tally"][v1.entity_id.as_deref().unwrap()].fields["voters"], json!(1));
    }

    #[test]
    fn named_front_new_writes_validate_independent_fields_ids_and_record_time() {
        let account = acct();
        let member = new_id(1, [4; 10]);
        let good = op(
            "front.change",
            &account,
            json!({"action":"switch",
            "entries":[{"subject_type":"member","subject_id":member,"layer_id":"arbitrary custom layer"}],
            "effective_at":1,"history_only":true}),
        );
        assert!(matches!(validate_new(&good), Ok(Known::Yes(_))));
        for payload in [
            json!({"action":"switch","entries":[{"subject_type":"member","subject_id":"foreign alias","layer_id":"front"}]}),
            json!({"action":"resume","effective_at":1}),
            json!({"action":"resume","entries":[]}),
            json!({"action":"update","subject_type":"member","subject_id":member,"layer_id":""}),
            json!({"action":"amend","target_op_id":"bad id"}),
        ] {
            let mut o = good.clone();
            o.payload = payload;
            assert!(validate_new(&o).is_err());
        }
        let mut user = good.clone();
        user.time_source = TimeSource::User;
        assert!(validate_new(&user).is_err());
        assert!(matches!(validate(&user), Ok(Known::Yes(_))), "restored histories retain their envelope");
        assert!(validate_new(&op("front.define", &account, json!({"follow_source":"bad id"}))).is_err());
        assert!(
            validate_new(&op("front.define", &account, json!({"purpose_layers":{"authorship":["front"]}}))).is_err()
        );
        let mut layer = op("front.layer", &account, json!({"layer_id":"quiet","level":-10}));
        layer.entity_id = None;
        assert!(matches!(validate_new(&layer), Ok(Known::Yes(_))));
        layer.payload["name"] = json!("  ");
        assert!(validate_new(&layer).is_err());
    }

    #[test]
    fn catalogue_kinds_are_unique_and_create_only_is_subset() {
        let mut kinds: Vec<_> = CATALOGUE.iter().map(|k| k.kind).collect();
        crate::sort::ord(&mut kinds);
        let n = kinds.len();
        kinds.dedup();
        assert_eq!(n, kinds.len());
        for k in CATALOGUE {
            for c in k.create_only {
                assert!(k.fields.contains(c), "{} create_only {c} not in fields", k.kind);
            }
        }
    }

    #[test]
    fn member_set_accepts_known_fields_only() {
        let ok = op("member.set", &acct(), json!({"name": "Kai", "color": "#aa5500"}));
        assert!(matches!(validate(&ok), Ok(Known::Yes(_))));
        let bad = op("member.set", &acct(), json!({"account_id": "x"}));
        assert_eq!(validate(&bad), Err(OpError::FieldNotAllowed("account_id".into(), "member.set".into())));
        let co = op("member.set", &acct(), json!({"is_self": true}));
        assert_eq!(validate(&co), Err(OpError::CreateOnly("is_self".into())));
    }

    #[test]
    fn scope_must_match_kind() {
        let o = op("message.send", &acct(), json!({}));
        assert!(matches!(validate(&o), Err(OpError::WrongScope { .. })));
        let o = op("emoji.create", "server", json!({"name": "kai_wave"}));
        assert!(matches!(validate(&o), Ok(Known::Yes(_))));
    }

    #[test]
    fn text_ranges_stay_inside_the_text() {
        let space = format!("space:{}", new_id(1, [4; 10]));
        let send = |payload: Value| validate_new(&op("message.send", &space, payload));
        let ok = send(json!({"text": "hé 🌌", "entities": [{"type": "bold", "offset": 3, "length": 2}],
            "segments": [{"offset": 0, "length": 5, "authors": ["a"]}]}));
        assert!(matches!(ok, Ok(Known::Yes(_))), "{ok:?}");
        for bad in [
            json!({"text": "hi", "entities": [{"type": "bold", "offset": 1, "length": 2}]}),
            json!({"text": "hi", "entities": [null]}),
            json!({"text": "hi", "entities": [{"offset": 0, "length": 1}]}),
            json!({"text": "hi", "entities": [{"type": "bold", "offset": -1, "length": 1}]}),
            json!({"text": "hi", "entities": [{"type": "bold", "offset": "0", "length": 1}]}),
            json!({"text": "hi", "segments": [{"offset": 0, "length": 3, "authors": ["a"]}]}),
            json!({"text": "hi", "segments": [{"offset": 0, "length": 2}]}),
            json!({"text": "hi", "segments": {}}),
        ] {
            assert!(matches!(send(bad.clone()), Err(OpError::BadPayload(_))), "{bad}");
        }
        // an edit without its text can't be bounds-checked, only shape-checked
        let edit = op("message.edit", &space, json!({"entities": [{"type": "x_new_kind", "offset": 9, "length": 1}]}));
        assert!(matches!(validate_new(&edit), Ok(Known::Yes(_))));
    }

    #[test]
    fn new_channel_membership_requires_strings_but_legacy_ops_still_replay() {
        let space = format!("space:{}", new_id(1, [3; 10]));
        for kind in ["channel.create", "channel.set"] {
            for ids in [json!(["rose", 42]), json!([42]), json!({}), json!("rose")] {
                let o = op(kind, &space, json!({"member_ids":ids}));
                assert!(validate(&o).is_ok(), "legacy replay");
                assert!(validate_new(&o).is_err(), "{kind}: {ids}");
            }
            for ids in [Value::Null, json!([]), json!(["rose"])] {
                assert!(validate_new(&op(kind, &space, json!({"member_ids":ids}))).is_ok());
            }
        }
    }

    #[test]
    fn space_permissions_and_sharing_have_their_shapes() {
        let space = format!("space:{}", new_id(1, [7; 10]));
        let perm = |kind: &str, allow: Value| {
            validate_new(&op(kind, &space, json!({"target_type": "role", "target_id": "everyone", "allow": allow})))
        };
        assert!(perm("space.set_permission", json!(["history", "invite", "attach"])).is_ok());
        assert!(perm("channel.set_permission", json!(["attach", "poll", "aside"])).is_ok());
        assert!(perm("channel.set_permission", json!(["history"])).is_err(), "a role's history is space-wide");
        // D-454: on one channel, only for one account (the guest floor)
        let account = |allow: Value, deny: Value| {
            let target =
                json!({"target_type": "account", "target_id": new_id(1, [8; 10]), "allow": allow, "deny": deny});
            validate_new(&op("channel.set_permission", &space, target))
        };
        assert!(account(json!(["view", "history"]), json!([])).is_ok());
        assert!(account(json!(["view"]), json!(["history"])).is_ok());
        assert!(account(json!(["view", "invite"]), json!([])).is_err(), "invite stays space-wide");
        assert!(perm("space.set_permission", json!(["rename"])).is_err());
        let share = |p: Value| validate_new(&op("space.set_sharing", &space, p));
        assert!(share(json!({"member_names": false})).is_ok());
        assert!(share(json!({"fronts": true, "fronts_delay_min": 1440})).is_ok());
        for bad in [
            json!({}),
            json!({"fronts_delay_min": 1441}),
            json!({"fronts_delay_min": -1}),
            json!({"member_names": "no"}),
            json!({"account_id": "x"}),
        ] {
            assert!(share(bad.clone()).is_err(), "{bad}");
        }
        // LWW per (space, account, field): one setting doesn't undo another
        let mut a = op("space.set_sharing", &space, json!({"member_names": false}));
        a.account_id = Some("acc".into());
        let mut b = op("space.set_sharing", &space, json!({"fronts": true}));
        b.id = new_id(1_790_000_000_001, [9; 10]);
        b.hlc = Hlc::new(2, 0, 1);
        b.account_id = Some("acc".into());
        let p = crate::model::project([&b, &a]);
        let row = &p.rows["space_sharing"][&format!("{}|acc", a.entity().unwrap())];
        assert_eq!((row.fields["member_names"].clone(), row.fields["fronts"].clone()), (json!(false), json!(true)));
    }

    #[test]
    fn handover_ops_and_special_channels_have_their_shapes() {
        let space = format!("space:{}", new_id(1, [8; 10]));
        let send = |kind: &str, h: Value| {
            validate_new(&op(kind, &space, json!({"channel_id": "c", "text": "x", "handover": h})))
        };
        assert!(
            send("message.send", json!({"deliver": "next_switch", "checklist": [{"id": "a", "text": "Keys"}]})).is_ok()
        );
        assert!(send("message.send", json!({"deliver": "soon"})).is_err());
        assert!(send("message.edit", json!({"deliver": "now"})).is_err(), "fixed when sent");
        assert!(send("message.forward", json!({"deliver": "now"})).is_err());
        for kind in ["message.edit", "message.delete", "message.restore", "message.pin", "message.unpin"] {
            let mut o = op(kind, &space, json!({"message_id": new_id(3, [9; 10])}));
            assert!(validate_new(&o).is_err(), "{kind}: message_id must be the entity");
            o.payload["message_id"] = json!(o.entity_id.clone());
            assert!(validate_new(&o).is_ok(), "{kind}");
            o.payload = json!({});
            assert!(validate_new(&o).is_ok(), "{kind}: the entity alone is enough");
        }
        let mut ack = op("handover.ack", &space, json!({"member_id": "fox"}));
        assert!(validate_new(&ack).is_err(), "message_id repeats the entity");
        ack.payload["message_id"] = json!(ack.entity_id.clone());
        assert!(validate_new(&ack).is_ok());
        let mut check = op("checklist.set", &space, json!({"member_id": "fox", "item_id": "a", "done": "yes"}));
        check.payload["message_id"] = json!(check.entity_id.clone());
        assert!(validate_new(&check).is_err());
        check.payload["done"] = json!(true);
        assert!(validate_new(&check).is_ok());
        assert!(validate_new(&op("channel.create", &space, json!({"special": "notes", "kind": "text"}))).is_ok());
        assert!(validate_new(&op("channel.create", &space, json!({"special": "diary"}))).is_err());
        assert!(validate_new(&op("channel.create", &space, json!({"special": "notes", "kind": "thread"}))).is_err());
        assert_eq!(
            validate(&op("channel.set", &space, json!({"special": "notes"}))),
            Err(OpError::CreateOnly("special".into()))
        );
        // an edit can't add a handover to the projected message either
        let mut sent = op("message.send", &space, json!({"text": "x", "handover": {"deliver": "now"}}));
        sent.account_id = Some("a".into());
        let mut edit = op("message.edit", &space, json!({"text": "y", "handover": {"deliver": "next_switch"}}));
        edit.id = new_id(1_790_000_000_003, [7; 10]);
        edit.hlc = Hlc::new(5, 0, 1);
        let p = crate::model::project([&sent, &edit]);
        assert_eq!(p.row("message", sent.entity().unwrap()).unwrap().fields["handover"], json!({"deliver": "now"}));
        // acks and ticks: LWW per (message, member) and (message, item)
        let mut t1 = check.clone();
        let mut t2 = check.clone();
        t2.id = new_id(1_790_000_000_004, [6; 10]);
        t2.hlc = Hlc::new(9, 0, 1);
        t2.payload["done"] = json!(false);
        t2.payload["member_id"] = json!("nai");
        t1.payload["done"] = json!(true);
        ack.id = new_id(1_790_000_000_005, [5; 10]);
        let p = crate::model::project([&t2, &t1, &ack]);
        let key = format!("{}|a", check.entity().unwrap());
        assert_eq!(p.rows["checklist_item_state"][&key].fields["done"], json!(false));
        assert_eq!(p.rows["checklist_item_state"][&key].fields["member_id"], json!("nai"));
        let key = format!("{}|fox", ack.entity().unwrap());
        assert!(p.rows["handover_ack"][&key].fields["acked_at"].is_i64());
    }

    #[test]
    fn slow_mode_is_whole_seconds_up_to_six_hours() {
        let space = format!("space:{}", new_id(1, [6; 10]));
        let set = |v: Value| validate_new(&op("channel.set", &space, json!({"settings": {"slow_mode_s": v}})));
        for ok in [json!(0), json!(30), json!(21_600), Value::Null] {
            assert!(matches!(set(ok.clone()), Ok(Known::Yes(_))), "{ok}");
        }
        for bad in [json!(21_601), json!(-1), json!(1.5), json!("30")] {
            assert!(matches!(set(bad.clone()), Err(OpError::BadPayload(_))), "{bad}");
        }
    }

    /// A stored op from before a value rule existed still projects: the rules are for new ops.
    #[test]
    fn value_rules_never_hide_stored_ops() {
        let space = format!("space:{}", new_id(1, [5; 10]));
        let old =
            op("message.send", &space, json!({"text": "hi", "entities": [{"type": "bold", "offset": 0, "length": 9}]}));
        assert!(matches!(validate_new(&old), Err(OpError::BadPayload(_))), "refused as a new op");
        assert!(matches!(validate(&old), Ok(Known::Yes(_))));
        let p = crate::model::project([&old]);
        assert!(p.row("message", old.entity().unwrap()).is_some_and(|r| r.exists), "still shown");
    }

    #[test]
    fn emoji_name_shape_is_checked_by_the_core() {
        assert!(matches!(validate(&op("emoji.create", "server", json!({"name":"ok_2"}))), Ok(Known::Yes(_))));
        for payload in [json!({}), json!({"name":"Nope"}), json!({"name":"x"})] {
            assert!(matches!(validate(&op("emoji.create", "server", payload)), Err(OpError::BadPayload(_))));
        }
    }

    #[test]
    fn dual_successors_converge_without_losing_offline_additions() {
        use crate::{identity, model};
        let account = acct();
        let a = account.strip_prefix("account:").unwrap();
        let tid = identity::stable_id(a, "reltype:dual");
        let id = |n| new_id(1_790_000_000_000, [n; 10]);
        let mut ops = Vec::new();
        let mut add = |kind: &str, entity: String, payload: Value| {
            let mut o = op(kind, &account, payload);
            o.entity_id = Some(entity);
            o.id = id(20 + ops.len() as u8);
            o.v = patch_version(kind, &o.payload);
            assert!(matches!(validate_new(&o), Ok(Known::Yes(_))), "{o:?}");
            ops.push(o);
        };
        for n in 1..=4 {
            add("member.create", id(n), json!({"name":n.to_string()}));
        }
        add(
            "reltype.set",
            tid.clone(),
            // a peer-ended type says it is not directional: an unset value reads as `!is_symmetric`
            // (§3.5), and the one shape rule then gives a peer row of it nothing (R2a2)
            json!({"arity":"group","directional":false,"ends":{"peer":["member"]},"one_shown":{"scopes":["lists"]}}),
        );
        let ends =
            |ids: &[u8]| ids.iter().map(|&n| json!({"kind":"member","role":"peer","id":id(n)})).collect::<Vec<_>>();
        add("relationship.set", id(5), json!({"form":"v2","type_id":tid,"ends":ends(&[1,2]),"until_at":10}));
        for n in [3, 4] {
            add(
                "relationship.set",
                id(n + 3),
                json!({"form":"v2","type_id":tid,"ends":ends(&[1,2,n]),"since_at":10,"supersedes":id(5)}),
            );
        }
        let first = serde_json::to_value(model::project(&ops)).unwrap();
        ops.reverse();
        assert_eq!(first, serde_json::to_value(model::project(&ops)).unwrap());
        assert_eq!(identity::identity_shown(&first, a, 9).hidden_lists, [id(2)].into());
        assert_eq!(identity::identity_shown(&first, a, 10).hidden_lists, [id(2), id(3), id(4)].into());
    }

    #[test]
    fn the_dual_template_a_device_writes_is_the_shipped_one() {
        use crate::identity::{self, RelType};
        let account = acct();
        let a = account.strip_prefix("account:").unwrap();
        let (id, patches) = identity::dual_patches(a);
        let mut ops = Vec::new();
        for (n, payload) in patches.into_iter().enumerate() {
            let mut o = op("reltype.set", &account, payload);
            o.entity_id = Some(id.clone());
            o.id = new_id(1_790_000_000_000, [n as u8 + 1; 10]);
            o.v = patch_version(&o.kind, &o.payload);
            assert_eq!(o.v, n as u32 + 1);
            assert!(matches!(validate_new(&o), Ok(Known::Yes(_))), "{o:?}");
            ops.push(o);
        }
        let projected = serde_json::to_value(crate::model::project(&ops)).unwrap();
        assert_eq!(projected["rows"]["relationship_type"][&id]["fields"]["name"], "Dual");
        assert_eq!(identity::device_config(&projected, a).types[&id], RelType::dual(a));
    }

    #[test]
    fn protected_templates_and_malformed_history() {
        let scope = acct();
        let mut o = op("reltype.delete", &scope, json!({}));
        assert!(validate_new(&o).is_ok());
        for name in ["reltype:dual", "reltype:contains"] {
            o.entity_id = Some(crate::identity::stable_id(scope.strip_prefix("account:").unwrap(), name));
            assert!(validate_new(&o).is_err());
            assert!(validate(&o).is_ok());
        }
        o.kind = "relationship.set".into();
        o.v = 2;
        for payload in [
            json!({"ends":[{}]}),
            json!({"ends":[{"role":1,"kind":"member","id":"a"},{"role":"peer","kind":"member","id":"b"}]}),
            json!({"certain":null}),
        ] {
            o.payload = payload;
            assert!(validate_new(&o).is_err());
            assert!(matches!(validate(&o), Ok(Known::Opaque)));
            assert!(!crate::model::project([&o]).rows.contains_key("relationship"));
        }
    }

    #[test]
    fn relation_versions_and_refusals() {
        let mut o = op("relationship.set", &acct(), json!({}));
        o.v = 2;
        let a = json!({"role":"peer","kind":"member","id":"a"});
        let b = json!({"role":"peer","kind":"member","id":"b"});
        for bad in [
            json!({"from_member_id":"x"}),
            json!({"type_id":"t"}),
            json!({"note":"x"}),
            json!({"to_label":"x"}),
            json!({"visibility":{}}),
            json!({"form":"v1"}),
            json!({"ends":[a]}),
            json!({"ends":[a,a]}),
            json!({"ends":[a,{"role":"peer","kind":"state","id":"b"}]}),
            json!({"ends":[a,{"role":"from","kind":"member","id":"b"}]}),
            json!({"ends":[a,{"role":"peer","kind":"other","id":"b"}]}),
            json!({"since_at":1,"until_at":1}),
            json!({"since_at":2,"until_at":1}),
            json!({"condition":{}}),
            json!({"see":"inherit"}),
            json!({"present":{"unknown":"both"}}),
            json!({"priority":1001}),
        ] {
            o.payload = bad;
            assert!(validate_new(&o).is_err(), "{}", o.payload);
        }
        o.payload = json!({"form":"v2","type_id":"t","ends":[a,b],"see_messages":"both","since_at":1,"until_at":2});
        assert!(validate_new(&o).is_ok());
        o.v = 3;
        assert!(matches!(validate_new(&o), Ok(Known::Yes(_))));
        o.v = 4;
        assert!(matches!(validate_new(&o), Ok(Known::Opaque)));
        o.kind = "reltype.set".into();
        o.v = 3;
        assert!(matches!(validate_new(&o), Ok(Known::Opaque)));
        o.v = 2;
        for bad in [
            json!({"name":"x"}),
            json!({"is_symmetric":true}),
            json!({"exclusive":"peer"}),
            json!({"exclusive":"to","directional":false}),
            json!({"ends":{"peer":["state"]}}),
            json!({"ends":{"from":["member"]}}),
            json!({"directional":true,"ends":{"peer":["member"]}}),
            json!({"arity":"trio"}),
            json!({"see":"inherit"}),
        ] {
            o.payload = bad;
            assert!(validate_new(&o).is_err(), "{}", o.payload);
        }
        o.payload = json!({"directional":true,"exclusive":"from","ends":{"from":["member"],"to":["group"]},"see_messages":"back"});
        assert!(validate_new(&o).is_ok());
    }

    #[test]
    fn relations_v2_decode_and_previously_opaque_replay_plus_v3_inherit() {
        use crate::{identity, model};
        let scope = acct();
        let account = scope.strip_prefix("account:").unwrap();
        let id = |n: u8| new_id(1_790_000_000_000, [n; 10]);

        // 1. Previously opaque v2 patches (see_messages and D-540 Equivalent/Overseer starter templates)
        // now validate, decode and replay cleanly; Duality is NOT a built-in template (D-540).
        let eq_id = identity::stable_id(account, "reltype:equivalent");
        let ov_id = identity::stable_id(account, "reltype:overseer");
        let duality_id = identity::stable_id(account, "reltype:duality");

        let mut eq_v2 = op(
            "reltype.set",
            &scope,
            json!({"arity":"group","directional":false,"transitive":true,"exclusive":false,"priority":30,
                   "template":"equivalent","ends":{"peer":["member"]},"see":"both","act":"both","side":"both",
                   "inseparable":true,"one_shown":"off","see_messages":"both"}),
        );
        eq_v2.entity_id = Some(eq_id.clone());
        eq_v2.v = 2;
        assert!(matches!(validate(&eq_v2), Ok(Known::Yes(_))), "v2 equivalent + see_messages replays");
        assert!(matches!(validate_new(&eq_v2), Ok(Known::Yes(_))), "v2 equivalent + see_messages accepted");

        let mut ov_v2 = op(
            "reltype.set",
            &scope,
            json!({"arity":"group","directional":true,"transitive":false,"exclusive":false,"priority":10,
                   "template":"overseer","ends":{"from":["member"],"to":["member","group"]},"see":"forward",
                   "listed":"forward","see_messages":"forward"}),
        );
        ov_v2.entity_id = Some(ov_id.clone());
        ov_v2.v = 2;
        assert!(matches!(validate_new(&ov_v2), Ok(Known::Yes(_))), "v2 overseer template accepted");

        let mut duality_v2 = op("reltype.set", &scope, json!({"template":"duality"}));
        duality_v2.entity_id = Some(duality_id);
        duality_v2.v = 2;
        assert!(validate_new(&duality_v2).is_err(), "D-540: no built-in Duality template");

        // 2. "inherit" is refused on reltype.set v2 and on relationship.set v2, and accepted on relationship.set v3.
        for inherit_payload in [
            json!({"see":"inherit"}),
            json!({"see":{"forward":true,"back":"inherit"}}),
            json!({"inseparable":"inherit"}),
            json!({"one_shown":"inherit"}),
            json!({"present":"inherit"}),
            json!({"present":{"mentions":"inherit"}}),
            json!({"present":{"mentions":{"forward":true,"back":"inherit"}}}),
        ] {
            let mut rt = op("reltype.set", &scope, inherit_payload.clone());
            rt.v = 2;
            assert!(validate_new(&rt).is_err(), "reltype.set v2 must refuse inherit: {inherit_payload}");

            let mut rel_v2 = op("relationship.set", &scope, inherit_payload.clone());
            rel_v2.v = 2;
            assert!(validate_new(&rel_v2).is_err(), "relationship.set v2 must refuse inherit: {inherit_payload}");

            assert_eq!(patch_version("relationship.set", &inherit_payload), 3, "patch_version selects v3 for inherit");
            let mut rel_v3 = op("relationship.set", &scope, inherit_payload.clone());
            rel_v3.v = 3;
            assert!(
                matches!(validate_new(&rel_v3), Ok(Known::Yes(_))),
                "relationship.set v3 accepts {inherit_payload}"
            );
        }

        // 3. Previously opaque v2 row with see_messages replays cleanly beside a v3 inherit reset.
        let mut row_v2 = op(
            "relationship.set",
            &scope,
            json!({"form":"v2","type_id":ov_id,"ends":[
                {"role":"from","kind":"member","id":id(1)},
                {"role":"to","kind":"member","id":id(2)}
            ],"see_messages":"forward"}),
        );
        row_v2.entity_id = Some(id(10));
        row_v2.id = id(11);
        row_v2.hlc = Hlc::new(10, 0, 1);
        row_v2.v = 2;
        assert!(matches!(validate_new(&row_v2), Ok(Known::Yes(_))));

        let mut row_v3 = op("relationship.set", &scope, json!({"see_messages":"inherit"}));
        row_v3.entity_id = Some(id(10));
        row_v3.id = id(12);
        row_v3.hlc = Hlc::new(20, 0, 1);
        row_v3.v = 3;
        assert!(matches!(validate_new(&row_v3), Ok(Known::Yes(_))));

        let proj = serde_json::to_value(model::project([&ov_v2, &row_v2, &row_v3])).unwrap();
        let cfg = identity::device_config(&proj, account);
        assert!(cfg.types.contains_key(&ov_id));
        assert_eq!(cfg.relations.len(), 1);
        assert_eq!(cfg.relations[0].effects.see_messages, identity::Override::Inherit);
    }

    #[test]
    fn unknown_and_newer_are_opaque() {
        assert_eq!(validate(&op("future.thing", &acct(), json!({}))), Ok(Known::Opaque));
        let mut o = op("member.set", &acct(), json!({"whatever": 1}));
        o.v = 2;
        assert_eq!(validate(&o), Ok(Known::Opaque));
    }

    #[test]
    fn admin_ops_rejected_and_bad_ids() {
        assert_eq!(validate(&op("admin.purge", &acct(), json!({}))), Err(OpError::AdminOnly));
        let mut o = op("member.set", &acct(), json!({}));
        o.id = "nope".into();
        assert!(matches!(validate(&o), Err(OpError::BadId(_))));
        assert!(matches!(validate(&op("member.set", "account:nope", json!({}))), Err(OpError::BadScope(_))));
    }

    #[test]
    fn envelope_json_roundtrip_skips_server_fields() {
        let o = op("member.set", &acct(), json!({"name": "Kai"}));
        let j = serde_json::to_value(&o).unwrap();
        assert!(j.get("seq").is_none());
        assert_eq!(serde_json::from_value::<Op>(j).unwrap(), o);
    }

    #[test]
    fn the_fronting_layers_pref_is_validated() {
        // D-260/§3.2, Astra 9: null or absent is the default; a list is 1–16 unique, non-empty
        // layer ids. An empty selection is refused because it would silently empty the count, the
        // chat-alert pool and `access`.
        let pref = |value: Value| {
            validate_new(&op(
                "pref.set",
                "account:0192f8c2-0000-7000-8000-0000000000a1",
                json!({"device": "", "key": "identity.fronting_layers", "value": value}),
            ))
        };
        assert!(pref(Value::Null).is_ok(), "null reads as the default");
        assert!(pref(json!(["front", "cocon"])).is_ok());
        assert!(pref(json!([])).is_err(), "an empty list is refused");
        assert!(pref(json!(["front", "front"])).is_err(), "a repeat is refused");
        assert!(pref(json!(["front", 3])).is_err(), "a non-string entry is refused");
        assert!(pref(json!(["front", ""])).is_err(), "an empty id is refused");
        let many: Vec<String> = (0..17).map(|n| format!("l{n}")).collect();
        assert!(pref(json!(many)).is_err(), "more than 16 ids is refused");
        let ok: Vec<String> = (0..16).map(|n| format!("l{n}")).collect();
        assert!(pref(json!(ok)).is_ok());
    }

    #[test]
    fn chat_exclude_prefs_are_validated() {
        // D-189/D-264, IDENTITY §3.2/§5.7: chat_exclude:<channel> is null (reset) or a list of
        // non-empty member ids. The channel suffix is non-empty; [] is valid and duplicates are
        // kept as written under the existing list semantics.
        let pref = |key: &str, value: Value| {
            validate_new(&op(
                "pref.set",
                "account:0192f8c2-0000-7000-8000-0000000000a1",
                json!({"device": "", "key": key, "value": value}),
            ))
        };
        assert!(pref("chat_exclude:c1", Value::Null).is_ok(), "null clears");
        assert!(pref("chat_exclude:c1", json!([])).is_ok(), "an empty list is a valid control");
        assert!(pref("chat_exclude:c1", json!(["m1", "m1"])).is_ok(), "duplicates are kept as written");
        assert!(pref("chat_exclude:space:0192f8c2-0000-7000-8000-0000000000b2", json!(["m1", "m2"])).is_ok());
        assert!(
            validate_new(&op(
                "pref.set",
                "account:0192f8c2-0000-7000-8000-0000000000a1",
                json!({"device": "", "key": "chat_exclude:c1"}),
            ))
            .is_ok(),
            "an absent value is the null reset"
        );
        assert!(pref("chat_exclude:", json!([])).is_err(), "an empty channel suffix is refused");
        for bad in [
            json!("m1"),
            json!(3),
            json!(true),
            json!({"m1": true}),
            json!([3]),
            json!([""]),
            json!(["m1", null]),
            json!(["m1", ""]),
        ] {
            assert!(pref("chat_exclude:c1", bad.clone()).is_err(), "bad value {bad}");
        }
    }

    #[test]
    fn message_subject_and_mismatch_follow_projector_rules() {
        let space = format!("space:{}", new_id(1, [9; 10]));
        let other = new_id(1, [8; 10]);
        for kind in [
            "message.edit",
            "message.delete",
            "message.restore",
            "message.pin",
            "message.unpin",
            "message.poll_close",
            "handover.ack",
            "checklist.set",
        ] {
            let o = op(kind, &space, json!({"message_id": other, "target_id": other}));
            assert_eq!(message_subject(&o), o.entity(), "{kind} must resolve to entity");
            assert!(subject_mismatch(&o).is_some(), "{kind} must flag mismatch");
            // Opus 7: entity-keyed kinds return entity unconditionally (never fall back to payload.message_id)
            let mut empty_entity = o.clone();
            empty_entity.entity_id = Some(String::new());
            assert_eq!(message_subject(&empty_entity), Some(""), "{kind} empty entity must not fall back");
            let mut no_entity = o.clone();
            no_entity.entity_id = None;
            assert_eq!(message_subject(&no_entity), None, "{kind} absent entity must not fall back");
        }
        // Hydrogen 7.1: read.* keys strictly on payload.message_id (matching model::read_mark_of)
        let read_no_msg = op("read.mark", &space, json!({}));
        assert_eq!(message_subject(&read_no_msg), None, "read.mark without payload.message_id has no message subject");
        let read_with_msg = op("read.mark", &space, json!({"message_id": other}));
        assert_eq!(message_subject(&read_with_msg), Some(other.as_str()));
        // Reactions key on payload.target_id (unless target_type == "post")
        let react = op("reaction.add", &space, json!({"target_type": "message", "target_id": other}));
        assert_eq!(message_subject(&react), Some(other.as_str()));
        assert!(subject_mismatch(&react).is_none());
        let post_react = op("reaction.add", &space, json!({"target_type": "post", "target_id": other}));
        assert_eq!(message_subject(&post_react), None);
        // Post poll close flags mismatched message_id or post_id
        let pc = op("post.poll_close", &acct(), json!({"message_id": other}));
        assert!(subject_mismatch(&pc).is_some());
    }

    /// IDENTITY §3.2 (I3a): one valid remap, and each of `validate_new`'s refusals on its own.
    #[test]
    fn a_remap_is_checked_one_rule_at_a_time() {
        use crate::identity::lineage::{FULL_NAMES_EVERY_MEMBER, SHARING_LATER};
        let base = json!({
            "effective_at": 100, "scope": "partial",
            "entries": [
                {"id": "e1", "from": ["a"], "to": ["b"], "mode": "replaced", "past": "heirs"},
                {"id": "e2", "from": ["c"], "to": [], "mode": "dormant", "past": "keep"},
            ],
        });
        let check = |payload: &Value| validate_new(&op("remap.create", &acct(), payload.clone()));
        assert!(matches!(check(&base), Ok(Known::Yes(_))), "{:?}", check(&base));
        let with = |path: &[&str], v: Value| {
            let mut p = base.clone();
            let mut at = &mut p;
            for k in &path[..path.len() - 1] {
                at = match k.parse::<usize>() {
                    Ok(i) => &mut at[i],
                    Err(_) => &mut at[*k],
                };
            }
            at[path[path.len() - 1]] = v;
            p
        };
        let refused = |payload: Value, why: &str| match check(&payload) {
            Err(OpError::BadPayload(m)) => assert!(m.contains(why), "{why}: got {m}"),
            other => panic!("{why}: expected a refusal, got {other:?}"),
        };
        // the shape of the record itself
        refused(with(&["colour"], json!("red")), "colour is not a remap field");
        refused(with(&["effective_at"], json!("soon")), "effective_at must be a time");
        refused(with(&["until_at"], json!(100)), "until_at must be a time after effective_at");
        refused(with(&["until_at"], json!(50)), "until_at must be a time after effective_at");
        assert!(check(&with(&["until_at"], json!(101))).is_ok());
        refused(with(&["scope"], json!("most")), "scope must be one of");
        refused(with(&["scope"], json!("local")), "a local remap names the member it is inside");
        assert!(check(&with(&["scope"], json!("local"))).is_err());
        let mut local = with(&["scope"], json!("local"));
        local["root"] = json!("r");
        assert!(check(&local).is_ok(), "local with a root");
        refused(with(&["maintainer"], json!(7)), "maintainer must be a member id");
        // step 1 (§4.11): only us, no note
        refused(with(&["visibility"], json!({"mode": "friends"})), SHARING_LATER);
        refused(with(&["visibility"], json!({"mode": "private", "bucket_ids": []})), SHARING_LATER);
        assert!(check(&with(&["visibility"], json!({"mode": "private"}))).is_ok());
        assert!(check(&with(&["visibility"], Value::Null)).is_ok());
        refused(with(&["note"], json!("for us")), "note comes in a later update");
        // companions: unique ids, at most 5,000
        refused(with(&["companion_ids"], json!(["x", "x"])), "companion_ids must be a list of different op ids");
        let many: Vec<String> = (0..=crate::identity::lineage::MAX_COMPANIONS).map(|i| format!("op{i}")).collect();
        refused(with(&["companion_ids"], json!(many)), "at most 5000 companion ops");
        assert!(check(&with(&["companion_ids"], json!(["x", "y"]))).is_ok());
        // entries: 1 to 500, each with its own id
        refused(with(&["entries"], json!([])), "1 to 500 entries");
        let lots: Vec<Value> = (0..=crate::identity::lineage::MAX_ENTRIES)
            .map(|i| json!({"id": format!("e{i}"), "from": [format!("m{i}")], "to": [], "mode": "unknown", "past": "keep"}))
            .collect();
        refused(with(&["entries"], json!(lots)), "1 to 500 entries");
        refused(with(&["entries", "1", "id"], json!("e1")), "each entry needs its own id");
        refused(with(&["entries", "1", "colour"], json!(1)), "colour is not an entry field");
        // a member in at most one `from`, and once in it
        refused(with(&["entries", "1", "from"], json!(["a"])), "a member is in at most one entry's from");
        refused(with(&["entries", "0", "from"], json!(["a", "a"])), "from must be a list of different member ids");
        refused(with(&["entries", "0", "from"], json!([])), "from must be a list of different member ids");
        // modes, and `to` empty exactly for dormant, unknown and ended, whose `past` is keep
        refused(with(&["entries", "0", "mode"], json!("merged")), "mode must be one of");
        refused(with(&["entries", "0", "past"], json!("all")), "past must be one of");
        refused(with(&["entries", "0", "to"], json!([])), "to is empty exactly for dormant, unknown and ended");
        refused(with(&["entries", "1", "to"], json!(["d"])), "to is empty exactly for dormant, unknown and ended");
        refused(with(&["entries", "1", "past"], json!("heirs")), "past is keep for dormant, unknown and ended");
        let mut ended = with(&["entries", "1", "mode"], json!("ended"));
        assert!(check(&ended).is_ok(), "ended with keep");
        ended["entries"][1]["past"] = json!("both");
        refused(ended, "past is keep for dormant, unknown and ended");
        // entries sharing an heir count it alike (§4.9)
        let mut shared = base.clone();
        shared["entries"][1] =
            json!({"id": "e2", "from": ["c"], "to": ["b"], "mode": "replaced", "past": "heirs", "counts": "split"});
        refused(shared.clone(), "entries that share an heir count it the same way");
        shared["entries"][1]["counts"] = json!("merged");
        assert!(check(&shared).is_ok(), "merged is the default, so the two agree");
        refused(with(&["entries", "0", "handles"], json!("give")), "handles must be one of keep, pass");
        // the server's texts are core's, so web, Android and the server say the same
        assert_eq!(FULL_NAMES_EVERY_MEMBER, "A full remap must name every member.");
        // a reversal: its remap, and exactly `{reversed: bool}`
        let reverse = |payload: Value| validate_new(&op("remap.reverse", &acct(), payload));
        assert!(matches!(reverse(json!({"reversed": true})), Ok(Known::Yes(_))));
        assert!(reverse(json!({"reversed": false})).is_ok());
        for bad in [json!({}), json!({"reversed": "yes"}), json!({"reversed": true, "at": 1})] {
            assert!(matches!(reverse(bad.clone()), Err(OpError::BadPayload(_))), "{bad}");
        }
        let mut no_entity = op("remap.reverse", &acct(), json!({"reversed": true}));
        no_entity.entity_id = None;
        assert_eq!(validate_new(&no_entity), Err(OpError::MissingEntity));
        let mut no_entity = op("remap.create", &acct(), base.clone());
        no_entity.entity_id = None;
        assert_eq!(validate_new(&no_entity), Err(OpError::MissingEntity));
        // an account's record: never in a space
        let space = format!("space:{}", new_id(1, [6; 10]));
        assert!(matches!(validate_new(&op("remap.create", &space, base)), Err(OpError::WrongScope { .. })));
    }
}
