//! Nine access gates in §2.1 order (`docs/ACCESS.md` §2.1–§2.14).
//!
//! ```text
//! G0 Shape -> G1 Standing -> G2 Reach -> G3 Chain -> G4 Item -> G5 Ownership -> G6 State -> G7 Identity -> G8 Right
//! ```
//!
//! Each gate is one focused function citing its governing decisions; never reordered, never
//! short-circuited for speed.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::access::reference::blob::{can_read_attachment, can_read_blob, may_name_blob};
use crate::access::reference::effects::{Effects, effects};
use crate::access::reference::journal::{member_profile_open, member_profile_part, post_readable};
use crate::access::reference::{
    Action, Answer, ChannelRecord, ErasedKind, ErasedRecord, Gate, HOLD_RETRY_MS, MAX_THREAD_DEPTH, Mode, Object,
    Principal, READ_ONLY_CODE, SERVER_DEVICE, SpaceRecord, Subject, TOO_DEEP_CODE, TOO_DEEP_MESSAGE, TraceStep, World,
    classify_channel, classify_message, subject_id, valid_message_visibility,
};
use crate::emoji;
use crate::front::SubjectType;
use crate::front_history::{Action as FrontHistAction, Change as FrontChange, Event as FrontEvent};
use crate::handles;
use crate::handover;
use crate::identity::access::{self as id_access, Kept};
use crate::op::{self, Known, Op, Scope};
use crate::perms::{self, Level as PermLevel, Levels, Place, SPACE_ONLY};
use crate::poll;
use crate::restore;

pub(crate) fn eval_can(w: &World, s: &Subject, a: Action, o: &Object, now: i64) -> Answer {
    let mut trace = Vec::new();
    if a == Action::Export {
        return eval_export(w, s, o, trace);
    }
    match o {
        Object::Blob(hash) => return can_read_blob(w, s, hash, now),
        Object::Attachment(id) => return can_read_attachment(w, s, id, a, now),
        Object::Post(id) => return eval_post(w, s, a, id, trace),
        Object::Profile(id) => return eval_profile(w, s, id, trace),
        Object::Part { owner, member } => return eval_part(w, s, owner, member, trace),
        _ => {}
    }

    let resolved = resolve_object_target(w, o);
    if !g0_shape(w, &resolved, &mut trace) {
        return Answer::deny(Gate::G0Shape, "forbidden", no_such_text(&resolved), true, trace);
    }
    if !g1_standing(w, s, a, &resolved, &mut trace) {
        return Answer::deny(Gate::G1Standing, "forbidden", "not allowed by principal standing", false, trace);
    }
    if !g2_reach(w, s, &resolved, &mut trace) {
        return Answer::deny(Gate::G2Reach, "forbidden", no_such_text(&resolved), true, trace);
    }
    let chain = match g3_chain(w, s, a, &resolved, now, &mut trace) {
        Ok(c) => c,
        Err(unknown) => return Answer::deny(Gate::G3Chain, "forbidden", no_such_text(&resolved), unknown, trace),
    };
    if !g4_item(w, s, a, &resolved, now, &mut trace) {
        let unknown = !matches!(resolved, ResolvedTarget::Space(_));
        return Answer::deny(Gate::G4Item, "forbidden", no_such_text(&resolved), unknown, trace);
    }
    if let Err((code, text, unknown)) = g6_state_read(w, a, &resolved, chain.as_ref(), &mut trace) {
        return Answer::deny(Gate::G6State, code, text, unknown, trace);
    }
    if !g7_identity_read(w, s, a, &resolved, now, &mut trace) {
        return Answer::deny(Gate::G7Identity, "forbidden", no_such_text(&resolved), true, trace);
    }
    if !g8_right_read(w, s, a, &resolved, &mut trace) {
        return Answer::deny(Gate::G8Right, "forbidden", "opt-in required", false, trace);
    }
    Answer::allow(Gate::G8Right, trace)
}

pub(crate) fn eval_write(w: &World, s: &Subject, op: &Op, mode: Mode, now: i64) -> Answer {
    let mut trace = Vec::new();
    let restoring = mode == Mode::Replay && w.facts.restore_open_at(now);
    let preserved = restoring && op.account_id.is_some() && op.occurred_at.is_some();
    let author = if preserved { op.account_id.as_deref().unwrap_or(&s.account) } else { s.account.as_str() };

    if let Err((code, text)) = g1_seal_gate(w, s, &mut trace) {
        return Answer::deny(Gate::G1Standing, code, text, false, trace);
    }
    // IDENTITY §11.2: below the level the only final refusal is "update first", whichever rule says it
    let below = !preserved && below_level(w, s);
    if !below || below_level_may_write(s, op) {
        let answer = eval_write_judged(w, s, author, op, preserved, now, trace);
        if !below || !matches!(answer.decision, super::Decision::Deny { .. }) {
            return answer;
        }
        trace = answer.trace;
    }
    let (gate, text) = (Gate::G1Standing, crate::sync::UPGRADE_LEVEL_TEXT);
    trace.push(TraceStep { gate, passed: false, rule: "upgrade_required".into(), detail: text.into() });
    Answer::deny(gate, "upgrade_required", text.to_string(), false, trace)
}

/// What [`eval_write`] asks once the device itself may write.
fn eval_write_judged(
    w: &World,
    s: &Subject,
    author: &str,
    op: &Op,
    preserved: bool,
    now: i64,
    mut trace: Vec<TraceStep>,
) -> Answer {
    if let Err((code, text)) = g0_write_shape(w, author, op, preserved, now, &mut trace) {
        return Answer::deny(Gate::G0Shape, code, text, false, trace);
    }
    if let Err((code, text)) = g0_write_pending_blob(w, author, op, preserved, now, &mut trace) {
        return Answer::pending(Gate::G0Shape, code, text, HOLD_RETRY_MS, trace);
    }
    if let Err((code, text)) = g1_write_standing(w, s, author, op, preserved, &mut trace) {
        return Answer::deny(Gate::G1Standing, code, text, false, trace);
    }

    if preserved {
        if let Err((code, text)) = g5_keys(w, s, author, op, preserved, &mut trace) {
            return Answer::deny(Gate::G5Ownership, code, text, false, trace);
        }
        return eval_write_replay(w, author, op, &mut trace);
    }

    let targets = write_targets(w, op);
    let mut erased_ancestors: Vec<(ErasedRecord, String)> = Vec::new();
    if let Some(early) = g2_to_g4_write_targets(w, s, op, &targets, now, &mut erased_ancestors, &mut trace) {
        return early;
    }

    if let Err((code, text)) = g5_ownership(w, author, op, now, &mut trace) {
        return Answer::deny(Gate::G5Ownership, code, text, false, trace);
    }
    if let Err((code, text)) = g5_keys(w, s, author, op, preserved, &mut trace) {
        return Answer::deny(Gate::G5Ownership, code, text, false, trace);
    }

    let eff = effects(w, op);
    if let Err((code, text)) = g6_state_write(w, op, &erased_ancestors, &mut trace) {
        return Answer::deny(Gate::G6State, code, text, false, trace);
    }
    if let Err((code, text)) = g7_identity_write(w, author, op, &eff, now, &mut trace) {
        return Answer::deny(Gate::G7Identity, code, text, false, trace);
    }
    if let Err((code, text)) = g8_right_write(w, author, op, &eff, now, &mut trace) {
        return Answer::deny(Gate::G8Right, code, text, false, trace);
    }
    Answer::allow(Gate::G8Right, trace)
}

fn eval_write_replay(w: &World, author: &str, op: &Op, trace: &mut Vec<TraceStep>) -> Answer {
    // §2.2 Restore replay skips holds, create-only, authorship, and G6-G8.
    // Re-runs G5 same-space and reference checks (`foreign_scope`, `foreign_reference`, `related_write_allowed`).
    if let Err((code, text)) = g5_replay_checks(w, author, op, true, trace) {
        return Answer::deny(Gate::G5Ownership, code, text, false, trace.clone());
    }
    trace.push(TraceStep {
        gate: Gate::G8Right,
        passed: true,
        rule: "replay_pass".into(),
        detail: "restore replay admitted without G6-G8".into(),
    });
    Answer::allow(Gate::G8Right, trace.clone())
}

// ─── Target resolution helpers ───────────────────────────────────────────────

#[derive(Clone, Debug)]
enum ResolvedTarget<'a> {
    Space(&'a SpaceRecord),
    Channel(&'a ChannelRecord),
    Message(&'a crate::access::reference::MessageRecord, &'a ChannelRecord),
    Poll(&'a crate::access::reference::MessageRecord, &'a ChannelRecord),
    ReadMark(&'a crate::access::reference::MessageRecord, &'a ChannelRecord),
    Server,
    Unknown,
    Erased,
    Damaged,
}

struct ChainWalk<'a> {
    space: &'a SpaceRecord,
    root: &'a ChannelRecord,
    hops: Vec<&'a ChannelRecord>,
    ancestors: Vec<&'a crate::access::reference::MessageRecord>,
}

enum ChainError<'a> {
    Unknown,
    Damaged,
    ErasedAncestor {
        resolved_root: Option<(&'a ChannelRecord, &'a SpaceRecord)>,
        hops: Vec<&'a ChannelRecord>,
        ancestors: Vec<&'a crate::access::reference::MessageRecord>,
        erased: Vec<(&'a ErasedRecord, Option<String>)>,
    },
}

fn resolve_object_target<'a>(w: &'a World, o: &Object) -> ResolvedTarget<'a> {
    match o {
        Object::Space(id) => match w.spaces.get(id) {
            Some(sp) => ResolvedTarget::Space(sp),
            None if w.erased.contains_key(id) => ResolvedTarget::Erased,
            None => ResolvedTarget::Unknown,
        },
        Object::Channel(id) => match w.channels.get(id) {
            Some(ch) => ResolvedTarget::Channel(ch),
            None if w.erased.contains_key(id) => ResolvedTarget::Erased,
            None => ResolvedTarget::Unknown,
        },
        Object::Message(id) => resolve_msg_backed(w, id, ResolvedTarget::Message),
        Object::Poll(id) => match w.messages.get(id) {
            Some(m) if m.poll.is_some() => match m.channel_id.as_deref().and_then(|cid| w.channels.get(cid)) {
                Some(ch) => ResolvedTarget::Poll(m, ch),
                None => ResolvedTarget::Damaged,
            },
            Some(_) => ResolvedTarget::Unknown,
            None if w.erased.contains_key(id) => ResolvedTarget::Erased,
            None => ResolvedTarget::Unknown,
        },
        Object::ReadMark(id) => resolve_msg_backed(w, id, ResolvedTarget::ReadMark),
        Object::Server => ResolvedTarget::Server,
        Object::Unknown(_) => ResolvedTarget::Unknown,
        Object::Erased(_) => ResolvedTarget::Erased,
        _ => ResolvedTarget::Unknown,
    }
}

fn resolve_msg_backed<'a>(
    w: &'a World,
    id: &str,
    build: impl FnOnce(&'a crate::access::reference::MessageRecord, &'a ChannelRecord) -> ResolvedTarget<'a>,
) -> ResolvedTarget<'a> {
    match w.messages.get(id) {
        Some(m) => match m.channel_id.as_deref().filter(|s| !s.is_empty()).and_then(|cid| w.channels.get(cid)) {
            Some(ch) => build(m, ch),
            None => ResolvedTarget::Damaged,
        },
        None if w.erased.contains_key(id) => ResolvedTarget::Erased,
        None => ResolvedTarget::Unknown,
    }
}

// ─── G0 Shape (§2.4, D-119, D-123, D-442, D-446) ───────────────────────────────

/// **G0 Shape** (D-119, D-123, D-442, D-446): Well-formed payload/subject and undamaged stored
/// object; never inspects hidden/unknown cross-channel targets (deferred to G5 after G2-G4).
fn g0_shape(w: &World, target: &ResolvedTarget<'_>, trace: &mut Vec<TraceStep>) -> bool {
    let ok = match target {
        ResolvedTarget::Unknown | ResolvedTarget::Erased | ResolvedTarget::Damaged => false,
        ResolvedTarget::Space(sp) => valid_json_roles(&sp.roles),
        ResolvedTarget::Channel(ch) => channel_row_healthy(w, ch),
        ResolvedTarget::Message(m, ch) | ResolvedTarget::Poll(m, ch) | ResolvedTarget::ReadMark(m, ch) => {
            channel_row_healthy(w, ch) && valid_message_visibility(m.visibility.as_ref())
        }
        ResolvedTarget::Server => true,
    };
    trace.push(TraceStep {
        gate: Gate::G0Shape,
        passed: ok,
        rule: "g0_shape".into(),
        detail: if ok { "object shape valid".into() } else { "unknown, erased, or damaged object".into() },
    });
    ok
}

fn channel_row_healthy(w: &World, ch: &ChannelRecord) -> bool {
    let Some(sid) = ch.space_id.as_deref().filter(|s| !s.is_empty()) else { return false };
    if !w.spaces.contains_key(sid) {
        return false;
    }
    if ch.kind.as_deref() == Some("thread") && ch.parent_message_id.as_deref().is_none_or(str::is_empty) {
        return false;
    }
    if let Some(mids) = &ch.member_ids
        && !mids.is_null()
        && !mids.as_array().is_some_and(|a| a.iter().all(Value::is_string))
    {
        return false;
    }
    true
}

fn valid_json_roles(v: &Value) -> bool {
    v.is_null() || v.is_array()
}

/// **G0 Write Shape** (D-119, D-123, D-446): `op::validate_new`/`validate`, `subject_mismatch`,
/// account-entity first-scope lock, foreign speakers/refs, front ownership, relationships, handles.
fn g0_write_shape(
    w: &World,
    author: &str,
    op: &Op,
    preserved: bool,
    _now: i64,
    trace: &mut Vec<TraceStep>,
) -> Result<(), (&'static str, String)> {
    let checked = if preserved { op::validate_restored(op) } else { op::validate_new(op) };
    if let Err(e) = checked {
        return record_write_fail(trace, Gate::G0Shape, "validate", e.code(), e.to_string());
    }
    // E2a (ENCRYPTION §4.8, §4.9 "Algorithm checks"): a key record's own shape, the server's
    // `keys::shape`, in both modes, before anything reads stored state
    if let Err(r) = crate::keys::records::shape(&op.kind, op.scope.strip_prefix("account:").unwrap_or(""), &op.payload)
    {
        return record_write_fail(trace, Gate::G0Shape, "key_shape", r.code, r.message);
    }
    if !preserved && let Some(why) = op::subject_mismatch(op) {
        return record_write_fail(
            trace,
            Gate::G0Shape,
            "subject_mismatch",
            "bad_request",
            format!("invalid payload: {why}"),
        );
    }
    // Check D-003 early on `member.archive`/`member.delete` (account kind, even if member unprojected)
    if !preserved
        && matches!(op.kind.as_str(), "member.archive" | "member.delete")
        && w.accounts.get(author).is_some_and(|a| a.kind == "person")
    {
        return record_write_fail(
            trace,
            Gate::G0Shape,
            "d003_self_member",
            "forbidden",
            "a person's self profile must stay active".into(),
        );
    }
    if let Some(why) = check_front_write_ownership(w, author, op) {
        return record_write_fail(trace, Gate::G0Shape, "front_ownership", "forbidden", why);
    }
    // Defer `message` / `channel` entity foreign-scope check to G5 when op is in an existing space (§2.4, §2.9),
    // skip `post.poll_close` in Live mode so readability/hold and poll-close ownership answer first
    // without leaking private/purged post existence (A.4, §2.3), and defer server-only kinds so G1
    // refuses client pushes before any target lookup (no Live existence oracle).
    let defer_space_entity = op.scope.starts_with("space:")
        && (op.kind.starts_with("message.")
            || op.kind.starts_with("channel.")
            || matches!(op.kind.as_str(), "handover.ack" | "checklist.set"))
        && w.spaces.contains_key(op.scope.strip_prefix("space:").unwrap_or(""));
    let defer_post_poll_close = !preserved && op.kind == "post.poll_close";
    let defer_server_only = crate::server_auth::SERVER_ONLY_KINDS.contains(&op.kind.as_str());
    if !defer_space_entity
        && !defer_post_poll_close
        && !defer_server_only
        && let Some(why) = check_foreign_scope(w, op)
    {
        return record_write_fail(trace, Gate::G0Shape, "foreign_scope", "forbidden", why);
    }
    if let Some(why) = check_account_entity_refs(w, author, op) {
        return record_write_fail(trace, Gate::G0Shape, "foreign_reference", "forbidden", why);
    }
    let defer_msg_owner = op.scope.starts_with("space:")
        && matches!(op.kind.as_str(), "message.send" | "message.forward")
        && w.spaces.contains_key(op.scope.strip_prefix("space:").unwrap_or(""));
    if !preserved
        && !defer_msg_owner
        && let Some(why) = check_foreign_item_owner(w, author, op)
    {
        return record_write_fail(trace, Gate::G0Shape, "foreign_item", "forbidden", why);
    }
    if let Some(why) = check_foreign_speaker(w, author, op) {
        return record_write_fail(trace, Gate::G0Shape, "foreign_speaker", "forbidden", why);
    }
    if let Some(why) = check_relationship_target(w, author, op) {
        return record_write_fail(trace, Gate::G0Shape, "relationship_target", "forbidden", why);
    }
    if let Some(why) = check_handle_conflict(w, author, op) {
        return record_write_fail(trace, Gate::G0Shape, "handle_conflict", "conflict", why);
    }
    trace.push(TraceStep {
        gate: Gate::G0Shape,
        passed: true,
        rule: "g0_write_shape".into(),
        detail: "op valid and account entities owned".into(),
    });
    Ok(())
}

