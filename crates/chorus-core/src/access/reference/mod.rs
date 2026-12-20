//! Pure reference evaluator (`docs/ACCESS.md` §3.1).
//!
//! Answers every read, write, receive, notification, export, and gone-notice question by folding
//! the accepted op log plus non-op `Facts` into a [`World`] and evaluating the nine gates
//! (`G0..G8`) in strict §2.1 order without speed shortcuts.

mod blob;
mod effects;
mod gates;
mod journal;
mod notify;
mod world;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::op::{self, Op};

pub use blob::can_read_blob;
pub use effects::{Effects, effects};
pub use gates::{NamedObject, NamedTarget, named_targets, reader_id_fields};
pub use journal::post_readable;
pub use notify::{ExportSet, NotifyPayload, export_set, gone, notify_payload};
pub use world::{
    AccountRecord, AttachmentRecord, BlobFact, BucketRecord, ChannelRecord, DeviceFact, ErasedKind, ErasedRecord,
    Facts, FollowRecord, FollowerFrontViewFact, GuestGrant, HeldInputs, MemberRecord, MessageRecord, OpMeta,
    PollVoteRecord, PostRecord, ProfileRelationshipRecord, PurgeFact, SpaceMemberRecord, SpaceRecord, World,
    valid_message_visibility,
};

/// D-442: maximum nested thread depth allowed above a message. Defined once, in
/// [`crate::identity::access`] (ACCESS-core-cap), and re-exported here so a reference answer and a
/// server answer can never disagree about where the cap is.
pub use crate::identity::access::MAX_THREAD_DEPTH;
pub const TOO_DEEP_CODE: &str = "thread_too_deep";
pub const TOO_DEEP_MESSAGE: &str = "Threads can't nest deeper than 32 levels";
pub const READ_ONLY_CODE: &str = "chat_read_only";
pub const HOLD_RETRY_MS: i64 = 30_000;

/// Pseudo-device id for server-authored ops (`follow.request`, `*.poll_tally`, D-086).
pub const SERVER_DEVICE: &str = crate::server_auth::SERVER_DEVICE;

/// Who asks or writes (§1.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subject {
    pub account: String,
    pub principal: Principal,
    pub is_admin: bool,
}

impl Subject {
    pub fn owner(account: impl Into<String>, is_admin: bool) -> Self {
        Self {
            account: account.into(),
            principal: Principal::Device {
                device_id: "device".into(),
                caps: crate::sync::ALL_CAPS.iter().map(|c| (*c).to_string()).collect(),
            },
            is_admin,
        }
    }
}

/// How the subject authenticated (§1.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Principal {
    /// `caps`: exact capability names the device's core states in `hello.caps` (ENCRYPTION §9.1,
    /// IDENTITY §11.1, D-536), compared with what its account needs via `sync::gates_met`.
    Device {
        device_id: String,
        #[serde(default)]
        caps: Vec<String>,
    },
    ServerDevice,
    Token {
        scopes: Vec<String>,
        own_only: bool,
    },
}

/// Closed list of access actions (§1.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Exist,
    Receive,
    Fetch,
    Find,
    Notify,
    Live,
    Export,
    Speak,
    React,
    Thread,
    Pin,
    Moderate,
    Vote,
    Invite,
    Administer,
    JoinLeave,
}

impl Action {
    pub fn is_read(self) -> bool {
        matches!(
            self,
            Self::Exist | Self::Receive | Self::Fetch | Self::Find | Self::Notify | Self::Live | Self::Export
        )
    }

    pub fn is_write(self) -> bool {
        !self.is_read()
    }
}

/// Every access-checked object (§1.3).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Object {
    Space(String),
    Channel(String),
    Message(String),
    Attachment(String),
    Blob(String),
    Poll(String),
    ReadMark(String),
    Post(String),
    Profile(String),
    Part { owner: String, member: String },
    Server,
    Unknown(String),
    Erased(String),
}

/// Write evaluation mode (§2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Live,
    Replay,
}

