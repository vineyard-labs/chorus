//! Candidate write effects via LWW entity history fold (`docs/ACCESS.md` §2.11).
//!
//! Computes `world' = fold(world, op)` over the entity's op log using [`crate::model`] and diffs
//! newly added permissions (`attach`, `poll`, `aside`), stored attributed units, and thread depth.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::access::reference::{World, world::op_received_at};
use crate::model::{message_attribution, project};
use crate::op::{self, Op};

/// Newly added permission bits and stored speakers when folding `op` over entity history (§2.11).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Effects {
    pub attach: bool,
    pub poll: bool,
    pub aside: bool,
    pub added_perms: BTreeSet<String>,
    pub attribution: Vec<Vec<String>>,
    pub thread_depth: Option<usize>,
}

/// Fold `op` onto `subject(op)`'s existing op history and return the resulting diff/attribution (§2.11).
pub fn effects(w: &World, op: &Op) -> Effects {
    let k = op.kind.as_str();
    let mut out = Effects::default();
    if matches!(k, "message.send" | "message.forward" | "message.edit") {
        let Some(id) = op.entity() else { return out };
        let existing = w.entity_ops.get(&("message".into(), id.to_string())).map(Vec::as_slice).unwrap_or(&[]);
        let before_ops = existing.iter().filter(|o| is_message_row_op(o));
        let before_proj = project(before_ops);
        let before = before_proj.row("message", id);

        let after_ops = existing.iter().chain(std::iter::once(op)).filter(|o| is_message_row_op(o));
        let after_proj = project(after_ops);
        let Some(after) = after_proj.row("message", id) else { return out };

        let has_attach = |row: Option<&crate::model::Row>| -> bool {
            row.and_then(|r| r.fields.get("attachments")).and_then(Value::as_array).is_some_and(|a| !a.is_empty())
        };
        let has_poll = |row: Option<&crate::model::Row>| -> bool {
            row.and_then(|r| r.fields.get("poll")).is_some_and(|v| !v.is_null())
        };
        let is_public = |row: Option<&crate::model::Row>| -> bool {
            match row.and_then(|r| r.fields.get("visibility")) {
                None | Some(Value::Null) => true,
                Some(v) => v.get("mode").and_then(Value::as_str) == Some("all"),
            }
        };

        out.attach = !has_attach(before) && has_attach(Some(after));
        out.poll = !has_poll(before) && has_poll(Some(after));
        // Only check aside when `before` didn't exist or was public and `after` is non-public
        out.aside = is_public(before) && !is_public(Some(after));
        out.attribution = message_attribution(&after.fields);

        if matches!(k, "message.send" | "message.forward") {
            out.added_perms.insert("send".into());
        }
        if out.attach {
            out.added_perms.insert("attach".into());
        }
        if out.poll {
            out.added_perms.insert("poll".into());
        }
        if out.aside {
            out.added_perms.insert("aside".into());
        }
        return out;
    }

    if matches!(k, "reaction.add" | "reaction.remove") {
        let member = op.payload.get("member_id").and_then(Value::as_str).filter(|s| !s.is_empty());
        out.attribution = vec![member.map(str::to_string).into_iter().collect()];
        out.added_perms.insert("react".into());
        return out;
    }

    if k == "channel.create"
        && let Some(parent) = op.payload.get("parent_message_id").and_then(Value::as_str)
    {
        if let Some(depth) = chain_channel_count(w, parent) {
            out.thread_depth = Some(depth + 1);
        }
        out.added_perms.insert("thread".into());
        return out;
    }

    let _ = op_received_at;
    out
}

fn is_message_row_op(o: &Op) -> bool {
    op::spec(&o.kind)
        .is_some_and(|s| s.table == "message" && s.action != op::Action::SetAdd && s.action != op::Action::SetRemove)
}

fn chain_channel_count(w: &World, parent_msg: &str) -> Option<usize> {
    let mut cur_ch = w.messages.get(parent_msg)?.channel_id.clone()?;
    let mut seen = BTreeSet::new();
    let mut count = 0usize;
    loop {
        let ch = w.channels.get(&cur_ch)?;
        if ch.kind.as_deref() != Some("thread") {
            return Some(count + 1);
        }
        if !seen.insert(cur_ch.clone()) || count >= super::MAX_THREAD_DEPTH {
            return Some(count + 1);
        }
        count += 1;
        let pm = ch.parent_message_id.as_deref()?;
        cur_ch = w.messages.get(pm)?.channel_id.clone()?;
    }
}