fn g0_write_pending_blob(
    w: &World,
    author: &str,
    op: &Op,
    preserved: bool,
    now: i64,
    trace: &mut Vec<TraceStep>,
) -> Result<(), (&'static str, String)> {
    if preserved {
        return Ok(());
    }
    for key in ["blob_hash", "thumb_blob_hash", "avatar_blob", "banner_blob"] {
        if let Some(hash) = op.payload.get(key).and_then(Value::as_str)
            && !may_name_blob(w, author, hash, now)
        {
            let why = format!("{key} names a file this account hasn't uploaded");
            return record_write_fail(trace, Gate::G0Shape, "unproven_blob", "blob_pending", why);
        }
    }
    Ok(())
}

// ─── G1 Standing (§2.5, D-167, D-185, D-086) ───────────────────────────────────

/// **G1 Standing** (D-167, D-185, D-086): Token scope + own-only check, account existence,
/// suspension, device identity level upgrade gate, `SERVER_DEVICE` kinds, server admin scope.
fn g1_standing(w: &World, s: &Subject, a: Action, _target: &ResolvedTarget<'_>, trace: &mut Vec<TraceStep>) -> bool {
    if !w.accounts.get(&s.account).is_some_and(|acc| acc.exists) {
        trace.push(TraceStep {
            gate: Gate::G1Standing,
            passed: false,
            rule: "account_exists".into(),
            detail: format!("unknown account {}", s.account),
        });
        return false;
    }
    if let Principal::Token { scopes, .. } = &s.principal {
        let needed = match a {
            Action::Exist | Action::Fetch | Action::Find | Action::Live => Some("read:messages"),
            _ => None,
        };
        if let Some(req) = needed
            && !scopes.iter().any(|sc| sc == req || sc == "read:*")
        {
            trace.push(TraceStep {
                gate: Gate::G1Standing,
                passed: false,
                rule: "token_scope".into(),
                detail: format!("token lacks {req}"),
            });
            return false;
        }
    }
    trace.push(TraceStep {
        gate: Gate::G1Standing,
        passed: true,
        rule: "g1_standing".into(),
        detail: "principal standing valid".into(),
    });
    true
}

/// **G1 Write Standing** (D-167, D-086): Checks scope validity, writability, suspension,
/// `SERVER_DEVICE`-only ops, and admin `server` writes. The device's identity level is
/// [`below_level`]'s, asked before any shape.
fn g1_write_standing(
    w: &World,
    s: &Subject,
    author: &str,
    op: &Op,
    preserved: bool,
    trace: &mut Vec<TraceStep>,
) -> Result<(), (&'static str, String)> {
    let is_space_create = op.kind == "space.create";
    let scope_ok = Scope::parse(&op.scope).is_some()
        && can_write_scope(w, author, &op.scope, is_space_create)
        && can_access_scope(w, &s.account, &op.scope, is_space_create);
    if !scope_ok {
        return record_write_fail(
            trace,
            Gate::G1Standing,
            "scope_writable",
            "forbidden",
            format!("{} not writable", op.scope),
        );
    }
    // E2a (§4.8): a key record is a device of the owning account's, never the server's or a token's
    let session_device = writing_device(s, op, false);
    let writer = writing_device(s, op, preserved);
    if let Err(r) =
        crate::keys::records::author(&op.kind, &op.scope, author, &[session_device.as_str(), writer.as_str()])
    {
        return record_write_fail(trace, Gate::G1Standing, "key_author", r.code, r.message);
    }
    if !preserved && w.accounts.get(author).is_some_and(|a| a.suspended) {
        return record_write_fail(
            trace,
            Gate::G1Standing,
            "suspended",
            "suspended",
            "this account is suspended".into(),
        );
    }
    let server_authored =
        matches!(s.principal, Principal::ServerDevice) || (preserved && op.device_id.as_deref() == Some(SERVER_DEVICE));
    if matches!(op.kind.as_str(), "follow.request" | "follow.set_prefs") && !server_authored {
        return record_write_fail(
            trace,
            Gate::G1Standing,
            "server_only_follow",
            "forbidden",
            format!("{} goes through /api/v1/follows", op.kind),
        );
    }
    if matches!(op.kind.as_str(), "message.poll_tally" | "post.poll_tally") && !server_authored {
        return record_write_fail(
            trace,
            Gate::G1Standing,
            "server_only_tally",
            "forbidden",
            "poll totals are computed by the server".into(),
        );
    }
    // D-548: a plan is unpacked by the server, and only it records what it did not make
    if op.kind == "remap.unpacked" && !server_authored {
        return record_write_fail(
            trace,
            Gate::G1Standing,
            "server_only_marker",
            "forbidden",
            "a remap's plan is unpacked by the server".into(),
        );
    }
    // IDENTITY §8.7: so is a held change's tombstone, whoever wrote the op
    if op::is_held_erased(&op.payload) {
        return record_write_fail(
            trace,
            Gate::G1Standing,
            "server_only_marker",
            "forbidden",
            crate::identity::held::MARKER_IS_THE_SERVERS.into(),
        );
    }
    trace.push(TraceStep {
        gate: Gate::G1Standing,
        passed: true,
        rule: "g1_write_standing".into(),
        detail: "scope writable and standing ok".into(),
    });
    Ok(())
}

// ─── G2 Reach (§2.6, D-006, D-047, D-132, D-133, D-160, D-453) ─────────────────

/// **G2 Reach** (D-006, D-047, D-132, D-133, D-160, D-453): Space membership/guest reach,
/// and `view` permission on the chain's root channel (no own-content widening under D-453).
fn g2_reach(w: &World, s: &Subject, target: &ResolvedTarget<'_>, trace: &mut Vec<TraceStep>) -> bool {
    let ok = match target {
        ResolvedTarget::Server => true,
        ResolvedTarget::Space(sp) => account_reaches_space(w, &s.account, sp),
        ResolvedTarget::Channel(ch)
        | ResolvedTarget::Message(_, ch)
        | ResolvedTarget::Poll(_, ch)
        | ResolvedTarget::ReadMark(_, ch) => match walk_chain_raw(w, ch) {
            Ok(walk) => can_channel_perm(w, &s.account, walk.space, walk.root, "view"),
            Err(ChainError::ErasedAncestor { resolved_root: Some((root, space)), .. }) => {
                can_channel_perm(w, &s.account, space, root, "view")
            }
            Err(_) => {
                // Broken chains fail closed in G3, let G2 pass when space reachable or check G3 next
                ch.space_id
                    .as_deref()
                    .and_then(|sid| w.spaces.get(sid))
                    .is_some_and(|sp| account_reaches_space(w, &s.account, sp))
            }
        },
        ResolvedTarget::Unknown | ResolvedTarget::Erased | ResolvedTarget::Damaged => false,
    };
    trace.push(TraceStep {
        gate: Gate::G2Reach,
        passed: ok,
        rule: "g2_reach".into(),
        detail: if ok { "account reaches object".into() } else { "no view or space reach".into() },
    });
    ok
}

pub(crate) fn account_reaches_space(w: &World, account: &str, sp: &SpaceRecord) -> bool {
    if sp.owner == account {
        return true;
    }
    if sp.kind.as_deref() == Some("internal") {
        return false;
    }
    if sp.members.get(account).is_some_and(|m| m.is_present) {
        return true;
    }
    // Guest: not a present member, has an account override allowing `view` on some non-special channel in space
    w.channels.values().any(|ch| {
        ch.space_id.as_deref() == Some(&sp.id) && ch.special.is_none() && channel_override_grants_view(ch, account)
    })
}

fn channel_override_grants_view(ch: &ChannelRecord, account: &str) -> bool {
    ch.perms
        .get(&("account".into(), account.to_string()))
        .is_some_and(|ov| ov.allow.contains("view") && !ov.deny.contains("view"))
}

// ─── G3 Chain (§2.7, §2.8, D-133, D-147, D-273, D-442, D-463) ─────────────────

/// **G3 Chain** (D-133, D-147, D-273, D-442, D-463): Iterative `loop` up to 32 thread hops
/// using `BTreeSet` (never recursion). Every ancestor message must pass `item_ok(..., Ancestor)`.
fn g3_chain<'a>(
    w: &'a World,
    s: &Subject,
    a: Action,
    target: &ResolvedTarget<'a>,
    now: i64,
    trace: &mut Vec<TraceStep>,
) -> Result<Option<ChainWalk<'a>>, bool> {
    let ch = match target {
        ResolvedTarget::Space(_) | ResolvedTarget::Server => {
            trace.push(TraceStep {
                gate: Gate::G3Chain,
                passed: true,
                rule: "g3_chain".into(),
                detail: "no thread chain".into(),
            });
            return Ok(None);
        }
        ResolvedTarget::Channel(ch)
        | ResolvedTarget::Message(_, ch)
        | ResolvedTarget::Poll(_, ch)
        | ResolvedTarget::ReadMark(_, ch) => *ch,
        ResolvedTarget::Unknown | ResolvedTarget::Erased | ResolvedTarget::Damaged => return Err(true),
    };
    let mut through_erased = None;
    let walk = match walk_chain_raw(w, ch) {
        Ok(walk) => walk,
        // An erased ancestor (`ACCESS.md` §2.3 G3, D-463) keeps the thread's structure: G3 passes
        // to G6 when the chain's recorded root is reached and the purged message passes the aside,
        // token and history parts of the item rule on its kept fields. Writes are refused by
        // `g6_state_write`; a chain whose erased hop lost its channel stays broken. The live
        // ancestors on that chain still take the item rule below (§2.7; 1a review r3).
        Err(ChainError::ErasedAncestor { resolved_root: Some((root, space)), hops, ancestors, erased })
            if erased.iter().all(|(er, er_ch)| {
                erased_ancestor_ok(w, s, space, root, er)
                    && (a != Action::Find || erased_not_cleared(w, &s.account, er, er_ch.as_deref()))
            }) =>
        {
            through_erased = Some(erased.len());
            ChainWalk { space, root, hops, ancestors }
        }
        Err(ChainError::Unknown | ChainError::Damaged | ChainError::ErasedAncestor { .. }) => {
            trace.push(TraceStep {
                gate: Gate::G3Chain,
                passed: false,
                rule: "g3_chain_broken".into(),
                detail: "broken, unknown, erased, or too-deep ancestor chain".into(),
            });
            return Err(true);
        }
    };
    for anc in &walk.ancestors {
        let ok = item_ok(w, s, a, walk.space, walk.root, anc, ItemRole::Ancestor)
            && (a != Action::Find || find_audience_ok(w, &s.account, anc, now));
        if !ok {
            trace.push(TraceStep {
                gate: Gate::G3Chain,
                passed: false,
                rule: "g3_ancestor_item".into(),
                detail: format!("ancestor {} hidden by item rule", anc.id),
            });
            return Err(true);
        }
    }
    trace.push(match through_erased {
        Some(n) => TraceStep {
            gate: Gate::G3Chain,
            passed: true,
            rule: "g3_chain_erased_ancestor".into(),
            detail: format!("{} hops to root {} through {n} erased ancestor(s)", walk.hops.len(), walk.root.id),
        },
        None => TraceStep {
            gate: Gate::G3Chain,
            passed: true,
            rule: "g3_chain".into(),
            detail: format!("{} hops to root {}", walk.hops.len(), walk.root.id),
        },
    });
    Ok(Some(walk))
}

/// The chain a leaf item is judged against (`g4_item`, D-463): the live walk, or a walk through an
/// erased ancestor this subject could read (`erased_ancestor_ok`). Anything else is `None`, which
/// the item rule treats as hidden.
fn admitted_chain<'a>(w: &'a World, s: &Subject, ch: &'a ChannelRecord) -> Option<ChainWalk<'a>> {
    match walk_chain_raw(w, ch) {
        Ok(walk) => Some(walk),
        Err(ChainError::ErasedAncestor { resolved_root: Some((root, space)), hops, ancestors, erased })
            if erased.iter().all(|(er, _)| erased_ancestor_ok(w, s, space, root, er)) =>
        {
            Some(ChainWalk { space, root, hops, ancestors })
        }
        Err(_) => None,
    }
}

fn walk_chain_raw<'a>(w: &'a World, start: &'a ChannelRecord) -> Result<ChainWalk<'a>, ChainError<'a>> {
    let expected_space_id = start.space_id.as_deref().filter(|s| !s.is_empty()).ok_or(ChainError::Damaged)?;
    let space = w.spaces.get(expected_space_id).ok_or(ChainError::Unknown)?;
    let mut seen_channels = BTreeSet::new();
    let mut hops = Vec::new();
    let mut ancestors = Vec::new();
    let mut erased_ancestors: Vec<(&'a ErasedRecord, Option<String>)> = Vec::new();
    let mut cur = start;

    loop {
        if cur.space_id.as_deref() != Some(expected_space_id) {
            return Err(ChainError::Damaged);
        }
        if cur.kind.as_deref() != Some("thread") {
            hops.push(cur);
            if erased_ancestors.is_empty() {
                return Ok(ChainWalk { space, root: cur, hops, ancestors });
            }
            return Err(ChainError::ErasedAncestor {
                resolved_root: Some((cur, space)),
                hops,
                ancestors,
                erased: erased_ancestors,
            });
        }
        if !seen_channels.insert(cur.id.clone()) {
            return Err(ChainError::Damaged);
        }
        if hops.len() >= MAX_THREAD_DEPTH {
            return Err(ChainError::Damaged);
        }
        let pm_id = cur.parent_message_id.as_deref().filter(|s| !s.is_empty()).ok_or(ChainError::Damaged)?;
        if let Some(parent_msg) = w.messages.get(pm_id) {
            let next_ch_id = parent_msg.channel_id.as_deref().filter(|s| !s.is_empty()).ok_or(ChainError::Damaged)?;
            let next_ch = w.channels.get(next_ch_id).ok_or(ChainError::Unknown)?;
            hops.push(cur);
            ancestors.push(parent_msg);
            cur = next_ch;
        } else if let Some(erased) = w.erased.get(pm_id) {
            hops.push(cur);
            erased_ancestors.push((erased, erased.channel_id.clone()));
            if let Some(er_ch) = erased.channel_id.as_deref().filter(|s| !s.is_empty())
                && let Some(ch_obj) = w.channels.get(er_ch)
            {
                cur = ch_obj;
                continue;
            }
            return Err(ChainError::ErasedAncestor { resolved_root: None, hops, ancestors, erased: erased_ancestors });
        } else {
            return Err(ChainError::Unknown);
        }
    }
}

// ─── Item rule (§2.7) & G4 Item ──────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum ItemRole {
    Leaf,
    Ancestor,
}