/// Gate identifier printed inside [`Answer`] traces (§2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Gate {
    G0Shape,
    G1Standing,
    G2Reach,
    G3Chain,
    G4Item,
    G5Ownership,
    G6State,
    G7Identity,
    G8Right,
    ExportRule,
    BlobRule,
    JournalRule,
}

/// One step recorded while evaluating gates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceStep {
    pub gate: Gate,
    pub passed: bool,
    pub rule: String,
    pub detail: String,
}

/// Decision produced by [`can`] and [`judge_write`] (§1.5).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Deny {
        code: String,
        text: String,
        #[serde(default)]
        unknown: bool,
    },
    Pending {
        code: String,
        text: String,
        retry_after_ms: i64,
    },
}

/// Answer with full gate trace for test diagnostics (§3.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub decision: Decision,
    pub decided_by: Gate,
    pub trace: Vec<TraceStep>,
}

impl Answer {
    pub fn allow(decided_by: Gate, trace: Vec<TraceStep>) -> Self {
        Self { decision: Decision::Allow, decided_by, trace }
    }

    pub fn deny(
        decided_by: Gate,
        code: impl Into<String>,
        text: impl Into<String>,
        unknown: bool,
        trace: Vec<TraceStep>,
    ) -> Self {
        Self { decision: Decision::Deny { code: code.into(), text: text.into(), unknown }, decided_by, trace }
    }

    pub fn pending(
        decided_by: Gate,
        code: impl Into<String>,
        text: impl Into<String>,
        retry_after_ms: i64,
        trace: Vec<TraceStep>,
    ) -> Self {
        Self { decision: Decision::Pending { code: code.into(), text: text.into(), retry_after_ms }, decided_by, trace }
    }

    pub fn is_allowed(&self) -> bool {
        matches!(self.decision, Decision::Allow)
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self.decision, Decision::Deny { unknown: true, .. })
    }

    pub fn code(&self) -> Option<&str> {
        match &self.decision {
            Decision::Allow => None,
            Decision::Deny { code, .. } | Decision::Pending { code, .. } => Some(code),
        }
    }

    pub fn text(&self) -> Option<&str> {
        match &self.decision {
            Decision::Allow => None,
            Decision::Deny { text, .. } | Decision::Pending { text, .. } => Some(text),
        }
    }

    pub fn retry_after_ms(&self) -> Option<i64> {
        match &self.decision {
            Decision::Pending { retry_after_ms, .. } => Some(*retry_after_ms),
            _ => None,
        }
    }
}

impl fmt::Display for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} at {:?}", self.decision, self.decided_by)?;
        for step in &self.trace {
            let mark = if step.passed { "pass" } else { "FAIL" };
            write!(f, "\n  [{mark}] {:?} ({}): {}", step.gate, step.rule, step.detail)?;
        }
        Ok(())
    }
}

/// Evaluate whether `subject` may perform `action` on `object` at committed server time `now`.
pub fn can(w: &World, s: &Subject, a: Action, o: &Object, now: i64) -> Answer {
    gates::eval_can(w, s, a, o, now)
}

/// Judge a write op in `Live` or `Replay` mode at committed server time `now` (§2.11).
pub fn judge_write(w: &World, s: &Subject, op: &Op, mode: Mode, now: i64) -> Answer {
    gates::eval_write(w, s, op, mode, now)
}

/// Whether `account` may receive `op` over sync/catch-up/digest/SSE-op (§3.1, §2.11).
///
/// Checked against the stored state of `subject(op)`, never by the payload's claimed target.
pub fn receives(w: &World, account: &str, op: &Op, now: i64) -> bool {
    let is_admin = w.accounts.get(account).is_some_and(|a| a.is_admin);
    let subj = Subject::owner(account, is_admin);
    let obj = op_receive_object(w, account, op);
    match obj {
        None => {
            // Own-scope or server-wide ops (§1.2, §2.6, Appendix A)
            receive_non_chat_op(w, account, op)
        }
        // D-463: an op naming an erased message syncs to whoever could read what the purge kept
        Some(Object::Erased(id)) => gates::erased_message_receivable(w, &subj, &id, now),
        Some(obj) => can(w, &subj, Action::Receive, &obj, now).is_allowed(),
    }
}

