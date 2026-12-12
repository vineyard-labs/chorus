//! `access::subject` (`docs/ACCESS.md` §2.4, §4.1, K1): what an op is about, answered once. Every
//! read and write rule asks here instead of reading an op's payload keys itself.

use chorus_core::op::Op;
use serde_json::Value;

/// The message an op acts on (`chorus_core::op::message_subject`, D3 r7 Group A, tightened on D3
/// `2ffe8e30`): the entity for entity-keyed kinds, the projector's key for set kinds (a reaction's
/// `target_type`/`target_id`, a read mark's `message_id`), no fallback. Formerly
/// `perms::message_target` and the keys `visibility::visible_with` read.
pub fn of(o: &Op) -> Option<&str> {
    chorus_core::op::message_subject(o)
}

/// The parent message a `channel.*` op names for its thread (`parent_message_id`), the one
/// structural key a thread's chain starts from (D-123: create-only; later channel ops find it in
/// the projection). `None` for a root channel and for every kind outside `channel.*`.
pub fn thread_parent(o: &Op) -> Option<&str> {
    if !o.kind.starts_with("channel.") {
        return None;
    }
    o.payload.get("parent_message_id").and_then(Value::as_str)
}