/// Shared leaf & ancestor item rule (`docs/ACCESS.md` §2.7, D-010, D-097, D-149, D-160, D-265,
/// D-273, D-454, Q54).
fn item_ok(
    w: &World,
    s: &Subject,
    a: Action,
    space: &SpaceRecord,
    root: &ChannelRecord,
    msg: &crate::access::reference::MessageRecord,
    role: ItemRole,
) -> bool {
    let acct = s.account.as_str();
    let is_author = msg.account_id.as_deref() == Some(acct);
    // 1. Aside rule (D-010, D-160)
    if !is_author && !message_is_public(msg.visibility.as_ref()) {
        return false;
    }
    // 2. Token own-only
    if matches!(s.principal, Principal::Token { own_only: true, .. }) && !is_author {
        return false;
    }
    // 3. History window (earliest applicable floor among member floor and guest floor, D-160, D-454, Q54)
    if !is_author {
        let Some(floor) = history_floor(w, acct, space, root) else {
            return false;
        };
        if let Some(min_at) = floor
            && msg.received_at.unwrap_or(msg.occurred_at) < min_at
        {
            return false;
        }
    }
    // 4. Liveness: Leaf for Fetch/Find/Notify requires undeleted (D-149); Ancestor may be soft-deleted (D-273)
    if role == ItemRole::Leaf && matches!(a, Action::Fetch | Action::Find | Action::Notify) && msg.deleted {
        return false;
    }
    // 5. Front-aware parts (find only): members audience + clear-chat cutoff (D-097, D-265)
    if a == Action::Find
        && let Some(cid) = msg.channel_id.as_deref()
        && let Some(cutoff) = w.clear_cutoff(acct, cid)
        && msg.occurred_at <= cutoff
    {
        return false;
    }
    true
}

fn find_audience_ok(w: &World, account: &str, msg: &crate::access::reference::MessageRecord, now: i64) -> bool {
    let Some(vis) = msg.visibility.as_ref() else { return true };
    if vis.get("mode").and_then(Value::as_str) != Some("members") {
        return true;
    }
    let Some(arr) = vis.get("member_ids").and_then(Value::as_array) else {
        return false;
    };
    let listed: Vec<String> = arr.iter().filter_map(Value::as_str).map(str::to_string).collect();
    if listed.is_empty() {
        return false;
    }
    let Some(cfg) = w.identity_configs.get(account) else { return false };
    let Some(res) = w.resolve_identity(account, now) else { return false };
    match id_access::audience(cfg, res.counted.value(), Some(&listed)) {
        id_access::Readers::Any => true,
        id_access::Readers::Only(allowed_ids) => {
            res.counted.value().here.iter().any(|e| allowed_ids.contains(&e.member))
        }
    }
}

/// Compute `floor(subject, space, channel)` (§2.7 item 3, §4.4 D-454 + Q54).
/// `Some(None)` = unrestricted full history; `Some(Some(t))` = `received_at >= t`; `None` = fail closed.
fn history_floor(w: &World, account: &str, space: &SpaceRecord, root: &ChannelRecord) -> Option<Option<i64>> {
    if space.owner == account {
        return Some(None);
    }
    let is_member = space.members.get(account).is_some_and(|m| m.is_present);
    let member_floor: Option<Option<i64>> = if is_member {
        if can_space_perm(w, account, space, "history") {
            Some(None)
        } else {
            space.members.get(account).and_then(|m| m.joined_at).map(Some)
        }
    } else {
        None
    };

    let has_guest_view = channel_override_grants_view(root, account);
    let guest_floor: Option<Option<i64>> = if has_guest_view {
        let grant = root.guest_grants.get(account)?;
        if grant.history { Some(None) } else { grant.let_in_at.map(Some) }
    } else {
        None
    };

    match (member_floor, guest_floor) {
        (Some(None), _) | (_, Some(None)) => Some(None),
        (Some(Some(m)), Some(Some(g))) => Some(Some(m.min(g))), // Q54 earliest applicable floor
        (Some(Some(m)), None) => Some(Some(m)),
        (None, Some(Some(g))) => Some(Some(g)),
        (None, None) => None,
    }
}

/// **G4 Item** (D-010, D-081, D-097, D-149, D-160, D-265, D-454, Q54): Applies leaf item rules.
fn g4_item(
    w: &World,
    s: &Subject,
    a: Action,
    target: &ResolvedTarget<'_>,
    now: i64,
    trace: &mut Vec<TraceStep>,
) -> bool {
    let ok = match target {
        ResolvedTarget::Server => true,
        ResolvedTarget::Space(sp) => {
            !matches!(a, Action::Fetch | Action::Find | Action::Notify) || !sp.deleted || sp.owner == s.account
        }
        ResolvedTarget::Channel(_) => true,
        ResolvedTarget::Message(msg, ch) | ResolvedTarget::Poll(msg, ch) => match admitted_chain(w, s, ch) {
            Some(walk) => {
                item_ok(w, s, a, walk.space, walk.root, msg, ItemRole::Leaf)
                    && (a != Action::Find || find_audience_ok(w, &s.account, msg, now))
            }
            None => false,
        },
        ResolvedTarget::ReadMark(msg, _) => msg.account_id.as_deref() == Some(s.account.as_str()),
        ResolvedTarget::Unknown | ResolvedTarget::Erased | ResolvedTarget::Damaged => false,
    };
    trace.push(TraceStep {
        gate: Gate::G4Item,
        passed: ok,
        rule: "g4_item".into(),
        detail: if ok { "leaf item rule passed".into() } else { "denied by item rule".into() },
    });
    ok
}

// ─── G6 / G7 / G8 for Reads ──────────────────────────────────────────────────

/// **G6 State (Reads)** (D-271, D-273, H2): `Fetch` refuses deleted channel/space chains;
/// `Find` and `Notify` refuse archived or deleted channel/space chains.
fn g6_state_read<'a>(
    w: &World,
    a: Action,
    target: &ResolvedTarget<'a>,
    chain: Option<&ChainWalk<'a>>,
    trace: &mut Vec<TraceStep>,
) -> Result<(), (&'static str, String, bool)> {
    let need_deleted = matches!(a, Action::Fetch | Action::Find | Action::Notify | Action::Live);
    let need_archived = matches!(a, Action::Find | Action::Notify);
    if !need_deleted && !need_archived {
        return Ok(());
    }
    if let Some(walk) = chain {
        if need_deleted && walk.space.deleted {
            return Err(("forbidden", "no such channel".into(), true));
        }
        for h in &walk.hops {
            if need_deleted && h.deleted {
                return Err(("forbidden", "no such channel".into(), true));
            }
            if need_archived && h.archived {
                return Err(("forbidden", "no such channel".into(), true));
            }
        }
    } else if let ResolvedTarget::Space(sp) = target
        && need_deleted
        && sp.deleted
    {
        return Err(("forbidden", "no such space".into(), true));
    }
    let _ = w;
    trace.push(TraceStep {
        gate: Gate::G6State,
        passed: true,
        rule: "g6_state_read".into(),
        detail: "chain liveness passed".into(),
    });
    Ok(())
}

/// **G7 Identity (Reads)** (D-098, D-110, D-155, D-189, D-264): Calls `identity::access` for
/// `find` (`ChatAccess.visible`) and `notify` (`Kept != Closed`). Never widens across accounts.
fn g7_identity_read(
    w: &World,
    s: &Subject,
    a: Action,
    target: &ResolvedTarget<'_>,
    now: i64,
    trace: &mut Vec<TraceStep>,
) -> bool {
    if !matches!(a, Action::Find | Action::Notify) {
        return true;
    }
    let ch = match target {
        ResolvedTarget::Channel(ch) | ResolvedTarget::Message(_, ch) | ResolvedTarget::Poll(_, ch) => *ch,
        _ => return true,
    };
    let Some(cfg) = w.identity_configs.get(&s.account) else { return false };
    let Some(res) = w.resolve_identity(&s.account, now) else { return false };
    let chats = w.chats_for(&s.account);
    let ok = match a {
        Action::Find => id_access::chat(cfg, res.counted.value(), &chats, &ch.id, None).visible,
        Action::Notify => {
            let policy = id_access::server_chat_policy(cfg, res.counted.value(), &chats, &ch.id);
            !matches!(policy.kept, Kept::Closed)
        }
        _ => true,
    };
    trace.push(TraceStep {
        gate: Gate::G7Identity,
        passed: ok,
        rule: "g7_identity_read".into(),
        detail: format!("{a:?} visible={ok}"),
    });
    ok
}

/// **G8 Right (Reads)** (D-087, D-131, D-157): `live` opt-ins (`share_typing`/`share_reads`), and
/// the channel's `send` permission for [`Action::Speak`] — the question a `message.send` /
/// `message.forward` destination channel asks in G2 before the op's references are judged
/// (round 7: a viewer who may not speak must not learn anything about a reference first, as the
/// server's `access::write::target::pre_related_channel_denial` orders it).
fn g8_right_read(w: &World, s: &Subject, a: Action, target: &ResolvedTarget<'_>, trace: &mut Vec<TraceStep>) -> bool {
    if a == Action::Speak {
        let ch = match target {
            ResolvedTarget::Channel(ch) | ResolvedTarget::Message(_, ch) | ResolvedTarget::Poll(_, ch) => *ch,
            _ => return true,
        };
        let ok = match walk_chain_raw(w, ch) {
            Ok(walk) => can_channel_perm(w, &s.account, walk.space, walk.root, "send"),
            Err(_) => false,
        };
        trace.push(TraceStep {
            gate: Gate::G8Right,
            passed: ok,
            rule: "g8_right_speak".into(),
            detail: format!("channel send={ok}"),
        });
        return ok;
    }
    if a != Action::Live {
        return true;
    }
    let ch = match target {
        ResolvedTarget::Channel(ch) | ResolvedTarget::Message(_, ch) | ResolvedTarget::Poll(_, ch) => *ch,
        _ => return true,
    };
    // Live typing/receipts are only eligible in live shared/dm spaces
    let ok = ch.space_id.as_deref().and_then(|sid| w.spaces.get(sid)).is_some_and(|sp| {
        !sp.deleted
            && !ch.deleted
            && matches!(sp.kind.as_deref(), Some("shared" | "dm"))
            && (w.share_flag(&s.account, "share_typing") || w.share_flag(&s.account, "share_reads"))
    });
    trace.push(TraceStep {
        gate: Gate::G8Right,
        passed: ok,
        rule: "g8_right_live".into(),
        detail: format!("live opt-in & eligible space = {ok}"),
    });
    ok
}

// ─── Special objects (Export, Post, Profile, Part) ────────────────────────────

fn eval_export(w: &World, s: &Subject, o: &Object, mut trace: Vec<TraceStep>) -> Answer {
    if !w.accounts.get(&s.account).is_some_and(|a| a.exists) {
        return Answer::deny(Gate::G1Standing, "forbidden", "unknown account", true, trace);
    }
    let set = super::export_set(w, &s.account);
    let ok = match o {
        Object::Message(id) => set.messages.contains(id),
        Object::Post(id) => set.posts.contains(id),
        Object::Blob(hash) => set.blobs.contains(hash),
        Object::Attachment(id) => {
            w.attachments.get(id).is_some_and(|a| a.account_id.as_deref() == Some(s.account.as_str()))
        }
        _ => false,
    };
    trace.push(TraceStep {
        gate: Gate::ExportRule,
        passed: ok,
        rule: "export_own_only".into(),
        detail: format!("exportable by {} = {ok}", s.account),
    });
    if ok {
        Answer::allow(Gate::ExportRule, trace)
    } else {
        Answer::deny(Gate::ExportRule, "forbidden", "not owned for export", false, trace)
    }
}

fn eval_post(w: &World, s: &Subject, a: Action, id: &str, mut trace: Vec<TraceStep>) -> Answer {
    let Some(p) = w.posts.get(id) else {
        return Answer::deny(Gate::G0Shape, "forbidden", "no such post", true, trace);
    };
    let ok = match a {
        Action::Exist | Action::Receive => {
            !p.deleted
                && crate::access::reference::journal::audience_allows(w, &s.account, &p.account_id, &p.visibility)
        }
        Action::Fetch | Action::Find | Action::Notify => post_readable(w, &s.account, id),
        Action::Export => p.account_id == s.account,
        _ => false,
    };
    trace.push(TraceStep {
        gate: Gate::JournalRule,
        passed: ok,
        rule: "journal_post".into(),
        detail: format!("post_readable={ok}"),
    });
    if ok {
        Answer::allow(Gate::JournalRule, trace)
    } else {
        Answer::deny(Gate::JournalRule, "forbidden", "no such post", true, trace)
    }
}

fn eval_profile(w: &World, s: &Subject, member_id: &str, mut trace: Vec<TraceStep>) -> Answer {
    let Some(m) = w.members.get(member_id) else {
        return Answer::deny(Gate::G0Shape, "forbidden", "no such profile", true, trace);
    };
    let ok = m.account_id == s.account || member_profile_open(w, &s.account, m);
    trace.push(TraceStep {
        gate: Gate::JournalRule,
        passed: ok,
        rule: "journal_profile".into(),
        detail: format!("profile_open={ok}"),
    });
    if ok {
        Answer::allow(Gate::JournalRule, trace)
    } else {
        Answer::deny(Gate::JournalRule, "forbidden", "no such profile", true, trace)
    }
}

fn eval_part(w: &World, s: &Subject, owner: &str, member_id: &str, mut trace: Vec<TraceStep>) -> Answer {
    let Some(m) = w.members.get(member_id).filter(|m| m.account_id == owner) else {
        return Answer::deny(Gate::G0Shape, "forbidden", "no such member", true, trace);
    };
    let ok = member_profile_part(w, &s.account, m, "banner");
    trace.push(TraceStep {
        gate: Gate::JournalRule,
        passed: ok,
        rule: "journal_part".into(),
        detail: format!("part_open={ok}"),
    });
    if ok {
        Answer::allow(Gate::JournalRule, trace)
    } else {
        Answer::deny(Gate::JournalRule, "forbidden", "no such member", true, trace)
    }
}

// ─── Write G2-G4 targets & Hold Rule (§2.3, §2.8, §2.9, §2.11) ────────────────

#[derive(Clone, Debug)]
struct WriteTarget {
    obj: Object,
    kind: TargetKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetKind {
    DestinationChannel,
    MessageSubject,
    ChannelSubject,
    ThreadParent,
    Reference,
    PollTarget,
}

/// Which kind of object a write's named id points at (`ACCESS.md` §2.3, §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NamedObject {
    Channel,
    Message,
    Post,
    Poll,
    Member,
    Space,
    Highlight,
    /// A nested attachment descriptor in a message or post payload (`attachments[].blob`): the
    /// account's own upload (D-119 first scope; G0's `blob_pending`), never a G2–G4 target.
    Attachment,
    /// An account id in a special op's payload (`space.set_role.account_id`,
    /// `bucket.assign.follower_account_id`, a permission's `target_id` when it names an account):
    /// first scope, checked by G5, never a G2–G4 target.
    Account,
    /// One of the author's own account-scoped rows named by an op's payload or entity (a list, a
    /// bucket, a draft, a stage): first scope (D-119), never a G2–G4 target.
    OwnRow,
}

/// One object a write op names by id: the payload key that carries it (`"entity"` for the op's
/// own entity) and what kind of object it points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedTarget {
    pub field: &'static str,
    pub object: NamedObject,
    pub id: String,
}