/// Extract the access-checked target id for an op using core's single subject rule (`op::message_subject`).
pub fn subject_id(op: &Op) -> Option<String> {
    if let Some(m) = op::message_subject(op) {
        return Some(m.to_string());
    }
    op.entity().map(str::to_string)
}

/// Map `op` to its [`Object`] in `w` (`Unknown` if unseen, `Erased` if purged).
pub fn subject_object(w: &World, op: &Op) -> Object {
    let Some(id) = subject_id(op) else {
        if op.scope == "server" {
            return Object::Server;
        }
        return Object::Unknown(String::new());
    };
    resolve_id_object(w, op, &id)
}

pub(crate) fn resolve_id_object(w: &World, op: &Op, id: &str) -> Object {
    let k = op.kind.as_str();
    if id.is_empty() {
        return Object::Unknown(String::new());
    }
    if k.starts_with("space.") {
        return classify_space(w, id);
    }
    if k.starts_with("channel.") {
        return classify_channel(w, id);
    }
    if k.starts_with("message.")
        || k.starts_with("reaction.") && op.payload.get("target_type").and_then(Value::as_str) != Some("post")
        || k.starts_with("handover.")
        || k.starts_with("checklist.")
    {
        return classify_message(w, id);
    }
    if k.starts_with("poll.") {
        return classify_poll(w, id);
    }
    if k.starts_with("read.") {
        if w.messages.contains_key(id) {
            return Object::ReadMark(id.to_string());
        }
        if w.erased.contains_key(id) {
            return Object::Erased(id.to_string());
        }
        return Object::Unknown(id.to_string());
    }
    if k.starts_with("attachment.") {
        if w.attachments.contains_key(id) {
            return Object::Attachment(id.to_string());
        }
        return if w.erased.contains_key(id) {
            Object::Erased(id.to_string())
        } else {
            Object::Unknown(id.to_string())
        };
    }
    if k.starts_with("post.")
        || (k.starts_with("reaction.") && op.payload.get("target_type").and_then(Value::as_str) == Some("post"))
    {
        return classify_post(w, id);
    }
    if k.starts_with("emoji.") {
        return Object::Server;
    }
    if w.messages.contains_key(id) {
        Object::Message(id.to_string())
    } else if w.channels.contains_key(id) {
        Object::Channel(id.to_string())
    } else if w.spaces.contains_key(id) {
        Object::Space(id.to_string())
    } else if w.erased.contains_key(id) {
        Object::Erased(id.to_string())
    } else {
        Object::Unknown(id.to_string())
    }
}

pub(crate) fn classify_space(w: &World, id: &str) -> Object {
    if w.spaces.contains_key(id) {
        Object::Space(id.to_string())
    } else if w.erased.contains_key(id) {
        Object::Erased(id.to_string())
    } else {
        Object::Unknown(id.to_string())
    }
}

pub(crate) fn classify_channel(w: &World, id: &str) -> Object {
    if w.channels.contains_key(id) {
        Object::Channel(id.to_string())
    } else if w.erased.contains_key(id) {
        Object::Erased(id.to_string())
    } else {
        Object::Unknown(id.to_string())
    }
}

pub(crate) fn classify_message(w: &World, id: &str) -> Object {
    if w.messages.contains_key(id) {
        Object::Message(id.to_string())
    } else if w.erased.contains_key(id) {
        Object::Erased(id.to_string())
    } else {
        Object::Unknown(id.to_string())
    }
}

pub(crate) fn classify_poll(w: &World, id: &str) -> Object {
    if w.messages.get(id).is_some_and(|m| m.poll.is_some()) || w.posts.get(id).is_some_and(|p| p.poll.is_some()) {
        Object::Poll(id.to_string())
    } else if w.erased.contains_key(id) {
        Object::Erased(id.to_string())
    } else {
        Object::Unknown(id.to_string())
    }
}

