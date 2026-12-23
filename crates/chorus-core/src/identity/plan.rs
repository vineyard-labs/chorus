//! A remap's plan (`remap.create` v2) and the server's record of unpacking it (`remap.unpacked`).
//!
//! Under `ident3` a remap no longer writes its archives, handle moves, group additions and moves to
//! Trash as ops of their own beside the header. It carries them as a **plan**, and the server
//! writes them, once, when the remap first applies (D-548, IDENTITY §3.2). This module owns the
//! two shapes, checked on every device and at ingest through `op::validate_new`:
//!
//! - `plan: {edits: [{kind, entity_id, payload}], trash: [target op ids]}`, with at most
//!   [`MAX_EDITS`] edits and [`MAX_TRASH`] targets. **No ids in the plan**: the server derives each
//!   entry's op id, so no device mints one. Heirs (`member.create`) stay ordinary ops listed in
//!   `companion_ids`, and nothing in the plan may be named there too.
//! - `remap.unpacked {remap_op_id, part, outcomes: [{index, result, why}]}`: server-only, codes only
//!   (no handle, no name, no text), so a purge leaves no copy of anything in it.
//!
//! Pure as the rest of core.

use crate::map::Set as BTreeSet;

use serde_json::{Map, Value};

use crate::id::is_valid_id;

/// At most this many edits in one plan (owner decision 3's default, D-548).
pub const MAX_EDITS: usize = 250;
/// At most this many switches moved to Trash by one plan (owner decision 3's default, D-548).
pub const MAX_TRASH: usize = 5000;
/// The edits a plan may carry.
pub const EDIT_KINDS: &[&str] = &["member.archive", "handle.move", "group.add_member"];
/// The two parts a plan is unpacked in, each closed by its own `remap.unpacked`.
pub const PARTS: &[&str] = &["edits", "trash"];
/// What became of an entry the server did not make.
pub const RESULTS: &[&str] = &["superseded", "refused"];
/// Why, as a code: the devices build the words.
pub const WHYS: &[&str] = &["taken", "deleted", "gone", "id_taken", "unprocessable"];

const PLAN_FIELDS: &[&str] = &["edits", "trash"];
const EDIT_FIELDS: &[&str] = &["kind", "entity_id", "payload"];
const UNPACKED_FIELDS: &[&str] = &["remap_op_id", "part", "outcomes"];
const OUTCOME_FIELDS: &[&str] = &["index", "result", "why"];

fn keys_within(obj: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), String> {
    match obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(format!("{k} is not a {what} field")),
        None => Ok(()),
    }
}

fn id_of<'a>(v: Option<&'a Value>, what: &str) -> Result<&'a str, String> {
    v.and_then(Value::as_str).filter(|s| is_valid_id(s)).ok_or_else(|| format!("{what} must be an id"))
}

fn id_at<'a>(obj: &'a Map<String, Value>, key: &str, what: &str) -> Result<&'a str, String> {
    id_of(obj.get(key), what)
}

/// The ids one edit names, and the key that makes two edits the same edit (a member archived
/// twice, a member added to a group twice, a handle moved twice).
fn edit_rules(e: &Value) -> Result<(Vec<&str>, String), String> {
    let Some(e) = e.as_object() else { return Err("each plan edit must be a JSON object".into()) };
    keys_within(e, EDIT_FIELDS, "plan edit")?;
    let kind = e.get("kind").and_then(Value::as_str).unwrap_or_default();
    if !EDIT_KINDS.contains(&kind) {
        return Err(format!("a plan edit's kind is one of {}", EDIT_KINDS.join(", ")));
    }
    let payload = match e.get("payload") {
        None | Some(Value::Null) => None,
        Some(Value::Object(p)) => Some(p),
        Some(_) => return Err("a plan edit's payload must be a JSON object".into()),
    };
    let field = |key: &str| payload.and_then(|p| p.get(key));
    let within = |allowed: &[&str], what: &str| payload.map_or(Ok(()), |p| keys_within(p, allowed, what));
    match kind {
        "member.archive" => {
            let member = id_at(e, "entity_id", "an archive's entity_id")?;
            within(&[], "member.archive")?;
            Ok((vec![member], format!("archive {member}")))
        }
        "group.add_member" => {
            let group = id_at(e, "entity_id", "a group addition's entity_id")?;
            within(&["member_id"], "group.add_member")?;
            let member = id_of(field("member_id"), "a group addition's member_id")?;
            Ok((vec![group, member], format!("group {group} {member}")))
        }
        _ => {
            // `handle.move` is intent (D-548): the server rebases it on the rows it finds, so it
            // names no entity of its own
            if e.get("entity_id").is_some_and(|v| !v.is_null()) {
                return Err("a handle move has no entity_id".into());
            }
            within(&["handle", "from", "to"], "handle.move")?;
            let handle = field("handle").and_then(Value::as_str).filter(|h| crate::handles::valid_claim(h));
            let Some(handle) = handle else { return Err(crate::handles::INVALID_CLAIM.into()) };
            let from = id_of(field("from"), "a handle move's from")?;
            let to = id_of(field("to"), "a handle move's to")?;
            if from == to {
                return Err("a handle move goes from one member to another".into());
            }
            Ok((vec![from, to], format!("handle {handle}")))
        }
    }
}