/// Every object a write op names by id, in the order the gates judge them (round 7, `ACCESS.md`
/// §6.1): the single list the reference's G2–G4 targets are built from, and the list the
/// differential's A.4 hidden-vs-unknown probes are derived from, so a kind cannot be probed for
/// two of its fields and silently miss a third. Pure (no `World`): which named ids are *stored*
/// is the gates' question, not the list's.
pub fn named_targets(op: &Op) -> Vec<NamedTarget> {
    let p = &op.payload;
    let k = op.kind.as_str();
    let get = |key: &str| p.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let mut out: Vec<NamedTarget> = Vec::new();
    let mut push = |field: &'static str, object: NamedObject, id: Option<String>| {
        if let Some(id) = id.filter(|i| !i.is_empty()) {
            out.push(NamedTarget { field, object, id });
        }
    };
    let entity = || op.entity().filter(|s| !s.is_empty()).map(str::to_string);
    // The ids nested in arrays (round 8): an attachment descriptor's blob, an author's member id, a
    // `member_ids` list. All first scope (D-119's own uploads and own members, G0's blob rule), so
    // they are reported for the probes and the completeness test, never judged as G2–G4 targets.
    // Extracted before the per-kind arms below, which return early.
    let arrays: &[(&str, Option<&str>, NamedObject)] = match k {
        "message.send" | "message.forward" | "message.edit" | "post.create" | "post.edit" => {
            &[("attachments[].blob", Some("blob"), NamedObject::Attachment), ("authors[]", None, NamedObject::Member)]
        }
        "channel.create" | "channel.set" | "poll.nudge" => &[("member_ids[]", None, NamedObject::Member)],
        // the payload ids an account-scoped row names are reported below; the row itself is the
        // op's own (first scope, D-119)
        _ => &[],
    };
    for (field, inner, object) in arrays {
        let field = *field;
        let name = field.split('[').next().unwrap_or(field);
        let Some(list) = p.get(name).and_then(Value::as_array) else { continue };
        let mut seen = std::collections::BTreeSet::new();
        for cell in list {
            let id = match (inner, cell) {
                (Some(key), Value::Object(_)) => cell.get(*key).and_then(Value::as_str),
                (None, Value::String(s)) => Some(s.as_str()),
                _ => None,
            };
            if let Some(id) = id.filter(|s| !s.is_empty())
                && seen.insert(id.to_string())
            {
                push(field, *object, Some(id.to_string()));
            }
        }
    }
    if matches!(k, "message.send" | "message.forward") {
        push("channel_id", NamedObject::Channel, get("channel_id"));
        push("entity", NamedObject::Message, entity());
        for key in op::REFERENCE_KEYS {
            push(key, NamedObject::Message, get(key));
        }
        return out;
    }
    if matches!(
        k,
        "message.edit"
            | "message.delete"
            | "message.restore"
            | "message.pin"
            | "message.unpin"
            | "message.poll_close"
            | "handover.ack"
            | "checklist.set"
    ) {
        push("entity", NamedObject::Message, entity());
        return out;
    }
    if matches!(k, "reaction.add" | "reaction.remove") {
        let object = if p.get("target_type").and_then(Value::as_str) == Some("post") {
            NamedObject::Post
        } else {
            NamedObject::Message
        };
        push("target_id", object, get("target_id").or_else(|| get("message_id")).or_else(entity));
        return out;
    }
    if matches!(k, "poll.vote" | "poll.nudge") {
        push("entity", NamedObject::Poll, entity());
        return out;
    }
    if k == "channel.create" {
        push("parent_message_id", NamedObject::Message, get("parent_message_id"));
        push("entity", NamedObject::Channel, entity());
        return out;
    }
    if k.starts_with("channel.") {
        push("entity", NamedObject::Channel, entity());
        if k == "channel.set_permission" {
            // the grant subject (an account, a member, a role) is first scope (D-119), reported so
            // the completeness test sees it (round 8)
            push("target_id", NamedObject::Account, get("target_id"));
        }
        return out;
    }
    if k.starts_with("read.") {
        // `read.*`'s entity is the read-state row; it names BOTH a message (`message_id`) and a
        // channel (`channel_id`), and the server checks both (round 8): report every field it
        // carries, not one of them.
        push("message_id", NamedObject::Message, get("message_id"));
        push("channel_id", NamedObject::Channel, get("channel_id"));
        return out;
    }
    if k == "post.create" {
        push("entity", NamedObject::Post, entity());
        for key in ["reply_to", "repost_of"] {
            push(key, NamedObject::Post, get(key));
        }
        push(
            "quote.post_id",
            NamedObject::Post,
            p.get("quote").and_then(|q| q.get("post_id")).and_then(Value::as_str).map(str::to_string),
        );
        return out;
    }
    if k.starts_with("post.") && k != "post.attachment" {
        // `post.attachment`'s entity is the attachment row it appends, not a post.
        push("entity", NamedObject::Post, entity());
        if matches!(k, "post.react" | "post.unreact") {
            push("target_id", NamedObject::Post, get("target_id"));
        }
        return out;
    }
    if k == "highlight.add" {
        push("entity", NamedObject::Highlight, entity());
        push("post_id", NamedObject::Post, get("post_id"));
        push("profile_member_id", NamedObject::Member, get("profile_member_id"));
        return out;
    }
    if k.starts_with("highlight.") {
        push("entity", NamedObject::Highlight, entity());
        push("profile_member_id", NamedObject::Member, get("profile_member_id"));
        return out;
    }
    // A `space.*` op's entity is the space it is *sent in* (its scope), not another named object:
    // scope access refuses an unwritable one before any target rule runs (ACCESS.md §2.4, §6.1).
    // `space.create`'s entity is its own new row; neither is a hidden-vs-unknown target. The ids its
    // *payload* carries are reported (round 8): a role change names the account, a permission names
    // its grant subject. Both are first scope (G5), never G2–G4 targets.
    if k.starts_with("space.") {
        if matches!(
            k,
            "space.join" | "space.leave" | "space.set_role" | "space.set_permissions" | "space.set_permission"
        ) {
            push("account_id", NamedObject::Account, get("account_id"));
        }
        if k == "space.set_permission" {
            push("target_id", NamedObject::Account, get("target_id"));
        }
        return out;
    }
    // The account-scoped rows whose payload ids name another of the account's own objects
    // (D-119): a known foreign one is refused, an unarrived one passes for offline ordering.
    match k {
        "field.set_value" => {
            push("member_id", NamedObject::Member, get("member_id"));
            push("field_id", NamedObject::Member, get("field_id"));
        }
        "group.add_member" | "group.remove_member" => push("member_id", NamedObject::Member, get("member_id")),
        "relationship.set" => {
            for (table, id) in crate::identity::condition::references(op) {
                push(
                    "condition.ids[]",
                    if table == "member" { NamedObject::Member } else { NamedObject::OwnRow },
                    Some(id.to_string()),
                );
            }
            for end in p["ends"].as_array().into_iter().flatten() {
                let kind = if end["kind"] == "group" { NamedObject::OwnRow } else { NamedObject::Member };
                push("ends[].id", kind, end["id"].as_str().map(str::to_owned));
            }
            push("from_member_id", NamedObject::Member, get("from_member_id"));
            push("to_id", NamedObject::Member, get("to_id"));
        }
        "list.add" | "list.remove" => {
            // the list row is the op's entity, the member it adds or removes is its payload (D-119)
            push("entity", NamedObject::OwnRow, entity());
            push("member_id", NamedObject::Member, get("member_id"));
        }
        "bucket.assign" | "bucket.unassign" => {
            push("entity", NamedObject::OwnRow, entity());
            push("follower_account_id", NamedObject::Account, get("follower_account_id"));
        }
        _ => {}
    }
    out
}

/// The payload fields whose ids the *readers* check, per kind (round 8): the list the probe
/// completeness test is driven from, beside the catalogue's own field names. Every id a reader
/// reads must be a `named_targets` entry or a `NOT_NAMED_FIELDS` one with a reason.
pub fn reader_id_fields(kind: &str) -> &'static [&'static str] {
    match kind {
        "message.send" | "message.forward" => {
            &["channel_id", "entity", "reply_to", "forward_of_id", "attachments[].blob", "authors[]"]
        }
        "message.edit" => &["entity", "attachments[].blob", "authors[]"],
        "message.delete" | "message.restore" | "message.pin" | "message.unpin" | "message.poll_close" => &["entity"],
        "handover.ack" | "checklist.set" => &["entity", "message_id", "member_id"],
        "reaction.add" | "reaction.remove" => &["target_id", "member_id"],
        "poll.vote" => &["entity", "member_id"],
        "poll.nudge" => &["entity", "member_ids[]", "by_member_id"],
        "channel.create" => &["entity", "parent_message_id", "member_ids[]"],
        "channel.set" => &["entity", "member_ids[]"],
        "channel.archive" | "channel.unarchive" | "channel.delete" | "channel.restore" => &["entity"],
        "channel.set_permission" => &["entity", "target_id"],
        "read.mark" | "read.set" => &["message_id", "channel_id"],
        "post.create" => &["entity", "reply_to", "repost_of", "quote.post_id", "attachments[].blob", "authors[]"],
        "post.edit" => &["entity", "attachments[].blob", "authors[]"],
        "post.delete" | "post.restore" | "post.set_visibility" | "post.poll_close" => &["entity"],
        "post.react" | "post.unreact" => &["target_id", "member_id"],
        "post.attachment" => &["entity", "post_id"],
        "highlight.add" | "highlight.remove" | "highlight.reorder" => &["entity", "post_id", "profile_member_id"],
        "space.set_role" | "space.set_permissions" => &["account_id"],
        "space.set_permission" => &["account_id", "target_id"],
        "space.join" | "space.leave" => &["entity", "account_id"],
        "list.add" | "list.remove" => &["entity", "member_id"],
        "bucket.assign" | "bucket.unassign" => &["entity", "follower_account_id"],
        "group.add_member" | "group.remove_member" => &["entity", "member_id"],
        "relationship.set" => &["entity", "from_member_id", "to_id", "type_id", "ends[].id", "condition.ids[]"],
        "field.set_value" => &["member_id", "field_id"],
        // IDENTITY §3.2 (I3a): `ingest::foreign_reference` -> `remap::refusal`
        "remap.create" => &["entity", "root", "maintainer", "entries[].from[]", "entries[].to[]", "companion_ids[]"],
        _ => &[],
    }
}

/// The `Object` a named id resolves to in `w`, as the gates classify it.
fn named_object(w: &World, object: NamedObject, id: &str) -> Object {
    match object {
        NamedObject::Channel => classify_channel(w, id),
        NamedObject::Message => classify_message(w, id),
        NamedObject::Post => Object::Post(id.to_string()),
        NamedObject::Poll => super::classify_poll(w, id),
        // a member id is checked by G5's ownership rule (D-119), never as a G2–G4 target
        NamedObject::Member => Object::Unknown(id.to_string()),
        NamedObject::Space => super::classify_space(w, id),
        // a highlight is one of the account's own journal rows; it is checked in G5, never a
        // G2–G4 target, so no gate ever resolves this
        NamedObject::Highlight => Object::Unknown(id.to_string()),
        // an attachment, an account id and an own row (a list, a bucket, a draft) are all first
        // scope too: G0's blob rule or G5's ownership rule answers them, never G2–G4
        NamedObject::Attachment | NamedObject::Account | NamedObject::OwnRow => Object::Unknown(id.to_string()),
    }
}

fn write_targets(w: &World, op: &Op) -> Vec<WriteTarget> {
    let k = op.kind.as_str();
    let mut out = Vec::new();
    for t in named_targets(op) {
        let kind = match (k, t.field, t.object) {
            ("message.send" | "message.forward", "channel_id", _) => TargetKind::DestinationChannel,
            ("message.send" | "message.forward", "entity", _) => {
                // only if the entity already exists or was erased; a new id feeds G5's create-only
                if !(w.messages.contains_key(&t.id) || w.erased.contains_key(&t.id)) {
                    continue;
                }
                TargetKind::MessageSubject
            }
            ("message.send" | "message.forward", f, _) if op::REFERENCE_KEYS.contains(&f) => TargetKind::Reference,
            (_, "entity", _)
                if matches!(
                    k,
                    "message.edit"
                        | "message.delete"
                        | "message.restore"
                        | "message.pin"
                        | "message.unpin"
                        | "message.poll_close"
                        | "handover.ack"
                        | "checklist.set"
                ) =>
            {
                TargetKind::MessageSubject
            }
            ("reaction.add" | "reaction.remove", "target_id", NamedObject::Message) => TargetKind::MessageSubject,
            ("poll.vote" | "poll.nudge", "entity", _) => TargetKind::PollTarget,
            ("channel.create", "parent_message_id", _) => TargetKind::ThreadParent,
            ("channel.create", "entity", _) => {
                if !(w.channels.contains_key(&t.id) || w.erased.contains_key(&t.id)) {
                    continue;
                }
                TargetKind::ChannelSubject
            }
            (_, "entity", _) if k.starts_with("channel.") => TargetKind::ChannelSubject,
            ("read.mark" | "read.set", "message_id", _) => TargetKind::MessageSubject,
            ("read.mark" | "read.set", "channel_id", _) => TargetKind::ChannelSubject,
            // A post the write names (§2.3: references, post reactions and a post poll's parent
            // take the hold rule; `Reference` is the hold-eligible kind).
            ("post.create", "reply_to" | "repost_of" | "quote.post_id", _)
            | ("post.react" | "post.unreact", "target_id", _)
            | ("post.poll_close", "entity", _)
            | ("reaction.add" | "reaction.remove", "target_id", NamedObject::Post)
            | ("highlight.add", "post_id", _) => TargetKind::Reference,
            _ => continue,
        };
        // A poll's id may name a message or a post instead: such a target is judged as itself (may
        // the voter see it?), so a visible one reaches G8's "no such poll"; it is not an unknown
        // poll (review r2 finding 2).
        let obj = if matches!(kind, TargetKind::PollTarget) {
            if w.posts.get(&t.id).is_some_and(|post| post.poll.is_some()) {
                Object::Post(t.id.clone())
            } else if w.messages.get(&t.id).is_some_and(|m| m.poll.is_none()) {
                Object::Message(t.id.clone())
            } else if w.posts.contains_key(&t.id) {
                Object::Post(t.id.clone())
            } else {
                super::classify_poll(w, &t.id)
            }
        } else {
            named_object(w, t.object, &t.id)
        };
        out.push(WriteTarget { obj, kind });
    }
    out
}

fn g2_to_g4_write_targets(
    w: &World,
    s: &Subject,
    op: &Op,
    targets: &[WriteTarget],
    now: i64,
    erased_ancestors: &mut Vec<(ErasedRecord, String)>,
    trace: &mut Vec<TraceStep>,
) -> Option<Answer> {
    let space_id = op.scope.strip_prefix("space:");
    if let Some(sid) = space_id
        && let Some(sp) = w.spaces.get(sid)
        && !account_reaches_space(w, &s.account, sp)
    {
        return Some(Answer::deny(
            Gate::G2Reach,
            "forbidden",
            hold_deny_text_for_write(op, s, w),
            false,
            trace.clone(),
        ));
    }

    for wt in targets {
        // A new thread's parent must exist for the subject and be live itself, but its chat's state
        // (archived, deleted) is G6's: a thread in a deleted chat is `chat_read_only` for whoever
        // can see the chat, as every non-speaking chat action there (D-271, §2.10; review r2).
        let check_action = if matches!(wt.kind, TargetKind::Reference | TargetKind::PollTarget) {
            Action::Fetch
        } else {
            Action::Exist
        };
        let resolved = resolve_object_target(w, &wt.obj);
        // §2.8: Check erased ancestor case in G3 BEFORE applying hold rule, only on direct target
        // channels/subjects/thread-parents (never Reference or PollTarget, which take the hold rule).
        if !matches!(wt.kind, TargetKind::Reference | TargetKind::PollTarget)
            && let Some((leaf_msg, ch)) = match &resolved {
                ResolvedTarget::Channel(ch) => Some((None, *ch)),
                ResolvedTarget::Message(msg, ch) => Some((Some(*msg), *ch)),
                _ => None,
            }
            && let Err(ChainError::ErasedAncestor { resolved_root: Some((root, space)), ancestors, erased, .. }) =
                walk_chain_raw(w, ch)
        {
            if !erased.is_empty()
                && can_channel_perm(w, &s.account, space, root, "view")
                && ancestors.iter().all(|anc| item_ok(w, s, check_action, space, root, anc, ItemRole::Ancestor))
                && leaf_msg.is_none_or(|msg| item_ok(w, s, check_action, space, root, msg, ItemRole::Leaf))
                && erased.iter().all(|(er, er_ch)| {
                    er_ch.as_deref().is_some_and(|cid| w.channels.contains_key(cid))
                        && erased_passes_kept_item(w, s, er, space, root)
                })
            {
                for (er, er_ch) in erased {
                    if let Some(cid) = er_ch {
                        erased_ancestors.push((er.clone(), cid));
                    }
                }
                continue;
            }
            return Some(apply_hold_rule(w, s, op, &wt.obj, wt.kind, trace));
        }

        if let Object::Post(pid) = &wt.obj {
            if !post_readable(w, &s.account, pid) {
                return Some(apply_hold_rule(w, s, op, &wt.obj, wt.kind, trace));
            }
            continue;
        }

        // §2.3: the chat of the author's own message has not arrived, and the space is the author's: there is nothing
        // to hide, and no rule of the chat's to ask yet
        if let Object::Message(id) = &wt.obj
            && wt.kind != TargetKind::Reference
            && let Some(msg) = w.messages.get(id)
            && msg.account_id.as_deref() == Some(s.account.as_str())
            && msg.channel_id.as_ref().is_some_and(|cid| !w.channels.contains_key(cid))
            && space_id.and_then(|sid| w.spaces.get(sid)).is_some_and(|sp| sp.owner == s.account)
            && !op.kind.starts_with("read.")
        {
            continue;
        }

        let ans = eval_can(w, s, check_action, &wt.obj, now);
        let dead_parent =
            wt.kind == TargetKind::ThreadParent && matches!(&resolved, ResolvedTarget::Message(m, _) if m.deleted);
        if !ans.is_allowed() || dead_parent {
            return Some(apply_hold_rule(w, s, op, &wt.obj, wt.kind, trace));
        }
        // A send that carries a reference must also be able to speak here, before the reference is
        // judged (round 7; the server's `access::write::target::pre_related_channel_denial`): a reader who may view
        // but not speak gets the send text, never a hint about the referenced message.
        if wt.kind == TargetKind::DestinationChannel
            && op::REFERENCE_KEYS
                .iter()
                .any(|k| op.payload.get(*k).and_then(Value::as_str).is_some_and(|s| !s.is_empty()))
            && !eval_can(w, s, Action::Speak, &wt.obj, now).is_allowed()
        {
            return Some(Answer::deny(
                Gate::G2Reach,
                "forbidden",
                hold_deny_text_for_write(op, s, w),
                false,
                trace.clone(),
            ));
        }
    }
    None
}