pub(crate) fn classify_post(w: &World, id: &str) -> Object {
    if w.posts.contains_key(id) {
        Object::Post(id.to_string())
    } else if w.erased.contains_key(id) {
        Object::Erased(id.to_string())
    } else {
        Object::Unknown(id.to_string())
    }
}

fn op_receive_object(w: &World, account: &str, op: &Op) -> Option<Object> {
    let k = op.kind.as_str();
    if k.starts_with("read.") {
        // read.* never leaves the authoring account (SYNC §4.2, Appendix A)
        if op.account_id.as_deref() != Some(account) {
            return None;
        }
        return op::message_subject(op)
            .map(|id| classify_message(w, id))
            .or_else(|| op.payload.get("channel_id").and_then(Value::as_str).map(|cid| classify_channel(w, cid)));
    }
    if let Some(msg_id) = op::message_subject(op) {
        // Account-scoped poll.vote never leaves the voter's account (D-086)
        if k == "poll.vote" {
            return None;
        }
        // Poll nudge stays in authoring account
        if k == "poll.nudge" {
            return None;
        }
        // Reaction on a post is journal; on message is Message
        if k.starts_with("reaction.") && op.payload.get("target_type").and_then(Value::as_str) == Some("post") {
            let target = op.payload.get("target_id").and_then(Value::as_str).unwrap_or("");
            return Some(classify_post(w, target));
        }
        return Some(classify_message(w, msg_id));
    }
    if k.starts_with("channel.") {
        return Some(classify_channel(w, op.entity().unwrap_or("")));
    }
    if k.starts_with("space.") {
        let sid = op.entity().unwrap_or("");
        // Own `space.leave` returns to its author even as the last op of the scope (§2.6, §4.5).
        if k == "space.leave" && op.account_id.as_deref() == Some(account) {
            return None;
        }
        // A guest only receives the space's name (`space.create` / `space.set`), never membership or
        // other space-wide ops (§2.6).
        if !matches!(k, "space.create" | "space.set")
            && !w
                .spaces
                .get(sid)
                .is_some_and(|sp| sp.owner == account || sp.members.get(account).is_some_and(|m| m.is_present))
        {
            return None;
        }
        return Some(classify_space(w, sid));
    }
    if k.starts_with("attachment.") {
        let aid = op.entity().unwrap_or("");
        return Some(if w.attachments.contains_key(aid) {
            Object::Attachment(aid.to_string())
        } else {
            Object::Unknown(aid.to_string())
        });
    }
    None
}

fn receive_non_chat_op(w: &World, account: &str, op: &Op) -> bool {
    let k = op.kind.as_str();
    // Never receive purged / invalid ops? Wait: server digest & visibility filters purged ops out because
    // project drops invalid ops; `op_visible_to` in visibility.rs returns `false` if op is not in a visible target or purged?
    // Actually let's match server: account scope / server scope / own space.leave / poll_tally.
    if op::validate(op).is_err() {
        return false;
    }
    match &op.scope {
        s if s == "server" => k.starts_with("emoji."),
        s if s.starts_with("account:") => s.strip_prefix("account:") == Some(account),
        s if s.starts_with("space:") => {
            let sid = s.strip_prefix("space:").unwrap_or("");
            if k == "space.leave" && op.account_id.as_deref() == Some(account) {
                return w.spaces.contains_key(sid) && w.accounts.get(account).is_some_and(|a| a.exists);
            }
            false
        }
        _ => false,
    }
}

pub(crate) fn perm_list(v: Option<&Value>) -> BTreeSet<String> {
    v.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

/// Is this op a purge tombstone? `chorus_core::op::is_purged` is the one rule (D-443): the
/// reference reads the same payload marker the server and the projector do, so "erased" can never
/// mean two different things across the two implementations.
pub(crate) fn is_purged_op(op: &Op) -> bool {
    crate::op::is_purged(&op.payload)
}