fn plan_rules(plan: &Value, companions: &[&str]) -> Result<(), String> {
    let Some(plan) = plan.as_object() else { return Err("a remap's plan must be a JSON object".into()) };
    keys_within(plan, PLAN_FIELDS, "plan")?;
    let list = |key: &str| match plan.get(key) {
        None | Some(Value::Null) => Ok(&[][..]),
        Some(Value::Array(a)) => Ok(a.as_slice()),
        Some(_) => Err(format!("a plan's {key} must be a list")),
    };
    let (edits, trash) = (list("edits")?, list("trash")?);
    if edits.len() > MAX_EDITS {
        return Err(format!("a remap's plan has at most {MAX_EDITS} edits"));
    }
    if trash.len() > MAX_TRASH {
        return Err(format!("a remap's plan moves at most {MAX_TRASH} switches to Trash"));
    }
    let companions: BTreeSet<&str> = companions.iter().copied().collect();
    let named_twice = |id: &str| companions.contains(id);
    let mut same = BTreeSet::new();
    for e in edits {
        let (ids, key) = edit_rules(e)?;
        if ids.into_iter().any(named_twice) {
            return Err("a plan edit names an op or member listed in companion_ids".into());
        }
        if !same.insert(key) {
            return Err("a plan lists the same edit twice".into());
        }
    }
    let mut targets = BTreeSet::new();
    for t in trash {
        let Some(t) = t.as_str().filter(|t| is_valid_id(t)) else {
            return Err("a plan's trash is a list of op ids".into());
        };
        if named_twice(t) {
            return Err("a plan moves to Trash an op listed in companion_ids".into());
        }
        if !targets.insert(t) {
            return Err("a plan moves the same switch to Trash twice".into());
        }
    }
    Ok(())
}

/// Why a remap's `plan` can't be stored, or `None` (D-548). `companions` is the header's own
/// `companion_ids`, which the plan may not overlap.
pub fn plan_problem(plan: &Value, companions: &[&str]) -> Option<String> {
    plan_rules(plan, companions).err()
}

fn unpacked_rules(payload: &Value) -> Result<(), String> {
    let Some(p) = payload.as_object() else { return Err("remap.unpacked must be a JSON object".into()) };
    keys_within(p, UNPACKED_FIELDS, "remap.unpacked")?;
    id_at(p, "remap_op_id", "remap_op_id")?;
    if !p.get("part").and_then(Value::as_str).is_some_and(|s| PARTS.contains(&s)) {
        return Err(format!("part must be one of {}", PARTS.join(", ")));
    }
    let Some(outcomes) = p.get("outcomes").and_then(Value::as_array) else {
        return Err("outcomes must be a list".into());
    };
    if outcomes.len() > MAX_TRASH {
        return Err(format!("a part has at most {MAX_TRASH} entries"));
    }
    let mut seen = BTreeSet::new();
    for o in outcomes {
        let Some(o) = o.as_object() else { return Err("each outcome must be a JSON object".into()) };
        keys_within(o, OUTCOME_FIELDS, "remap.unpacked outcome")?;
        match o.get("index").and_then(Value::as_u64) {
            Some(i) if i < MAX_TRASH as u64 && seen.insert(i) => {}
            _ => return Err("each outcome names its own entry index".into()),
        }
        // a refused entry says why; a superseded one was changed later by the person, nothing more
        match (o.get("result").and_then(Value::as_str), o.get("why")) {
            (Some("superseded"), None) => {}
            (Some("refused"), Some(why)) if why.as_str().is_some_and(|s| WHYS.contains(&s)) => {}
            (Some("refused"), _) => return Err(format!("why must be one of {}", WHYS.join(", "))),
            (Some("superseded"), Some(_)) => return Err("a superseded entry has no why".into()),
            _ => return Err(format!("result must be one of {}", RESULTS.join(", "))),
        }
    }
    Ok(())
}

/// Why a `remap.unpacked` payload can't be stored, or `None` (D-548): codes only, never text.
pub fn unpacked_problem(payload: &Value) -> Option<String> {
    unpacked_rules(payload).err()
}

#[cfg(test)]
mod tests;