fn erased_passes_kept_item(
    w: &World,
    s: &Subject,
    erased: &ErasedRecord,
    space: &SpaceRecord,
    root: &ChannelRecord,
) -> bool {
    let is_author = erased.account_id.as_deref() == Some(s.account.as_str());
    if !is_author && !message_is_public(erased.visibility.as_ref()) {
        return false;
    }
    if matches!(s.principal, Principal::Token { own_only: true, .. }) && !is_author {
        return false;
    }
    if !is_author {
        let Some(floor) = history_floor(w, &s.account, space, root) else {
            return false;
        };
        if let Some(min_at) = floor
            && erased.received_at.unwrap_or(0) < min_at
        {
            return false;
        }
    }
    true
}

/// §2.3 Hold rule: one answer for hidden and unknown targets, except own-target rows (no leak).
fn apply_hold_rule(
    w: &World,
    s: &Subject,
    op: &Op,
    target_obj: &Object,
    target_kind: TargetKind,
    trace: &mut Vec<TraceStep>,
) -> Answer {
    // Check own-target rows (§2.3) first: own items never leak others' existence.
    // `Object::Post(id)` for `post.poll_close` enters ONLY the own-erased-post check and never
    // falls into the `w.messages` own-message channel `view` branch (Wave 11 Opus p5 M1).
    let erased_id = match target_obj {
        Object::Message(id) | Object::Poll(id) | Object::Erased(id) | Object::Unknown(id) => Some(id.as_str()),
        Object::Post(id) if op.kind == "post.poll_close" => Some(id.as_str()),
        _ => None,
    };
    if let Some(tid) = erased_id
        && let Some(er) = w.erased.get(tid)
        && er.account_id.as_deref() == Some(s.account.as_str())
        && (op.kind != "post.poll_close" || er.kind == ErasedKind::Post)
    {
        let text = if matches!(op.kind.as_str(), "poll.vote" | "poll.nudge" | "message.poll_close" | "post.poll_close")
        {
            "that poll was erased"
        } else {
            "that message was erased"
        };
        trace.push(TraceStep {
            gate: Gate::G4Item,
            passed: false,
            rule: "erased_own_target".into(),
            detail: text.into(),
        });
        return Answer::deny(Gate::G4Item, "forbidden", text, false, trace.clone());
    }
    let msg_target_id = match target_obj {
        Object::Message(id) | Object::Poll(id) | Object::Erased(id) | Object::Unknown(id) => Some(id.as_str()),
        _ => None,
    };
    if let Some(tid) = msg_target_id
        && let Some(m) = w.messages.get(tid)
        && m.account_id.as_deref() == Some(s.account.as_str())
    {
        return Answer::deny(
            Gate::G2Reach,
            "forbidden",
            format!("you don't have the {} permission in this channel", perm_label_for_op(op)),
            false,
            trace.clone(),
        );
    }

    // `ACCESS.md` §2.3 (D-480): a send/forward into a destination channel that is hidden or that
    // the log never saw takes ONE answer — a live `unknown_parent` hold carrying the send text —
    // before the owner's shortcut and before any reference is read, so an honest early-arriving
    // send waits for its channel instead of being lost and the two halves cannot be told apart. A
    // device that gives up at §2.3's hold cap files the refusal text this hold carries, the same
    // for both halves.
    if target_kind == TargetKind::DestinationChannel {
        return Answer::pending(
            Gate::G4Item,
            "unknown_parent",
            hold_deny_text_for_write(op, s, w),
            HOLD_RETRY_MS,
            trace.clone(),
        );
    }

    let hold_eligible = is_hold_eligible(op, target_kind);
    if !hold_eligible {
        return Answer::deny(Gate::G2Reach, "forbidden", hold_deny_text_for_write(op, s, w), false, trace.clone());
    }
    if op.scope.starts_with("account:") {
        // §2.3's account-scoped row: the same text whichever account the target belongs to. A post
        // target (a quote, a repost, a highlight, a post reaction) says "post" (round 7).
        // A poll's own answer is "that poll isn't here yet" (the server's `polls.rs` path, for a
        // vote, a nudge and `post.poll_close`); `message.poll_close` keeps `target_hold`'s message
        // wording; any other post target is a post.
        let what = if matches!(op.kind.as_str(), "poll.vote" | "poll.nudge" | "post.poll_close") {
            "poll"
        } else if matches!(target_obj, Object::Post(_)) {
            "post"
        } else {
            "message"
        };
        return Answer::pending(
            Gate::G4Item,
            "unknown_parent",
            format!("that {what} isn't here yet"),
            HOLD_RETRY_MS,
            trace.clone(),
        );
    }
    let space_id = op.scope.strip_prefix("space:").unwrap_or("");
    let in_op_space = w
        .spaces
        .get(space_id)
        .is_some_and(|sp| sp.owner == s.account || sp.members.get(&s.account).is_some_and(|m| m.is_present));
    if in_op_space {
        let text = if op.kind == "channel.create" && target_kind == TargetKind::ThreadParent {
            "the thread's message isn't here yet"
        } else if matches!(target_obj, Object::Post(_)) {
            "that post isn't here yet"
        } else {
            "that message isn't here yet"
        };
        Answer::pending(Gate::G4Item, "unknown_parent", text, HOLD_RETRY_MS, trace.clone())
    } else {
        Answer::deny(Gate::G4Item, "forbidden", "no such message", false, trace.clone())
    }
}

fn is_hold_eligible(op: &Op, target_kind: TargetKind) -> bool {
    if target_kind == TargetKind::Reference {
        return true;
    }
    matches!(
        op.kind.as_str(),
        "message.edit"
            | "message.delete"
            | "message.restore"
            | "message.pin"
            | "message.unpin"
            | "message.poll_close"
            | "reaction.add"
            | "reaction.remove"
            | "poll.vote"
            | "poll.nudge"
            | "handover.ack"
            | "checklist.set"
    ) || (op.kind == "channel.create" && op.payload.get("parent_message_id").is_some_and(|v| !v.is_null()))
}

fn perm_label_for_op(op: &Op) -> &'static str {
    match op.kind.as_str() {
        "message.send" | "message.forward" => "send",
        "reaction.add" | "reaction.remove" => "react",
        "message.pin" | "message.unpin" => "pin",
        "channel.create" if op.payload.get("parent_message_id").is_some() => "thread",
        k if k.starts_with("channel.") => "manage",
        _ => "view",
    }
}

fn hold_deny_text_for_write(op: &Op, _s: &Subject, _w: &World) -> String {
    format!("you don't have the {} permission in this channel", perm_label_for_op(op))
}

// ─── G5 Ownership and target checks (§2.9, D-003, D-073, D-098) ────────────────

/// **G5 Ownership** (D-003, D-073, D-098, D-119, D-123): Runs only on visible/created targets
/// after G2-G4: create-only, same space/scope, `refer`, authorship, DM `member_ids`, poll close.
fn g5_ownership(
    w: &World,
    author: &str,
    op: &Op,
    _now: i64,
    trace: &mut Vec<TraceStep>,
) -> Result<(), (&'static str, String)> {
    g5_replay_checks(w, author, op, false, trace)?;
    if crate::identity::held::replaced_ops(op)
        .filter_map(|id| w.seen_ops.get(id))
        .any(|c| c.scope == op.scope && op::is_held_erased(&c.payload))
    {
        use crate::identity::held::{ALREADY_ERASED, REPLACES_ERASED};
        return record_write_fail(trace, Gate::G5Ownership, "replaces_erased", ALREADY_ERASED, REPLACES_ERASED.into());
    }
    let k = op.kind.as_str();
    let p = &op.payload;

    // Create-only for existing message/channel
    if matches!(k, "message.send" | "message.forward")
        && let Some(id) = op.entity()
        && let Some(msg) = w.messages.get(id)
    {
        if msg.account_id.as_deref().is_some_and(|owner| owner != author) {
            return record_write_fail(
                trace,
                Gate::G5Ownership,
                "create_only_owner",
                "forbidden",
                "that message belongs to another account".into(),
            );
        }
        if let Some(claimed) = p.get("channel_id").and_then(Value::as_str)
            && msg.channel_id.as_deref() != Some(claimed)
        {
            return record_write_fail(
                trace,
                Gate::G5Ownership,
                "create_only_channel",
                "forbidden",
                "a message's channel cannot be changed".into(),
            );
        }
        return record_write_fail(
            trace,
            Gate::G5Ownership,
            "create_only_exists",
            "forbidden",
            "that message already exists".into(),
        );
    }

    // Only author edits (D-073)
    if k == "message.edit"
        && let Some(id) = subject_id(op)
        && let Some(msg) = w.messages.get(&id)
        && msg.account_id.as_deref() != Some(author)
    {
        return record_write_fail(
            trace,
            Gate::G5Ownership,
            "edit_author_only",
            "forbidden",
            "only its author can edit a message".into(),
        );
    }

    // DM `member_ids` own side only (D-098)
    if matches!(k, "channel.create" | "channel.set")
        && let Some(space) = op.scope.strip_prefix("space:")
        && w.spaces.get(space).is_some_and(|sp| sp.kind.as_deref() == Some("dm"))
        && let Some(listed_val) = p.get("member_ids")
    {
        let listed: Vec<String> = listed_val
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        for mid in &listed {
            if let Some(m) = w.members.get(mid)
                && !w.spaces.get(space).is_some_and(|sp| sp.members.get(&m.account_id).is_some_and(|r| r.is_present))
            {
                return record_write_fail(
                    trace,
                    Gate::G5Ownership,
                    "dm_member_ids_space",
                    "forbidden",
                    "a private chat can only name members of the accounts in it".into(),
                );
            }
        }
        if let Some(cid) = op.entity()
            && let Some(ch) = w.channels.get(cid)
        {
            let before: Vec<String> = ch
                .member_ids
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            let others = |ids: &[String]| -> BTreeSet<String> {
                ids.iter()
                    .filter(|id| w.members.get(id.as_str()).is_some_and(|m| m.account_id != author))
                    .cloned()
                    .collect()
            };
            if others(&before) != others(&listed) {
                return record_write_fail(
                    trace,
                    Gate::G5Ownership,
                    "dm_member_ids_own_side",
                    "forbidden",
                    "only an account changes which of its members a private chat is kept to".into(),
                );
            }
        }
    }

    // Poll close ownership
    if k == "message.poll_close"
        && let Some(pid) = op.entity()
        && let Some(msg) = w.messages.get(pid)
    {
        if msg.account_id.as_deref() != Some(author) {
            return record_write_fail(
                trace,
                Gate::G5Ownership,
                "poll_close_author",
                "forbidden",
                "only the poll's author can close it".into(),
            );
        }
        let ch = p.get("channel_id").and_then(Value::as_str);
        if msg.channel_id.is_some() && msg.channel_id.as_deref() != ch {
            return record_write_fail(
                trace,
                Gate::G5Ownership,
                "poll_close_channel",
                "forbidden",
                "a poll closes where it was posted".into(),
            );
        }
    }
    if k == "post.poll_close"
        && let Some(pid) = op.entity()
        && let Some(post) = w.posts.get(pid)
        && post.poll.is_some()
        && post.account_id != author
    {
        return record_write_fail(
            trace,
            Gate::G5Ownership,
            "poll_close_author",
            "forbidden",
            "only the poll's author can close it".into(),
        );
    }

    trace.push(TraceStep {
        gate: Gate::G5Ownership,
        passed: true,
        rule: "g5_ownership".into(),
        detail: "ownership & target checks passed".into(),
    });
    Ok(())
}

fn g5_replay_checks(
    w: &World,
    author: &str,
    op: &Op,
    replay: bool,
    trace: &mut Vec<TraceStep>,
) -> Result<(), (&'static str, String)> {
    if (replay || op.kind != "post.poll_close")
        && let Some(why) = check_foreign_scope(w, op)
    {
        return record_write_fail(trace, Gate::G5Ownership, "foreign_scope", "forbidden", why);
    }

    if let Some(space) = op.scope.strip_prefix("space:")
        && let Some(elsewhere) = check_foreign_space(w, op, space)
    {
        return record_write_fail(
            trace,
            Gate::G5Ownership,
            "foreign_space",
            "forbidden",
            format!("that {elsewhere} is in another space"),
        );
    }
    // References in posts/messages (`related_write_allowed` equivalent in G5)
    for key in op::REFERENCE_KEYS {
        if matches!(op.kind.as_str(), "message.send" | "message.forward")
            && let Some(mid) = op.payload.get(key).and_then(Value::as_str)
            && let Some(msg) = w.messages.get(mid)
            && msg.account_id.as_deref() != Some(author)
            && !message_is_public(msg.visibility.as_ref())
        {
            return record_write_fail(
                trace,
                Gate::G5Ownership,
                "refer_private",
                "forbidden",
                "message is private to another account".into(),
            );
        }
    }
    // IDENTITY §8.7, the part that needs no ledger: a "Delete forever" names a change of the account's, and a
    // restore copy of one a change that is deleted here (`ingest::admit_erase_group` has the rest)
    if crate::identity::held::is_erase(op) {
        use crate::identity::held::{NO_SUCH_CHANGE, NOT_DELETED_HERE, parse_item};
        let id = op.payload["review_id"].as_str().and_then(parse_item).map(|i| i.op_id);
        let change = id.and_then(|id| w.seen_ops.get(id)).filter(|c| c.scope == op.scope);
        let why = match change {
            None => Some(NO_SUCH_CHANGE),
            Some(c) if replay && !op::is_held_erased(&c.payload) => Some(NOT_DELETED_HERE),
            Some(_) => None,
        };
        if let Some(why) = why {
            return record_write_fail(trace, Gate::G5Ownership, "delete_forever", "forbidden", why.into());
        }
    }
    Ok(())
}

// ─── G6 State (§2.10, D-271, D-273, F12) ──────────────────────────────────────

/// **G6 State** (D-271, D-273): Closed chats are read-only with `chat_read_only` and reason.
/// State is a set of independent facts per chain; internal spaces keep their own rules.
fn g6_state_write(
    w: &World,
    op: &Op,
    erased_ancestors: &[(ErasedRecord, String)],
    trace: &mut Vec<TraceStep>,
) -> Result<(), (&'static str, String)> {
    let Some(space_id) = op.scope.strip_prefix("space:") else { return Ok(()) };
    let Some(sp) = w.spaces.get(space_id) else { return Ok(()) };
    if matches!(sp.kind.as_deref(), None | Some("internal")) {
        return Ok(());
    }
    let k = op.kind.as_str();
    let check_archived =
        matches!(k, "message.send" | "message.forward" | "message.edit" | "reaction.add" | "reaction.remove");
    let check_deleted = check_archived
        || matches!(k, "message.delete" | "message.restore" | "message.pin" | "message.unpin" | "message.poll_close")
        || (k == "channel.create" && op.payload.get("parent_message_id").is_some());
    if !check_deleted {
        return Ok(());
    }

    if sp.deleted {
        return record_write_fail(
            trace,
            Gate::G6State,
            "space_deleted",
            READ_ONLY_CODE,
            "This space was deleted".into(),
        );
    }
    if let Some((_erased, _)) = erased_ancestors.first() {
        return record_write_fail(
            trace,
            Gate::G6State,
            "parent_erased",
            READ_ONLY_CODE,
            "The message this thread belongs to was deleted".into(),
        );
    }
    if let Some(cid) = write_channel_id(w, op)
        && let Some(ch) = w.channels.get(&cid)
        && let Ok(walk) = walk_chain_raw(w, ch)
    {
        for step in &walk.hops {
            if step.deleted {
                return record_write_fail(
                    trace,
                    Gate::G6State,
                    "channel_deleted",
                    READ_ONLY_CODE,
                    "This channel was deleted".into(),
                );
            }
            if check_archived && step.archived {
                return record_write_fail(
                    trace,
                    Gate::G6State,
                    "channel_archived",
                    READ_ONLY_CODE,
                    "This channel was archived".into(),
                );
            }
        }
    }
    trace.push(TraceStep {
        gate: Gate::G6State,
        passed: true,
        rule: "g6_state".into(),
        detail: "chat writable".into(),
    });
    Ok(())
}

// ─── G7 Identity (§2.10, D-098, D-155, D-264, D-272) ──────────────────────────

/// **G7 Identity** (D-098, D-155, D-264, D-272): Calls `identity::access::server_chat_policy`
/// for speaking/reacting writes in non-internal spaces; unattributed writes require `Open`.
fn g7_identity_write(
    w: &World,
    author: &str,
    op: &Op,
    eff: &Effects,
    now: i64,
    trace: &mut Vec<TraceStep>,
) -> Result<(), (&'static str, String)> {
    if !matches!(
        op.kind.as_str(),
        "message.send" | "message.forward" | "message.edit" | "reaction.add" | "reaction.remove"
    ) {
        return Ok(());
    }
    let Some(space_id) = op.scope.strip_prefix("space:") else { return Ok(()) };
    let Some(sp) = w.spaces.get(space_id) else { return Ok(()) };
    if matches!(sp.kind.as_deref(), None | Some("internal")) {
        return Ok(());
    }
    let Some(cid) = write_channel_id(w, op) else { return Ok(()) };
    let dm = sp.kind.as_deref() == Some("dm");
    let text = if dm {
        "this private chat is kept to some of your members: only they can speak here"
    } else {
        "this chat is closed to some of your members: they can't speak here"
    };

    let Some(cfg) = w.identity_configs.get(author) else {
        return record_write_fail(trace, Gate::G7Identity, "identity_missing", "forbidden", text.into());
    };
    let Some(res) = w.resolve_identity(author, now) else {
        return record_write_fail(trace, Gate::G7Identity, "identity_unresolved", "forbidden", text.into());
    };
    let chats = w.chats_for(author);
    let policy = id_access::server_chat_policy(cfg, res.counted.value(), &chats, &cid);

    // §4.11: stored speakers read through the author's lineage at the policy's `now`, by the one
    // core rule the server's `speaker_denial` asks too
    let allowed = policy.speakers.allows_recorded(&cfg.lineage, &eff.attribution, now);
    if !allowed {
        return record_write_fail(trace, Gate::G7Identity, "speakers_policy", "forbidden", text.into());
    }
    trace.push(TraceStep {
        gate: Gate::G7Identity,
        passed: true,
        rule: "g7_identity".into(),
        detail: "speakers allowed".into(),
    });
    Ok(())
}

// ─── G8 Right (§2.10, D-047, D-053, D-054, D-081, D-132, D-133, D-442) ────────

/// **G8 Right** (D-047, D-053, D-054, D-081, D-132, D-133, D-442): Action permission bits,
/// effects (`attach`, `poll`, `aside`, depth <= 32), `restore::allowed`, specials, polls.
fn g8_right_write(
    w: &World,
    author: &str,
    op: &Op,
    eff: &Effects,
    now: i64,
    trace: &mut Vec<TraceStep>,
) -> Result<(), (&'static str, String)> {
    let k = op.kind.as_str();
    let p = &op.payload;

    // Thread depth check (owner included, D-442)
    if let Some(depth) = eff.thread_depth
        && depth > MAX_THREAD_DEPTH
    {
        return record_write_fail(trace, Gate::G8Right, "d442_depth_cap", TOO_DEEP_CODE, TOO_DEEP_MESSAGE.into());
    }

    // D-132 special channel rules (even for owner)
    if let Some(why) = check_special_rules(w, author, op) {
        return record_write_fail(trace, Gate::G8Right, "d132_special", "forbidden", why);
    }

    // Poll vote & nudge (account scope or chat-backed)
    if k == "poll.vote" {
        return check_poll_vote(w, author, op, now, trace);
    }
    if k == "poll.nudge" {
        return check_poll_nudge(w, author, op, now, trace);
    }

    // Space settings / sharing
    if k == "space.set_sharing"
        && let Some(sid) = op.scope.strip_prefix("space:")
        && let Some(sp) = w.spaces.get(sid)
    {
        if sp.kind.as_deref() != Some("shared") {
            return record_write_fail(
                trace,
                Gate::G8Right,
                "sharing_kind",
                "forbidden",
                "only shared spaces have sharing settings".into(),
            );
        }
        if sp.owner != author && !sp.members.get(author).is_some_and(|m| m.is_present) {
            return record_write_fail(
                trace,
                Gate::G8Right,
                "sharing_member",
                "forbidden",
                "only the space's members can do that".into(),
            );
        }
        return Ok(());
    }

    // Restore (`restore::allowed`, D-053: creator or latest deleter, never moderator by role)
    if k.ends_with(".restore") {
        // D-443: "which row does this op write as its own" is `sync::written_dep`, so the reference
        // finds the creator and deletes of the restored row exactly as `restore::allowed`'s callers do.
        let Some(dep) = crate::sync::written_dep(op) else {
            return record_write_fail(trace, Gate::G8Right, "restore_target", "forbidden", "no such item".into());
        };
        let related = w.entity_ops.get(&(dep.table.to_string(), dep.id.clone())).map(Vec::as_slice).unwrap_or(&[]);
        if !restore::allowed(k, &op.scope, &dep.id, author, related.iter()) {
            return record_write_fail(
                trace,
                Gate::G8Right,
                "restore_allowed",
                "forbidden",
                "only the creator or deleting account may restore this item".into(),
            );
        }
        // `channel.restore` duplicate special check already covered by `check_special_rules`
        return Ok(());
    }

    // Emoji uniqueness on create/set/restore
    if matches!(k, "emoji.create" | "emoji.set" | "emoji.restore") {
        let candidate = p.get("name").and_then(Value::as_str).map(str::to_string).or_else(|| {
            (k == "emoji.restore")
                .then(|| op.entity().and_then(|id| w.emojis.get(id)).map(|e| e.name.clone()))
                .flatten()
        });
        if let Some(name) = candidate {
            let rows: Vec<(&str, &str, bool)> =
                w.emojis.values().map(|e| (e.id.as_str(), e.name.as_str(), e.deleted)).collect();
            if !emoji::name_available(&name, op.entity().unwrap_or(""), rows) {
                return record_write_fail(
                    trace,
                    Gate::G8Right,
                    "emoji_name",
                    "conflict",
                    format!("emoji name :{name}: is already in use"),
                );
            }
        }
        return Ok(());
    }

    if k == "post.poll_close" {
        if !op.entity().and_then(|id| w.posts.get(id)).is_some_and(|p| p.poll.is_some()) {
            return record_write_fail(trace, Gate::G8Right, "poll_missing", "forbidden", "no such poll".into());
        }
        return Ok(());
    }

    let Some(space_id) = op.scope.strip_prefix("space:") else { return Ok(()) };
    let Some(sp) = w.spaces.get(space_id) else { return Ok(()) };
    let check_poll_present = |trace: &mut Vec<TraceStep>| -> Result<(), (&'static str, String)> {
        if !op.entity().and_then(|id| w.messages.get(id)).is_some_and(|m| m.poll.is_some()) {
            return record_write_fail(trace, Gate::G8Right, "poll_missing", "forbidden", "no such poll".into());
        }
        Ok(())
    };
    if sp.owner == author {
        if k == "message.poll_close" {
            return check_poll_present(trace);
        }
        return Ok(());
    }
    let role = sp.members.get(author).filter(|m| m.is_present).and_then(|m| m.role.as_deref());
    let manager = role == Some("admin") || (sp.kind.as_deref() == Some("dm") && role.is_some());

    if k == "space.join" {
        let invitee = p.get("account_id").and_then(Value::as_str).unwrap_or("");
        if invitee != author && sp.kind.as_deref() == Some("shared") && role != Some("admin") {
            if !can_space_perm(w, author, sp, "invite") {
                return record_write_fail(
                    trace,
                    Gate::G8Right,
                    "space_invite",
                    "forbidden",
                    "you don't have the invite permission in this space".into(),
                );
            }
            if !accounts_connected(w, author, invitee) {
                return record_write_fail(
                    trace,
                    Gate::G8Right,
                    "space_connected",
                    "forbidden",
                    "you can only add people you follow or who follow you".into(),
                );
            }
            return Ok(());
        }
    }
    if k == "space.leave" && p.get("account_id").and_then(Value::as_str) == Some(author) && role.is_some() {
        return Ok(());
    }
    if k.starts_with("space.") {
        if !manager || sp.kind.as_deref() == Some("dm") {
            return record_write_fail(
                trace,
                Gate::G8Right,
                "space_admin",
                "forbidden",
                "only the space's owner or an admin can do that".into(),
            );
        }
        return Ok(());
    }

    if k == "channel.create" && p.get("parent_message_id").is_none() {
        if !manager {
            return record_write_fail(
                trace,
                Gate::G8Right,
                "channel_create",
                "forbidden",
                "only the space's owner or an admin can add channels".into(),
            );
        }
        return Ok(());
    }

    let root =
        write_channel_id(w, op).and_then(|cid| w.channels.get(&cid)).and_then(|ch| match walk_chain_raw(w, ch) {
            Ok(walk) => Some(walk.root),
            Err(ChainError::ErasedAncestor { resolved_root: Some((root, _)), .. }) => Some(root),
            Err(_) => None,
        });
    let check_perm = |perm: &str| -> Result<(), (&'static str, String)> {
        let Some(root_ch) = root else {
            return Err(("forbidden", "no such channel".into()));
        };
        if !can_channel_perm(w, author, sp, root_ch, perm) {
            return Err(("forbidden", format!("you don't have the {perm} permission in this channel")));
        }
        Ok(())
    };

    if matches!(k, "message.send" | "message.forward" | "message.edit") {
        for perm in ["send", "attach", "poll", "aside"] {
            if eff.added_perms.contains(perm) {
                check_perm(perm).map_err(|(c, t)| {
                    trace.push(TraceStep {
                        gate: Gate::G8Right,
                        passed: false,
                        rule: format!("perm_{perm}"),
                        detail: t.clone(),
                    });
                    (c, t)
                })?;
            }
        }
        return Ok(());
    }
    if matches!(k, "reaction.add" | "reaction.remove") {
        return check_perm("react");
    }
    if matches!(k, "message.pin" | "message.unpin") {
        return check_perm("pin");
    }
    if k == "channel.create" && p.get("parent_message_id").is_some() {
        return check_perm("thread");
    }
    if k.starts_with("channel.") {
        return check_perm("manage");
    }
    if k == "message.delete" {
        let is_own =
            op.entity().and_then(|id| w.messages.get(id)).is_some_and(|m| m.account_id.as_deref() == Some(author));
        return check_perm(if is_own { "view" } else { "manage" });
    }
    if k == "message.poll_close" {
        check_perm("view")?;
        return check_poll_present(trace);
    }
    if k.starts_with("read.") {
        return check_perm("view");
    }
    if k.starts_with("attachment.") {
        return Ok(());
    }
    if role.is_none() {
        return record_write_fail(
            trace,
            Gate::G8Right,
            "space_member",
            "forbidden",
            "only the space's members can do that".into(),
        );
    }
    Ok(())
}

// ─── Supporting pure checks ──────────────────────────────────────────────────

/// **G1, the `seal1` version gate** (ENCRYPTION §9.1, D-487, D-503): a device whose sealed account
/// needs a capability its `hello.caps` lacks writes nothing — every push, plain spaces included, live
/// and in a restore replay (a standing gate, unlike the identity gate's replay pass). The server asks
/// it first (after the duplicate check), before any shape (§4.9 "Algorithm checks" step 0); a
/// suspended account's push is held `suspended` before it, so this one passes those. An account is
/// sealed once a root is applied ([`World::keys`]); then it needs `seal1`.
fn g1_seal_gate(w: &World, s: &Subject, trace: &mut Vec<TraceStep>) -> Result<(), (&'static str, String)> {
    let Principal::Device { caps, .. } = &s.principal else { return Ok(()) };
    if w.accounts.get(&s.account).is_some_and(|a| a.suspended) {
        return Ok(());
    }
    let mut needs: Vec<&str> = Vec::new();
    if w.keys.sealed(&s.account) {
        needs.push(crate::sync::CAP_SEAL1);
    }
    if let Some(a) = w.accounts.get(&s.account) {
        for n in &a.needs {
            if !n.starts_with("ident") && !needs.contains(&n.as_str()) {
                needs.push(n.as_str());
            }
        }
    }
    if !crate::sync::gates_met(caps, &needs) {
        return record_write_fail(
            trace,
            Gate::G1Standing,
            "seal_gate",
            "upgrade_required",
            crate::sync::UPGRADE_REQUIRED_TEXT.into(),
        );
    }
    Ok(())
}

/// **G1, the identity capability gate** (IDENTITY §11.2, D-185, D-536): whether the device lacks
/// any exact identity capability its account needs (`sync::gates_met`). Asked right after the seal
/// gate, which wins, and before any shape or pending file: the first thing such a device is told
/// is to update, and the op is judged by the other rules when it is sent again. Live only: a
/// restore replay puts back what was accepted once. A suspended account's push is held before it.
fn below_level(w: &World, s: &Subject) -> bool {
    let Principal::Device { caps, .. } = &s.principal else { return false };
    w.accounts.get(&s.account).is_some_and(|a| {
        if a.suspended {
            return false;
        }
        let ident_needs: Vec<&str> = a.needs.iter().filter(|n| n.starts_with("ident")).map(String::as_str).collect();
        !crate::sync::gates_met(caps, &ident_needs)
    })
}

/// What a device [`below_level`] still writes: its read marks, and the prefs of its own device.
fn below_level_may_write(s: &Subject, op: &Op) -> bool {
    let Principal::Device { device_id, .. } = &s.principal else { return false };
    match op.kind.as_str() {
        "read.mark" | "read.set" => true,
        "pref.set" => op.payload.get("device").and_then(Value::as_str) == Some(device_id.as_str()),
        _ => false,
    }
}

/// The device that wrote `op`: the session's live, the op's own in a restore replay (as the server
/// stamps and keeps it).
fn writing_device(s: &Subject, op: &Op, preserved: bool) -> String {
    let session = match &s.principal {
        Principal::Device { device_id, .. } => device_id.clone(),
        Principal::ServerDevice => SERVER_DEVICE.to_string(),
        Principal::Token { .. } => "token:".to_string(),
    };
    if preserved { op.device_id.clone().unwrap_or(session) } else { session }
}

/// **G5, key records** (E2a, ENCRYPTION §4.8): the record against the account's applied state —
/// the server's `keys::against`, the same core function over [`World::keys`]. Both modes ask it; a
/// replay asks less of registrations a restore may have lost (`keys::records::Push::replay`).
fn g5_keys(
    w: &World,
    s: &Subject,
    author: &str,
    op: &Op,
    preserved: bool,
    trace: &mut Vec<TraceStep>,
) -> Result<(), (&'static str, String)> {
    if !crate::keys::records::is_key_record(&op.kind) {
        return Ok(());
    }
    let writer = writing_device(s, op, preserved);
    let push = crate::keys::records::Push { account: author, device: &writer, replay: preserved };
    match crate::keys::records::against(&op.kind, &op.payload, push, &w.keys) {
        Ok(()) => Ok(()),
        Err(r) => record_write_fail(trace, Gate::G5Ownership, "key_against", r.code, r.message),
    }
}

fn record_write_fail(
    trace: &mut Vec<TraceStep>,
    gate: Gate,
    rule: &str,
    code: &'static str,
    text: String,
) -> Result<(), (&'static str, String)> {
    trace.push(TraceStep { gate, passed: false, rule: rule.into(), detail: text.clone() });
    Err((code, text))
}

fn can_write_scope(w: &World, account: &str, scope: &str, is_space_create: bool) -> bool {
    if scope == "server" {
        return w.accounts.get(account).is_some_and(|a| a.exists && a.is_admin);
    }
    can_access_scope(w, account, scope, is_space_create)
}

fn can_access_scope(w: &World, account: &str, scope: &str, is_space_create: bool) -> bool {
    if !w.accounts.get(account).is_some_and(|a| a.exists) {
        return false;
    }
    if scope == "server" {
        return true;
    }
    if let Some(id) = scope.strip_prefix("account:") {
        return id == account;
    }
    if let Some(sid) = scope.strip_prefix("space:") {
        return match w.spaces.get(sid) {
            Some(sp) => account_reaches_space(w, account, sp),
            None => is_space_create,
        };
    }
    false
}

fn check_front_write_ownership(w: &World, author: &str, op: &Op) -> Option<String> {
    if !op.kind.starts_with("front.") {
        return None;
    }
    if op.scope != format!("account:{author}") {
        return Some("front changes belong to the owning account".into());
    }
    let Ok(Some(ev)) = FrontEvent::from_op(author, op) else { return None };
    let subjects: Vec<(SubjectType, &str)> = match &ev.action {
        FrontHistAction::Change(
            FrontChange::Switch { entries, .. } | FrontChange::Amend { entries: Some(entries), .. },
        ) => entries.iter().map(|e| (e.subject_type, e.subject_id.as_str())).collect(),
        FrontHistAction::Change(FrontChange::Add { entry, .. }) => vec![(entry.subject_type, &entry.subject_id)],
        FrontHistAction::Change(FrontChange::Update { subject_type, subject_id, .. }) => {
            vec![(*subject_type, subject_id)]
        }
        FrontHistAction::Change(FrontChange::Remove { .. }) => vec![],
        _ => vec![],
    };
    for (st, sid) in subjects {
        let foreign = match st {
            SubjectType::Member => w.members.get(sid).is_some_and(|m| m.account_id != author),
            SubjectType::Group => w.member_groups.get(sid).is_some_and(|g| g.account_id != author),
            SubjectType::State => {
                w.first_scope("custom_state", sid).is_some_and(|sc| sc != format!("account:{author}"))
            }
        };
        if foreign {
            return Some("front subjects belong to the owning account".into());
        }
    }
    None
}

fn check_foreign_scope(w: &World, op: &Op) -> Option<String> {
    let Known::Yes(spec) = op::validate(op).ok()? else { return None };
    // A follower's prefs live in the *follower's* scope (D-066), not the follow's first scope
    // (the target's account). Check that scope matches the follow's `follower_account_id` when
    // known, through the single `op::follow_prefs_scope_ok` choke point (D-443).
    if op.kind == "follow.set_prefs" {
        let id = op.entity()?;
        let follower =
            w.follows.get(id).map(|f| f.follower_account_id.as_str()).filter(|f| !f.is_empty()).or_else(|| {
                w.entity_ops.get(&("follow".to_string(), id.to_string())).and_then(|ops| {
                    ops.iter().find(|o| o.kind == "follow.request").and_then(|o| {
                        o.payload
                            .get("follower_account_id")
                            .and_then(Value::as_str)
                            .or(o.account_id.as_deref())
                            .or_else(|| o.scope.strip_prefix("account:"))
                            .filter(|f| !f.is_empty())
                    })
                })
            });
        return follower
            .filter(|f| !op::follow_prefs_scope_ok(&op.scope, f))
            .map(|_| "that follow belongs to another account".to_string());
    }
    let table = op::home_table(spec)?;
    if matches!(op.kind.as_str(), "account.set" | "system.set") {
        return (op.scope.strip_prefix("account:") != op.entity())
            .then(|| format!("that {table} belongs to another account"));
    }
    let id = op.entity()?;
    let existing_scope = w.first_scope(table, id)?;
    if existing_scope != op.scope {
        let whose = if op.scope.starts_with("space:") { "is in another space" } else { "belongs to another account" };
        return Some(format!("that {table} {whose}"));
    }
    None
}

fn check_foreign_space(w: &World, op: &Op, space: &str) -> Option<&'static str> {
    let p = &op.payload;
    let k = op.kind.as_str();
    let ch_space = |cid: &str| -> Option<Option<&str>> {
        let ch = w.channels.get(cid)?;
        match walk_chain_raw(w, ch) {
            Ok(walk) => Some(Some(walk.space.id.as_str())),
            Err(ChainError::ErasedAncestor { resolved_root: Some((_, space)), .. }) => Some(Some(space.id.as_str())),
            Err(_) => Some(ch.space_id.as_deref()),
        }
    };
    let check_ch = |cid: Option<&str>| -> bool { cid.and_then(ch_space).flatten().is_some_and(|s| s != space) };
    let check_msg = |mid: Option<&str>| -> bool {
        let Some((id, msg)) = mid.and_then(|id| Some((id, w.messages.get(id)?))) else { return false };
        let home = match msg.channel_id.as_deref() {
            // until its channel arrives a message is in the space its send was written in
            Some(cid) if !w.channels.contains_key(cid) => {
                w.first_scope("message", id).and_then(|scope| scope.strip_prefix("space:"))
            }
            cid => cid.and_then(ch_space).flatten(),
        };
        home.is_some_and(|s| s != space)
    };
    if k == "channel.create" {
        if p.get("space_id").and_then(Value::as_str).is_some_and(|s| !s.is_empty() && s != space) {
            return Some("channel");
        }
        if let Some(id) = op.entity()
            && let Some(ch) = w.channels.get(id)
        {
            if ch.space_id.as_deref().is_some_and(|home| home != space) {
                return Some("channel");
            }
            // Match `access::write::owner::foreign_space` (StandingSite::ForeignSpace): all four create-only
            // structural fields on an existing channel are immutable in both Live and Replay, while
            // matching repeated creates remain valid.
            for (key, before) in [
                ("space_id", ch.space_id.as_deref()),
                ("kind", ch.kind.as_deref()),
                ("parent_message_id", ch.parent_message_id.as_deref()),
                ("special", ch.special.as_deref()),
            ] {
                if let Some(after) = p.get(key)
                    && after.as_str() != before
                {
                    return Some("channel (its structural fields are create-only)");
                }
            }
        }
        if check_msg(p.get("parent_message_id").and_then(Value::as_str)) {
            return Some("message");
        }
        return None;
    }
    if k.starts_with("channel.") && check_ch(op.entity()) {
        return Some("channel");
    }
    if matches!(k, "message.send" | "message.forward") {
        if check_ch(p.get("channel_id").and_then(Value::as_str)) {
            return Some("channel");
        }
        if check_msg(op.entity()) {
            return Some("message");
        }
    }
    if matches!(
        k,
        "message.edit"
            | "message.delete"
            | "message.restore"
            | "message.pin"
            | "message.unpin"
            | "message.poll_close"
            | "handover.ack"
            | "checklist.set"
    ) && check_msg(op.entity())
    {
        return Some("message");
    }
    if k.starts_with("reaction.") && p.get("target_type").and_then(Value::as_str) != Some("post") {
        let tid = p
            .get("target_id")
            .and_then(Value::as_str)
            .or_else(|| p.get("message_id").and_then(Value::as_str))
            .or(op.entity());
        if check_msg(tid) {
            return Some("message");
        }
    }
    if k.starts_with("read.")
        && (check_ch(p.get("channel_id").and_then(Value::as_str))
            || check_msg(p.get("message_id").and_then(Value::as_str)))
    {
        return Some("channel");
    }
    None
}

fn check_account_entity_refs(w: &World, author: &str, op: &Op) -> Option<String> {
    let p = |key: &str| op.payload.get(key).and_then(Value::as_str);
    match op.kind.as_str() {
        "pref.set" => {
            if let Some(key) = p("key")
                && crate::identity::access::chat_exclude_channel(key).is_some()
                && let Some(ids) = op.payload.get("value").and_then(Value::as_array)
                && ids
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|m| w.members.get(m).is_some_and(|r| r.account_id != author))
            {
                return Some("that member belongs to another account".into());
            }
        }
        "field.set_value" => {
            if let Some(m) = p("member_id")
                && w.members.get(m).is_some_and(|r| r.account_id != author)
            {
                return Some("that member belongs to another account".into());
            }
            if let Some(f) = p("field_id")
                && w.fields.get(f).is_some_and(|a| a != author)
            {
                return Some("that field belongs to another account".into());
            }
        }
        "highlight.add" | "highlight.reorder" | "highlight.remove" => {
            if let Some(m) = p("profile_member_id")
                && w.members.get(m).is_some_and(|r| r.account_id != author)
            {
                return Some("that member belongs to another account".into());
            }
        }
        "group.add_member" | "group.remove_member" => {
            if let Some(m) = p("member_id")
                && w.members.get(m).is_some_and(|r| r.account_id != author)
            {
                return Some("that member belongs to another account".into());
            }
        }
        // a relationship's type is one of the author's own (D-119; the server's
        // `ingest::foreign_reference`, review r9 medium 3)
        "relationship.set" => {
            for (table, id) in crate::identity::condition::references(op) {
                let foreign = match table {
                    "member" => w.members.get(id).is_some_and(|m| m.account_id != author),
                    "member_group" => w.member_groups.get(id).is_some_and(|g| g.account_id != author),
                    "named_front" | "front_layer" => {
                        let owns = |acct: &str| {
                            let current = w.front_current_at(acct, i64::MAX);
                            if table == "named_front" {
                                current.system.fronts.contains_key(id)
                            } else {
                                current.system.layers.contains_key(id)
                            }
                        };
                        !owns(author) && w.accounts.keys().any(|a| a != author && owns(a))
                    }
                    _ => false,
                };
                if foreign {
                    return Some(format!("that {table} belongs to another account"));
                }
            }
            for end in op.payload["ends"].as_array().into_iter().flatten() {
                let Some(id) = end["id"].as_str() else { continue };
                if end["kind"] == "group" {
                    if w.member_groups.get(id).is_some_and(|g| g.account_id != author) {
                        return Some("that group belongs to another account".into());
                    }
                } else if w.members.get(id).is_some_and(|m| m.account_id != author) {
                    return Some("that member belongs to another account".into());
                }
            }
            if let Some(t) = p("type_id")
                && w.relationship_types.get(t).is_some_and(|owner| owner != author)
            {
                return Some("that relationship type belongs to another account".into());
            }
        }
        // IDENTITY §3.2 (I3a/I3f): every check `remap::refusal` runs beyond `op::validate_new`:
        // own members, own companion ops, immutable create id, and full-scope live-member coverage.
        "remap.create" => {
            let Ok(r) = serde_json::from_value::<crate::identity::lineage::Remap>(op.payload.clone()) else {
                return None;
            };
            let mut named: Vec<&str> =
                r.entries.iter().flat_map(|e| e.from.iter().chain(e.to.iter())).map(String::as_str).collect();
            named.extend(r.root.as_deref());
            named.extend(r.maintainer.as_deref());
            if named.iter().any(|m| w.members.get(*m).is_some_and(|x| x.account_id != author)) {
                return Some(crate::identity::lineage::FOREIGN_MEMBER.into());
            }
            if r.companion_ids.iter().any(|id| {
                w.seen_ops.get(id.as_str()).and_then(|o| o.account_id.as_deref()).is_some_and(|a| a != author)
            }) {
                return Some("This remap names a change of another account.".into());
            }
            if op.entity().is_some_and(|id| w.remaps.contains(id)) {
                return Some("that remap already exists".into());
            }
            if r.scope == crate::identity::lineage::RemapScope::Full
                && w.members
                    .values()
                    .any(|m| m.account_id == author && !m.deleted && !m.archived && !named.contains(&m.id.as_str()))
            {
                return Some(crate::identity::lineage::FULL_NAMES_EVERY_MEMBER.into());
            }
        }
        "message.send" | "message.edit" | "message.forward" | "post.create" | "post.edit" => {
            for aid in
                op.payload.get("attachments").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
            {
                if w.attachments.get(aid).is_some_and(|a| a.account_id.as_deref() != Some(author)) {
                    return Some("that attachment belongs to another account".into());
                }
            }
        }
        _ => {}
    }
    None
}

fn check_foreign_item_owner(w: &World, author: &str, op: &Op) -> Option<String> {
    let spec = op::spec(&op.kind)?;
    let id = op.entity()?;
    let owner = match (spec.table, spec.action) {
        ("relationship", op::Action::Set | op::Action::Delete) => {
            w.relationships.get(id).map(|r| r.account_id.as_str())
        }
        (
            "post",
            op::Action::Append | op::Action::Revise | op::Action::Set | op::Action::Delete | op::Action::Restore,
        ) => w.posts.get(id).map(|p| p.account_id.as_str()),
        ("message", op::Action::Append) => w.messages.get(id).and_then(|m| m.account_id.as_deref()),
        ("attachment", op::Action::Append | op::Action::Set) => {
            w.attachments.get(id).and_then(|a| a.account_id.as_deref())
        }
        _ => return None,
    };
    owner.filter(|o| *o != author).map(|_| format!("that {} belongs to another account", spec.table))
}

fn collect_author_strs<'a>(v: Option<&'a Value>, out: &mut Vec<&'a str>) {
    out.extend(v.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str));
}

fn check_foreign_speaker(w: &World, author: &str, op: &Op) -> Option<String> {
    let k = op.kind.as_str();
    if !(k.starts_with("message.")
        || k.starts_with("reaction.")
        || k.starts_with("post.")
        || k.starts_with("handover.")
        || k.starts_with("checklist."))
    {
        return None;
    }
    let mut named: Vec<&str> = Vec::new();
    collect_author_strs(op.payload.get("authors"), &mut named);
    for seg in op.payload.get("segments").and_then(Value::as_array).into_iter().flatten() {
        collect_author_strs(seg.get("authors"), &mut named);
    }
    named.extend(op.payload.get("member_id").and_then(Value::as_str));
    named.extend(op.member_id.as_deref());
    for id in named {
        if w.members.get(id).is_some_and(|m| m.account_id != author) {
            return Some("that member belongs to another account".into());
        }
    }
    None
}

fn check_relationship_target(w: &World, author: &str, op: &Op) -> Option<String> {
    if op.kind != "relationship.set" {
        return None;
    }
    if let Some(from) = op.payload.get("from_member_id").and_then(Value::as_str)
        && w.members.get(from).is_some_and(|m| m.account_id != author)
    {
        // the server's `ingest::foreign_reference` wording, so the two answer text-identically
        return Some("that member belongs to another account".into());
    }
    let existing = op.entity().and_then(|id| w.relationships.get(id)).filter(|r| r.account_id == author);
    if !op.payload.as_object().is_some_and(|p| p.contains_key("to_kind") || p.contains_key("to_id")) {
        return None;
    }
    let to_kind =
        op.payload.get("to_kind").and_then(Value::as_str).or_else(|| existing.and_then(|r| r.to_kind.as_deref()));
    if to_kind == Some("external") {
        return None;
    }
    let to_id = op.payload.get("to_id").and_then(Value::as_str).or_else(|| existing.and_then(|r| r.to_id.as_deref()));
    let Some(tid) = to_id else { return Some("relationship target unavailable".into()) };
    let member_id = match to_kind {
        Some("member") => Some(tid.to_string()),
        Some("account") => w.accounts.get(tid).filter(|a| a.kind == "person").and_then(|_| {
            w.members.values().find(|m| m.account_id == tid && m.is_self && !m.deleted).map(|m| m.id.clone())
        }),
        _ => None,
    };
    if member_id.and_then(|mid| w.members.get(&mid)).is_some_and(|m| member_profile_open(w, author, m)) {
        None
    } else {
        Some("relationship target unavailable".into())
    }
}

fn check_handle_conflict(w: &World, author: &str, op: &Op) -> Option<String> {
    if op.kind == "account.set"
        && let Some(given) = op.payload.get("handle").filter(|h| !h.is_null())
    {
        // the server's `handles::refused` shape rule (`handles::valid_claim`, any non-null value
        // that is not a valid claim), so a preserved invalid claim is refused in a replay too
        // (review r9 medium 3; G0 stands in both modes)
        let Some(raw) = given.as_str().filter(|h| handles::valid_claim(h)) else {
            return Some(handles::INVALID_CLAIM.into());
        };
        let h = handles::normalize_claim(raw);
        let taken_by_acc = w.accounts.values().any(|a| a.id != author && a.handle.as_deref() == Some(h.as_str()));
        let taken_by_mem = w.members.values().any(|m| !m.deleted && m.handles.iter().any(|c| c == &h));
        if taken_by_acc || taken_by_mem {
            return Some(format!("handle @{h} is already taken"));
        }
    }
    if matches!(op.kind.as_str(), "member.create" | "member.set")
        && let Some(raws) = op.payload.get("handles").and_then(Value::as_array)
    {
        let self_id = op.entity().unwrap_or("");
        for raw in raws.iter().filter_map(Value::as_str) {
            let h = handles::normalize_claim(raw);
            let taken_by_acc = w.accounts.values().any(|a| a.handle.as_deref() == Some(h.as_str()));
            let taken_by_mem =
                w.members.values().any(|m| !m.deleted && m.id != self_id && m.handles.iter().any(|c| c == &h));
            if taken_by_acc || taken_by_mem {
                return Some(format!("handle @{h} is already taken"));
            }
        }
    }
    None
}

fn check_special_rules(w: &World, author: &str, op: &Op) -> Option<String> {
    let space_id = op.scope.strip_prefix("space:")?;
    let sp = w.spaces.get(space_id)?;
    let p = &op.payload;
    match op.kind.as_str() {
        "channel.create" => {
            let special = p.get("special").and_then(Value::as_str)?;
            if sp.kind.as_deref() != Some("internal") || sp.owner != author {
                return Some("only a system's own space has Handover and Notes".into());
            }
            let live = w.channels.values().any(|c| {
                c.space_id.as_deref() == Some(space_id)
                    && c.special.as_deref() == Some(special)
                    && !c.deleted
                    && Some(c.id.as_str()) != op.entity()
            });
            if live {
                return Some(format!("this space already has its {special} channel; restore it instead"));
            }
        }
        "channel.restore" => {
            if let Some(cid) = op.entity()
                && let Some(special) = w.channels.get(cid).and_then(|c| c.special.as_deref())
                && w.channels.values().any(|c| {
                    c.space_id.as_deref() == Some(space_id)
                        && c.special.as_deref() == Some(special)
                        && !c.deleted
                        && c.id != cid
                })
            {
                return Some(format!("this space already has another {special} channel"));
            }
        }
        "channel.set_permission" => {
            if op.entity().and_then(|cid| w.channels.get(cid)).and_then(|c| c.special.as_ref()).is_some() {
                return Some("Handover and Notes are never shared".into());
            }
        }
        "space.join" if sp.kind.as_deref() == Some("internal") => {
            if p.get("account_id").and_then(Value::as_str).is_some_and(|a| a != sp.owner) {
                return Some("a system's own space is never shared; share a channel instead".into());
            }
        }
        "message.send" if p.get("handover").is_some_and(|h| !h.is_null()) => {
            let special = p
                .get("channel_id")
                .and_then(Value::as_str)
                .and_then(|cid| w.channels.get(cid))
                .and_then(|c| c.special.as_deref());
            if special != Some("handover") || sp.owner != author {
                return Some("a handover goes in the Handover channel".into());
            }
        }
        "handover.ack" | "checklist.set" => {
            if sp.owner != author {
                return Some("only the system takes its own handovers".into());
            }
            let def = op
                .entity()
                .and_then(|mid| w.messages.get(mid))
                .filter(|m| !m.deleted)
                .filter(|m| {
                    m.channel_id.as_deref().and_then(|c| w.channels.get(c)).and_then(|c| c.special.as_deref())
                        == Some("handover")
                })
                .and_then(|m| m.handover.as_ref())
                .and_then(handover::definition);
            let Some(def) = def else { return Some("no such handover".into()) };
            let own_live = p
                .get("member_id")
                .and_then(Value::as_str)
                .and_then(|mid| w.members.get(mid))
                .is_some_and(|m| m.account_id == author && !m.deleted);
            if !own_live {
                return Some("a handover is taken as one of the system's own members".into());
            }
            if op.kind == "checklist.set"
                && !def.checklist.iter().any(|i| Some(i.id.as_str()) == p.get("item_id").and_then(Value::as_str))
            {
                return Some("that handover's checklist has no such item".into());
            }
        }
        _ => {}
    }
    None
}

fn check_poll_vote(
    w: &World,
    author: &str,
    op: &Op,
    now: i64,
    trace: &mut Vec<TraceStep>,
) -> Result<(), (&'static str, String)> {
    let Some(pid) = op.entity() else {
        return record_write_fail(trace, Gate::G8Right, "poll_missing", "forbidden", "no such poll".into());
    };
    let Some(def) = w
        .messages
        .get(pid)
        .and_then(|m| m.poll.as_ref().map(|p| (p, m.poll_closed_at)))
        .or_else(|| w.posts.get(pid).and_then(|post| post.poll.as_ref().map(|p| (p, post.poll_closed_at))))
    else {
        return record_write_fail(trace, Gate::G8Right, "poll_missing", "forbidden", "no such poll".into());
    };
    if !poll::is_open(def.0, def.1, now) {
        return record_write_fail(trace, Gate::G8Right, "poll_closed", "forbidden", "this poll has closed".into());
    }
    let choices = poll::choices(op.payload.get("choices").unwrap_or(&Value::Null)).unwrap_or_default();
    if let Err(why) = poll::check_vote(def.0, &choices) {
        return record_write_fail(trace, Gate::G8Right, "poll_choices", "forbidden", why.into());
    }
    let member_ok = op
        .payload
        .get("member_id")
        .and_then(Value::as_str)
        .and_then(|id| w.members.get(id))
        .is_some_and(|m| m.account_id == author && !m.deleted);
    if !member_ok {
        return record_write_fail(
            trace,
            Gate::G8Right,
            "poll_member",
            "forbidden",
            "a vote must be one of your own members".into(),
        );
    }
    Ok(())
}

fn check_poll_nudge(
    w: &World,
    author: &str,
    op: &Op,
    now: i64,
    trace: &mut Vec<TraceStep>,
) -> Result<(), (&'static str, String)> {
    let Some(pid) = op.entity() else {
        return record_write_fail(trace, Gate::G8Right, "poll_missing", "forbidden", "no such poll".into());
    };
    let Some(def) = w
        .messages
        .get(pid)
        .and_then(|m| m.poll.as_ref().map(|p| (p, m.poll_closed_at)))
        .or_else(|| w.posts.get(pid).and_then(|post| post.poll.as_ref().map(|p| (p, post.poll_closed_at))))
    else {
        return record_write_fail(trace, Gate::G8Right, "poll_missing", "forbidden", "no such poll".into());
    };
    if !poll::is_open(def.0, def.1, now) {
        return record_write_fail(trace, Gate::G8Right, "poll_closed", "forbidden", "this poll has closed".into());
    }
    let members = poll::nudged(op.payload.get("member_ids").unwrap_or(&Value::Null)).unwrap_or_default();
    let by = op.payload.get("by_member_id").and_then(Value::as_str);
    for mid in members.iter().map(String::as_str).chain(by) {
        if !w.members.get(mid).is_some_and(|m| m.account_id == author && !m.deleted && !m.archived) {
            return record_write_fail(
                trace,
                Gate::G8Right,
                "poll_nudge_members",
                "forbidden",
                "a nudge is from and to your own members".into(),
            );
        }
    }
    Ok(())
}

fn accounts_connected(w: &World, a: &str, b: &str) -> bool {
    a == b
        || w.follows.values().any(|f| {
            f.status == "active"
                && ((f.follower_account_id == a && f.target_account_id == b)
                    || (f.follower_account_id == b && f.target_account_id == a))
        })
}

fn write_channel_id(w: &World, op: &Op) -> Option<String> {
    let k = op.kind.as_str();
    if matches!(k, "message.send" | "message.forward") {
        return op
            .entity()
            .and_then(|id| w.messages.get(id))
            .and_then(|m| m.channel_id.clone())
            .or_else(|| op.payload.get("channel_id").and_then(Value::as_str).map(str::to_string));
    }
    if k.starts_with("message.")
        || k.starts_with("reaction.")
        || k.starts_with("handover.")
        || k.starts_with("checklist.")
    {
        return subject_id(op).and_then(|mid| w.messages.get(&mid)).and_then(|m| m.channel_id.clone());
    }
    if k == "channel.create" {
        return op
            .payload
            .get("parent_message_id")
            .and_then(Value::as_str)
            .and_then(|pm| w.messages.get(pm))
            .and_then(|m| m.channel_id.clone());
    }
    if k.starts_with("channel.") {
        return op.entity().map(str::to_string);
    }
    if k.starts_with("read.") {
        return op
            .payload
            .get("channel_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| subject_id(op).and_then(|mid| w.messages.get(&mid)).and_then(|m| m.channel_id.clone()));
    }
    None
}

fn perm_level_from_map(
    map: &std::collections::BTreeMap<(String, String), crate::access::reference::world::PermOverride>,
    tt: &str,
    tid: &str,
) -> Option<PermLevel> {
    map.get(&(tt.to_string(), tid.to_string()))
        .map(|ov| PermLevel { allow: ov.allow.iter().cloned().collect(), deny: ov.deny.iter().cloned().collect() })
}

pub(crate) fn can_channel_perm(_w: &World, account: &str, sp: &SpaceRecord, root: &ChannelRecord, perm: &str) -> bool {
    if sp.owner == account {
        return true;
    }
    if root.special.is_some() {
        return false;
    }
    let role = sp.members.get(account).filter(|m| m.is_present).and_then(|m| m.role.clone());
    let levels = Levels {
        manager: role.as_deref() == Some("admin") || (sp.kind.as_deref() == Some("dm") && role.is_some()),
        role: role.clone(),
        roles: sp.roles.clone(),
        channel: Place {
            account: perm_level_from_map(&root.perms, "account", account),
            role: role.as_deref().and_then(|r| perm_level_from_map(&root.perms, "role", r)),
            everyone: perm_level_from_map(&root.perms, "role", "everyone"),
        },
        space: Place {
            account: perm_level_from_map(&sp.perms, "account", account),
            role: role.as_deref().and_then(|r| perm_level_from_map(&sp.perms, "role", r)),
            everyone: perm_level_from_map(&sp.perms, "role", "everyone"),
        },
    };
    perms::can(&levels, perm)
}

pub(crate) fn can_space_perm(w: &World, account: &str, sp: &SpaceRecord, perm: &str) -> bool {
    let _ = w;
    if sp.owner == account {
        return true;
    }
    if !SPACE_ONLY.contains(&perm) {
        return false;
    }
    let role = sp.members.get(account).filter(|m| m.is_present).and_then(|m| m.role.clone());
    let levels = Levels {
        manager: role.as_deref() == Some("admin") || (sp.kind.as_deref() == Some("dm") && role.is_some()),
        role: role.clone(),
        roles: sp.roles.clone(),
        channel: Place::default(),
        space: Place {
            account: perm_level_from_map(&sp.perms, "account", account),
            role: role.as_deref().and_then(|r| perm_level_from_map(&sp.perms, "role", r)),
            everyone: perm_level_from_map(&sp.perms, "role", "everyone"),
        },
    };
    perms::can(&levels, perm)
}

/// The item rule for an **erased** ancestor (`ACCESS.md` §2.3 G3, D-463), on the fields a purge
/// keeps: its author, receive time and `{"mode": ...}`-only visibility. An account that could read
/// the purged message keeps the thread's structure for reading; everything else fails closed. A
/// legacy bare `{"purged":true}` tombstone has no visibility and is never public.
/// Search's clear-chat cutoff on an **erased** hop (`chat_hidden:<channel>`, D-097; 1a review r4
/// medium): a purged parent at or before the reader's cutoff for the channel it lived in hides the
/// descendant, the same rule the server's `search_view` applies to a live ancestor and to a purged
/// parent's occurrence time. A tombstone that kept no occurrence time fails open, as before.
fn erased_not_cleared(w: &World, account: &str, er: &ErasedRecord, channel: Option<&str>) -> bool {
    let (Some(ch), Some(at)) = (channel, er.occurred_at) else { return true };
    w.clear_cutoff(account, ch).is_none_or(|cut| at > cut)
}
fn erased_ancestor_ok(w: &World, s: &Subject, space: &SpaceRecord, root: &ChannelRecord, er: &ErasedRecord) -> bool {
    let acct = s.account.as_str();
    let is_author = er.account_id.as_deref() == Some(acct);
    // 1. Aside rule on the kept visibility
    let public = er.visibility.as_ref().and_then(|v| v.get("mode")).and_then(Value::as_str) == Some("all");
    if !is_author && !public {
        return false;
    }
    // 2. Token own-only
    if matches!(s.principal, Principal::Token { own_only: true, .. }) && !is_author {
        return false;
    }
    // 3. History window on the kept receive time
    if !is_author {
        let Some(floor) = history_floor(w, acct, space, root) else {
            return false;
        };
        if let Some(min_at) = floor
            && er.received_at.unwrap_or(0) < min_at
        {
            return false;
        }
    }
    true
}

/// `receive` for an op naming an erased message (D-463, review r2 finding 2d): the account receives
/// it exactly when it could read what the purge kept - it may `receive` the kept channel (reach,
/// `view` on the recorded root, the chain) and the erased message passes the item rule on its kept
/// author, receive time and visibility mode. Any other erased kind, or a tombstone that kept no
/// channel (a legacy bare one), fails closed.
pub(crate) fn erased_message_receivable(w: &World, s: &Subject, id: &str, now: i64) -> bool {
    let Some(er) = w.erased.get(id).filter(|er| er.kind == super::ErasedKind::Message) else { return false };
    let Some(ch) = er.channel_id.as_deref().and_then(|cid| w.channels.get(cid)) else { return false };
    if !eval_can(w, s, Action::Receive, &Object::Channel(ch.id.clone()), now).is_allowed() {
        return false;
    }
    let (space, root) = match walk_chain_raw(w, ch) {
        Ok(walk) => (walk.space, walk.root),
        Err(ChainError::ErasedAncestor { resolved_root: Some((root, space)), .. }) => (space, root),
        Err(_) => return false,
    };
    erased_ancestor_ok(w, s, space, root, er)
}

fn message_is_public(vis: Option<&Value>) -> bool {
    match vis {
        None | Some(Value::Null) => true,
        Some(v) => v.get("mode").and_then(Value::as_str) == Some("all"),
    }
}

fn no_such_text(t: &ResolvedTarget<'_>) -> String {
    match t {
        ResolvedTarget::Space(_) => "no such space".into(),
        ResolvedTarget::Channel(_) => "no such channel".into(),
        ResolvedTarget::Poll(_, _) => "no such poll".into(),
        _ => "no such message".into(),
    }
}
