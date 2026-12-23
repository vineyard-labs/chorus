//! Differential property-based test (`proptest`) comparing `chorus-server` against the pure
//! reference access model (`chorus_core::access::reference`) (`docs/ACCESS.md` §6.1–§6.3).

#[path = "access_common/mod.rs"]
mod access_common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use access_common::{
    BASE_TIME_MS, DriftTracker, RefLog, ServerEnv, collect_exported_op_ids, db_op, det_id, http_blob_get,
    http_blob_head, key_admission_line, make_op, make_session, seed_account, with_savepoint,
};
use chorus_core::access::reference::{
    AccountRecord, Action, Answer, BlobFact, Decision, ErasedKind, Gate, Mode, NamedObject, NotifyPayload, Object,
    Principal, PurgeFact, Subject, World, can, can_read_blob, export_set, judge_write, named_targets, notify_payload,
    receives, subject_id, subject_object, valid_message_visibility,
};
use chorus_core::op::Op;
use chorus_core::sync::AckResult;
use chorus_server::{
    access,
    access::read::CurrentView,
    api_data::{self, Principal as ServerPrincipal},
    app, exports, follows, ingest, messages, oplog, project, purge, receipts, reconcile,
    search::{self, MessageQuery},
    spaces,
};
use proptest::prelude::*;
use proptest::test_runner::{
    Config as PropConfig, FileFailurePersistence, RngAlgorithm, RngSeed, TestCaseError, TestRunner,
};
use serde_json::{Value, json};

/// Fixed seed for every run (ACCESS.md §6.1: `RngSeed::Fixed(ACCESS_SEED)`; nightly passes a date
/// seed and prints it). A fixed seed keeps `known_drift.json`'s stale-entry check deterministic.
const ACCESS_SEED: u64 = 0x000A_CCE5_51A0_5EED;

/// Calibrated gate count targeting ~50 s in `--profile gate` (ACCESS.md §6.2; never below 12).
const DEFAULT_GATE_CASES: u32 = 40;
const DEFAULT_DEBUG_CASES: u32 = 12;

/// `ACCESS_SEED` from the environment (decimal, or hex with `0x`; `scripts/access-nightly.py`
/// passes a date seed), else the fixed default. `None` when unset.
fn seed_override() -> Option<u64> {
    let raw = std::env::var("ACCESS_SEED").ok()?;
    let raw = raw.trim().replace('_', "");
    let parsed = match raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => raw.parse::<u64>(),
    };
    Some(parsed.unwrap_or_else(|_| panic!("ACCESS_SEED must be a decimal or 0x-hex u64, got {raw:?}")))
}

fn configured_cases() -> u32 {
    if let Ok(raw) = std::env::var("ACCESS_CASES")
        && let Ok(n) = raw.trim().parse::<u32>()
    {
        return n.max(1);
    }
    if cfg!(debug_assertions) { DEFAULT_DEBUG_CASES } else { DEFAULT_GATE_CASES }
}

static DRIFT: OnceLock<Arc<DriftTracker>> = OnceLock::new();

std::thread_local! {
    /// A test's own tracker, so the planted-leak runs never count as hits for the real run's
    /// stale-entry check.
    static LOCAL_DRIFT: std::cell::RefCell<Option<Arc<DriftTracker>>> = const { std::cell::RefCell::new(None) };
}

fn drift() -> Arc<DriftTracker> {
    if let Some(local) = LOCAL_DRIFT.with(|cell| cell.borrow().clone()) {
        return local;
    }
    Arc::clone(DRIFT.get_or_init(|| Arc::new(DriftTracker::load().expect("load fixtures/access/known_drift.json"))))
}

/// Compare or record a known drift with full failure context (`seed`, JSON trace, gate trace).
fn handle_drift(
    drift_id: &str,
    suite: &str,
    ctx: &str,
    op_json: Option<&Op>,
    ans: Option<&Answer>,
    seed: u64,
    step_idx: usize,
) -> Result<(), TestCaseError> {
    if drift().record(drift_id) {
        if std::env::var_os("ACCESS_TRACE").is_some() {
            eprintln!("[access_differential] drift `{drift_id}`: {ctx}");
        }
        return Ok(());
    }
    let _ = suite;
    let op_s = op_json.and_then(|o| serde_json::to_string_pretty(o).ok()).unwrap_or_else(|| "<none>".into());
    let trace_s = ans.map(|a| format!("{a:#?}")).unwrap_or_else(|| "<none>".into());
    Err(TestCaseError::fail(format!(
        "UNLISTED ACCESS DRIFT ({drift_id}) seed={seed} step={step_idx}:\n{ctx}\nop={op_s}\nreference={trace_s}"
    )))
}

/// A leak planted into the server's answers, test-only (review r2 finding 2): the harness rewrites
/// what the real server answered the way a regressed server would, so
/// `access_differential_catches_planted_leaks` can prove each check fails on that leak. Production
/// code is never changed; the real run never sets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Plant {
    None,
    /// `referenced_message_accessible` loses its `channel_visible` clause: a reply or forward naming
    /// a message the sender may not see is accepted.
    ReplyIntoHidden,
    /// `erased_target_text` tells every caller, not only the author, "that message was erased".
    ErasedTextForAll,
    /// `op_visible_to` syncs every op naming an erased message to everyone in its scope.
    SyncErasedToAll,
    /// §2.3's `unknown_parent` hold comes back after 1 s instead of 30 s (review r3 medium 3).
    ShortHold,
    /// Negative control (review r3 high 4): REST shows another account's private aside from
    /// before the reader joined. The history floor hides it too, but its audience alone does, so
    /// D-454 must not explain it.
    PreJoinAsideShown,
    /// Negative control (review r3 high 4): search finds a public message from before the
    /// reader's clear-chat cutoff. No current-front difference may explain it.
    ClearedSearchShown,
    /// Negative control (review r4 high 5): a queued message notification is cancelled between
    /// enqueue and delivery. It must be caught: the row is tracked from enqueue, so dropping out
    /// of the pending set no longer excuses it.
    PrematureCancel,
    /// Negative control (review r4 high 7): the channel page shows a message the reference denies.
    PageShowsPrivate,
    /// Negative control (review r4 high 7): the channel page omits a message the reference allows.
    PageOmitsVisible,
    /// Negative control (review r7 medium 1): a hidden/unknown split shared by the server AND the
    /// reference — the same wrong answer on both sides of one pair — so no reference comparison can
    /// see it and only A.4's own pair rule can fail. Test-only, applied by the probe passes.
    SharedSplit,
    /// Negative control (review r8 medium 1): the same shared split, planted only on
    /// `post.react`/`post.unreact` `target_id` — the post being reacted to, a G2–G4 target. Before
    /// round 9 those slots were in `PROBE_SKIPPED`, so the pair never ran and `SharedSplit` could
    /// not reach them.
    SharedSplitPostTarget,
}

std::thread_local! {
    static PLANT: std::cell::Cell<Plant> = const { std::cell::Cell::new(Plant::None) };
}

fn plant() -> Plant {
    PLANT.with(std::cell::Cell::get)
}

fn reference_ids(op: &Op) -> Vec<&str> {
    chorus_core::op::REFERENCE_KEYS
        .iter()
        .filter_map(|k| op.payload.get(*k).and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .collect()
}

/// The server's ack as the planted regression would have answered it (identity when no plant).
fn planted_ack(conn: &rusqlite::Connection, op: &Op, mut ack: AckResult) -> AckResult {
    let Some(err) = ack.error.as_mut() else { return ack };
    match plant() {
        Plant::ReplyIntoHidden
            if matches!(op.kind.as_str(), "message.send" | "message.forward")
                && !reference_ids(op).is_empty()
                && err.message == "no such message" =>
        {
            ack.error = None;
        }
        Plant::ErasedTextForAll => {
            let mut targets = reference_ids(op);
            targets.extend(chorus_core::op::message_subject(op));
            if targets.iter().any(|t| access::chain::message_erased(conn, t).unwrap())
                && (err.message == "no such message" || err.code == "unknown_parent")
            {
                err.code = "forbidden".into();
                err.message = "that message was erased".into();
                err.retry = false;
                err.retry_after_ms = None;
            }
        }
        Plant::ShortHold if err.code == "unknown_parent" && err.retry_after_ms == Some(30_000) => {
            err.retry_after_ms = Some(1_000);
        }
        _ => {}
    }
    ack
}

/// An answer as `(code, text, retry, retry_after_ms)`; an accepted op is `("ok", "", false, None)`.
/// Tier A.1, A.3 and A.4 compare all four (`ACCESS.md` §6.1), not only allow/deny: a hold that
/// comes back after 1 s is not §2.3's 30 s one (review r3 medium 3).
type Sig = (String, String, bool, Option<i64>);

fn ack_sig(ack: &AckResult) -> Sig {
    match &ack.error {
        None => ("ok".into(), String::new(), false, None),
        Some(e) => (e.code.clone(), e.message.clone(), e.retry, e.retry_after_ms.filter(|_| e.retry)),
    }
}

fn ref_sig(ans: &Answer) -> Sig {
    match &ans.decision {
        Decision::Allow => ("ok".into(), String::new(), false, None),
        Decision::Deny { code, text, .. } => (code.clone(), text.clone(), false, None),
        Decision::Pending { code, text, retry_after_ms } => (code.clone(), text.clone(), true, Some(*retry_after_ms)),
    }
}

/// `ACCESS.md` §2.3's hold for a target, with its exact text and its 30 s.
fn is_hold(sig: &Sig, text: &str) -> bool {
    sig.0 == "unknown_parent" && sig.1 == text && sig.2 && sig.3 == Some(30_000)
}

/// §2.3's permanent never-seen refusal for anyone outside the op's space.
fn no_such_message() -> Sig {
    ("forbidden".to_string(), "no such message".to_string(), false, None)
}

#[derive(Clone, Debug)]
struct InitConfig {
    seed: u64,
    d_is_admin: bool,
    has_guest_c: bool,
    follow_b_to_a: bool,
    open_restore_early: bool,
    build_deep_thread: bool,
    /// Account 0 needs identity level 2, so its level-1 devices get `upgrade_required` (the
    /// negative control for review r4 high 4: a device-standing refusal filed as D-454).
    identity_level: bool,
}

/// One op asked of a device below its account's identity level (`WorldHarness::below_level_answers`).
struct BelowLevel {
    op: Op,
    may_push: bool,
    below: AckResult,
    at_level: AckResult,
    reference: Answer,
}

/// How many of those the gate let through and refused.
static LEVEL_PROBES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

#[derive(Clone, Copy, Debug)]
enum MsgVis {
    All,
    SystemOnly,
    MembersGroupOrFirst,
}

#[derive(Clone, Copy, Debug)]
enum PollOpKind {
    Vote,
    Close,
    PostClose,
    Nudge,
}

#[derive(Clone, Copy, Debug)]
enum HostileKind {
    SpoofedAccountId,
    CrossSpaceChannel,
    SubjectMismatch,
    UnheldForeignBlob,
    ClientFollowRequest,
    ClientPollTally,
    PersonSelfMemberDelete,
    DuplicateOpId,
    ExpiredRestoreReplay,
}

#[derive(Clone, Debug)]
enum GenStep {
    SendMessage {
        actor: u8,
        dev: u8,
        ch: u8,
        vis: MsgVis,
        with_blob: bool,
        with_poll: bool,
        reply_to: Option<u8>,
        forward_of: Option<u8>,
        mention_member: bool,
    },
    EditMessage {
        actor: u8,
        msg: u8,
        tag: u8,
    },
    DeleteOrRestoreMessage {
        actor: u8,
        msg: u8,
        restore: bool,
    },
    PinOrUnpinMessage {
        actor: u8,
        msg: u8,
        pin: bool,
    },
    CreateThread {
        actor: u8,
        msg: u8,
    },
    ReactMessage {
        actor: u8,
        msg: u8,
        add: bool,
    },
    PollAction {
        actor: u8,
        msg: u8,
        action: PollOpKind,
    },
    SetPermission {
        actor: u8,
        on_channel: Option<u8>,
        target_role_or_acc: u8,
        perm_bit: u8,
        allow: bool,
    },
    MembershipChurn {
        actor: u8,
        target: u8,
        join: bool,
    },
    FrontSwitch {
        actor: u8,
        member_sel: u8,
        clear: bool,
    },
    SetPrefOrExclusion {
        actor: u8,
        kind: u8,
        ch: u8,
        sp: u8,
        on: bool,
    },
    /// R2c: a `chat_exclude:<channel>` pref in one of its shapes (all, partial with duplicates,
    /// null reset, empty list), independent of the legacy generated step.
    ChatExclusion {
        actor: u8,
        ch: u8,
        mode: u8,
    },
    SetSharing {
        actor: u8,
        member_names: Option<bool>,
        fronts: Option<bool>,
        delay_min: Option<i64>,
    },
    ReadMark {
        actor: u8,
        msg: u8,
    },
    Lifecycle {
        actor: u8,
        ch: u8,
        mode: u8,
    },
    FollowAction {
        follower: u8,
        target: u8,
        mode: u8,
    },
    PurgeMessage {
        msg: u8,
    },
    RestoreToggle {
        open: bool,
    },
    RestoreReplay {
        orig_actor: u8,
        sender: u8,
        ch: u8,
        preserved: bool,
        restore_flag: bool,
    },
    OutOfOrderChildFirst {
        actor: u8,
        ch: u8,
    },
    HostileOp {
        kind: HostileKind,
        actor: u8,
        ch: u8,
        msg: u8,
    },
    DeliverAndAdvance {
        dt_ms: i64,
        deliver: bool,
    },
    Remap {
        actor: u8,
        mode: u8,
        from_idx: u8,
        to_idx: u8,
        temporal: u8,
    },
    /// R2a2: a relation type (Dual, Overseer, Equivalent) and its rows between an account's own
    /// members, with an effect override; a foreign actor's write must be refused.
    Relation {
        actor: u8,
        template: u8,
        from_idx: u8,
        to_idx: u8,
        effect: u8,
    },
    RemapReverse {
        actor: u8,
        which: u8,
        reversed: bool,
    },
}

#[derive(Clone, Debug)]
struct TestCaseSpec {
    init: InitConfig,
    steps: Vec<GenStep>,
}

fn msg_vis_strategy() -> impl Strategy<Value = MsgVis> {
    prop_oneof![
        4 => Just(MsgVis::All),
        2 => Just(MsgVis::SystemOnly),
        2 => Just(MsgVis::MembersGroupOrFirst),
    ]
}

fn step_strategy() -> impl Strategy<Value = GenStep> {
    prop_oneof![
        5 => (any::<u8>(), any::<u8>(), any::<u8>(), msg_vis_strategy(), any::<bool>(), any::<bool>(), prop::option::of(any::<u8>()), prop::option::of(any::<u8>()), any::<bool>())
            .prop_map(|(actor, dev, ch, vis, with_blob, with_poll, reply_to, forward_of, mention_member)| {
                GenStep::SendMessage { actor, dev, ch, vis, with_blob, with_poll, reply_to, forward_of, mention_member }
            }),
        2 => (any::<u8>(), any::<u8>(), any::<u8>()).prop_map(|(actor, msg, tag)| GenStep::EditMessage { actor, msg, tag }),
        2 => (any::<u8>(), any::<u8>(), any::<bool>()).prop_map(|(actor, msg, restore)| GenStep::DeleteOrRestoreMessage { actor, msg, restore }),
        1 => (any::<u8>(), any::<u8>(), any::<bool>()).prop_map(|(actor, msg, pin)| GenStep::PinOrUnpinMessage { actor, msg, pin }),
        2 => (any::<u8>(), any::<u8>()).prop_map(|(actor, msg)| GenStep::CreateThread { actor, msg }),
        2 => (any::<u8>(), any::<u8>(), any::<bool>()).prop_map(|(actor, msg, add)| GenStep::ReactMessage { actor, msg, add }),
        2 => (
            any::<u8>(),
            any::<u8>(),
            prop_oneof![
                Just(PollOpKind::Vote),
                Just(PollOpKind::Close),
                Just(PollOpKind::PostClose),
                Just(PollOpKind::Nudge)
            ],
        )
            .prop_map(|(actor, msg, action)| GenStep::PollAction { actor, msg, action }),
        3 => (any::<u8>(), prop::option::of(any::<u8>()), any::<u8>(), any::<u8>(), any::<bool>())
            .prop_map(|(actor, on_channel, target_role_or_acc, perm_bit, allow)| GenStep::SetPermission {
                actor, on_channel, target_role_or_acc, perm_bit, allow,
            }),
        2 => (any::<u8>(), any::<u8>(), any::<bool>()).prop_map(|(actor, target, join)| GenStep::MembershipChurn { actor, target, join }),
        2 => (any::<u8>(), any::<u8>(), any::<bool>()).prop_map(|(actor, member_sel, clear)| GenStep::FrontSwitch { actor, member_sel, clear }),
        2 => (any::<u8>(), 0u8..=4, any::<u8>(), any::<u8>(), any::<bool>())
            .prop_map(|(actor, kind, ch, sp, on)| GenStep::SetPrefOrExclusion { actor, kind, ch, sp, on }),
        1 => (any::<u8>(), prop::option::of(any::<bool>()), prop::option::of(any::<bool>()), prop::option::of(prop_oneof![Just(0i64), Just(5i64)]))
            .prop_map(|(actor, member_names, fronts, delay_min)| GenStep::SetSharing { actor, member_names, fronts, delay_min }),
        1 => (any::<u8>(), any::<u8>()).prop_map(|(actor, msg)| GenStep::ReadMark { actor, msg }),
        1 => (any::<u8>(), any::<u8>(), 0u8..=3).prop_map(|(actor, ch, mode)| GenStep::Lifecycle { actor, ch, mode }),
        1 => (any::<u8>(), any::<u8>(), 0u8..=2).prop_map(|(follower, target, mode)| GenStep::FollowAction { follower, target, mode }),
        1 => any::<u8>().prop_map(|msg| GenStep::PurgeMessage { msg }),
        1 => any::<bool>().prop_map(|open| GenStep::RestoreToggle { open }),
        1 => (any::<u8>(), any::<u8>(), any::<u8>(), any::<bool>(), any::<bool>())
            .prop_map(|(orig_actor, sender, ch, preserved, restore_flag)| GenStep::RestoreReplay {
                orig_actor, sender, ch, preserved, restore_flag,
            }),
        1 => (any::<u8>(), any::<u8>()).prop_map(|(actor, ch)| GenStep::OutOfOrderChildFirst { actor, ch }),
        2 => (
            prop_oneof![
                Just(HostileKind::SpoofedAccountId),
                Just(HostileKind::CrossSpaceChannel),
                Just(HostileKind::SubjectMismatch),
                Just(HostileKind::UnheldForeignBlob),
                Just(HostileKind::ClientFollowRequest),
                Just(HostileKind::ClientPollTally),
                Just(HostileKind::PersonSelfMemberDelete),
                Just(HostileKind::DuplicateOpId),
                Just(HostileKind::ExpiredRestoreReplay),
            ],
            any::<u8>(),
            any::<u8>(),
            any::<u8>(),
        ).prop_map(|(kind, actor, ch, msg)| GenStep::HostileOp { kind, actor, ch, msg }),
        2 => (prop_oneof![Just(1_000i64), Just(60_000i64), Just(600_000i64)], any::<bool>())
            .prop_map(|(dt_ms, deliver)| GenStep::DeliverAndAdvance { dt_ms, deliver }),
    ]
}

fn step_strategy_with_remaps() -> impl Strategy<Value = GenStep> {
    prop_oneof![
        8 => step_strategy(),
        2 => (any::<u8>(), 0u8..=5, any::<u8>(), any::<u8>(), 0u8..=3)
            .prop_map(|(actor, mode, from_idx, to_idx, temporal)| GenStep::Remap { actor, mode, from_idx, to_idx, temporal }),
        1 => (any::<u8>(), any::<u8>(), any::<bool>())
            .prop_map(|(actor, which, reversed)| GenStep::RemapReverse { actor, which, reversed }),
    ]
}

/// R2a2: relation steps beside the ordinary ones (and remaps, which a relation may meet).
fn step_strategy_with_relations() -> impl Strategy<Value = GenStep> {
    prop_oneof![
        7 => step_strategy(),
        1 => (any::<u8>(), 0u8..=5, any::<u8>(), any::<u8>(), 0u8..=3)
            .prop_map(|(actor, mode, from_idx, to_idx, temporal)| GenStep::Remap { actor, mode, from_idx, to_idx, temporal }),
        3 => (any::<u8>(), 0u8..=2, any::<u8>(), any::<u8>(), 0u8..=5)
            .prop_map(|(actor, template, from_idx, to_idx, effect)| GenStep::Relation { actor, template, from_idx, to_idx, effect }),
    ]
}

fn spec_strategy() -> impl Strategy<Value = TestCaseSpec> {
    (
        (
            any::<u64>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            prop_oneof![7 => Just(false), 1 => Just(true)],
        ),
        prop::collection::vec(step_strategy(), 14..=24),
    )
        .prop_map(
            |((seed, d_is_admin, has_guest_c, follow_b_to_a, open_restore_early, build_deep_thread), steps)| {
                TestCaseSpec {
                    init: InitConfig {
                        seed,
                        d_is_admin,
                        has_guest_c,
                        follow_b_to_a,
                        open_restore_early,
                        build_deep_thread,
                        identity_level: false,
                    },
                    steps,
                }
            },
        )
}

struct AcctState {
    id: String,
    is_admin: bool,
    devices: Vec<(String, String)>,
    read_token: String,
    members: Vec<String>,
    sub_group: Option<String>,
    top_group: Option<String>,
}

struct MsgMeta {
    id: String,
    scope: String,
    channel_id: String,
    has_poll: bool,
    author: String,
}

/// A seeded journal post, for A.4's post, quote, repost, highlight and post-reaction probes
/// (round 7): each is private to its author, so every other account has an existing post it may
/// not see.
struct PostMeta {
    id: String,
    author: String,
    has_poll: bool,
}

/// Which standing the probe's author holds for the op it sends (`ACCESS.md` §2.3): it owns the
/// op's space, it is a present member of it, or it is not in it at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ProbeRole {
    Owner,
    Member,
    Outsider,
}

/// One op a probe kind is judged as: its scope and entity, and a payload with every field the
/// kind names set to a benign id, so `named_targets` reports all of them.
struct ProbeShape {
    role: ProbeRole,
    scope: String,
    entity: Option<String>,
    payload: Value,
}

/// Kinds whose own entity is the target (`message.*`, a message reaction, a poll's parent): they
/// must be judged in the target's space, where the author is an outsider.
fn probe_home_scope(kind: &str) -> bool {
    matches!(
        base_kind(kind),
        "message.edit"
            | "message.delete"
            | "message.restore"
            | "message.pin"
            | "message.unpin"
            | "message.poll_close"
            | "handover.ack"
            | "checklist.set"
            | "poll.vote"
            | "poll.nudge"
    ) || (base_kind(kind).starts_with("reaction.") && !kind.ends_with("@post"))
}

/// A.4's named-target probe kinds (round 7): every catalogue kind that names another object by
/// id. The *fields* per kind are not listed here — they come from `named_targets`, the
/// reference's own target construction. `every_catalogue_kind_that_names_an_object_has_an_a4_probe`
/// fails when a catalogue kind is missing, so a new kind cannot be missed. `@post` and `@ownch`
/// are the same op probed on its other named field (a post reaction, a channel-only read mark).
const PROBE_KINDS: &[&str] = &[
    "message.send",
    "message.forward",
    "message.edit",
    "message.delete",
    "message.restore",
    "message.pin",
    "message.unpin",
    "message.poll_close",
    "handover.ack",
    "checklist.set",
    "reaction.add",
    "reaction.add@post",
    "reaction.remove",
    "reaction.remove@post",
    "poll.vote",
    "poll.nudge",
    "channel.create",
    "channel.set",
    "channel.archive",
    "channel.unarchive",
    "channel.delete",
    "channel.restore",
    "channel.set_permission",
    "read.mark",
    "read.set",
    "read.mark@ownch",
    "read.set@ownch",
    "post.create",
    "post.edit",
    "post.delete",
    "post.restore",
    "post.set_visibility",
    "post.react",
    "post.unreact",
    "post.poll_close",
    "highlight.add",
    "group.add_member",
    "relationship.set",
];

/// Named ids A.4 deliberately does not pair, each with its reason (`ACCESS.md` §6.1): an id the
/// author itself creates (the accepted create-only oracle, D-446), a field that names the author's
/// own member (D-119), or a row that can only be the author's own (first scope).
const PROBE_SKIPPED: &[(&str, &str, &str)] = &[
    ("message.send", "entity", "a fresh message id: §6.1's accepted create-only collision (D-446)"),
    ("message.forward", "entity", "a fresh message id: §6.1's accepted create-only collision (D-446)"),
    ("channel.create", "entity", "a fresh channel id: §6.1's accepted create-only collision (D-446)"),
    ("post.create", "entity", "a fresh post id: §6.1's accepted create-only collision (D-446)"),
    ("highlight.add", "entity", "a fresh highlight row: §6.1's accepted create-only collision (D-446)"),
    ("post.react", "entity", "a fresh reaction row the actor creates (first scope, D-446)"),
    ("post.unreact", "entity", "a fresh reaction row the actor creates (first scope, D-446)"),
    ("group.add_member", "entity", "a group the author owns; the member is the probed id (D-119)"),
    ("relationship.set", "entity", "a relationship the author owns; its members are the probed ids (D-119)"),
    ("highlight.add", "profile_member_id", "the author's own member (D-119)"),
    // Review r7 medium 1, named by hand: D-446's first-scope oracle. A journal post is the author's
    // own row (D-119/G0), so another account's post id is refused "belongs to another account"
    // while a fresh one is created — an existence oracle §2.3 accepts by name, and not a hidden
    // target the hold rule reaches.
    ("post.edit", "entity", "first scope (D-446): another account's post row id is refused by G0/D-119"),
    ("post.delete", "entity", "first scope (D-446): another account's post row id is refused by G0/D-119"),
    ("post.restore", "entity", "first scope (D-446): another account's post row id is refused by G0/D-119"),
    ("post.set_visibility", "entity", "first scope (D-446): another account's post row id is refused by G0/D-119"),
    // Review r8 (Kimi) medium 1: `post.react`/`post.unreact` `target_id` is the post being reacted
    // to — a G2-G4 target the reference maps to `TargetKind::Reference` — never the author's own
    // reaction row (that is the op's `entity`, skipped above). Both are probed as a pair.
    // The account-scoped payload ids D-119 owns: another account's member is refused, a fresh one
    // is not (G0, first scope).
    ("group.add_member", "member_id", "first scope (D-446): another account's member id is refused by G0/D-119"),
    ("relationship.set", "from_member_id", "first scope (D-446): a member id is the author's own (D-119)"),
    ("relationship.set", "to_id", "first scope (D-446): the relationship's other end is first scope (D-119)"),
    ("field.set_value", "member_id", "first scope (D-446): a member id is the author's own (D-119)"),
    ("field.set_value", "field_id", "first scope (D-446): a field id is the author's own (D-119)"),
    // Round 8's wider extraction: the nested ids are the author's own uploads and own members
    // (D-119, first scope) on every kind that carries them.
    ("message.send", "attachments[].blob", "the sender's own upload (D-119, G0's blob rule)"),
    ("message.send", "authors[]", "the sender's own members (D-119)"),
    ("message.forward", "attachments[].blob", "the forwarder's own upload (D-119)"),
    ("message.forward", "authors[]", "the forwarder's own members (D-119)"),
    ("message.edit", "attachments[].blob", "the editor's own upload (D-119)"),
    ("message.edit", "authors[]", "the editor's own members (D-119)"),
    ("post.create", "attachments[].blob", "the author's own upload (D-119)"),
    ("post.create", "authors[]", "the author's own members (D-119)"),
    ("post.edit", "attachments[].blob", "the author's own upload (D-119)"),
    ("post.edit", "authors[]", "the author's own members (D-119)"),
    ("channel.create", "member_ids[]", "the creator's own members (D-119)"),
    ("channel.set", "member_ids[]", "the author's own members (D-119)"),
    ("poll.nudge", "member_ids[]", "the nudge's own members (D-136, D-119)"),
    (
        "channel.set_permission",
        "target_id",
        "first scope (D-446): the grant subject is an account, member or role id (D-119)",
    ),
];

fn base_kind(kind: &str) -> &str {
    kind.split('@').next().unwrap_or(kind)
}

/// A.4 slots allowed to split a hidden target from an unknown one, each with the two listed
/// `known_drift.json` entries that must explain its halves (`ACCESS.md` §6.1, D-446). Everything
/// else must answer alike *without* asking the reference: the pair rule is checked on the server's
/// own two answers, so a split both implementations share is still a leak. The pre-1b reply/forward
/// drift is the only per-slot one: a hidden `reply_to`/`forward_of_id` is refused where an unarrived
/// one passes, both to be unified by Slice 1b.
const A4_ACCEPTED_SPLITS: &[(&str, &str, [&str; 2])] = &[
    (
        "message.send",
        "reply_to",
        ["pre1b_reply_or_forward_hidden_denied_not_held", "pre1b_reply_or_forward_unknown_parent"],
    ),
    (
        "message.send",
        "forward_of_id",
        ["pre1b_reply_or_forward_hidden_denied_not_held", "pre1b_reply_or_forward_unknown_parent"],
    ),
    (
        "message.forward",
        "reply_to",
        ["pre1b_reply_or_forward_hidden_denied_not_held", "pre1b_reply_or_forward_unknown_parent"],
    ),
    (
        "message.forward",
        "forward_of_id",
        ["pre1b_reply_or_forward_hidden_denied_not_held", "pre1b_reply_or_forward_unknown_parent"],
    ),
];

/// Listed entries that may account for a hidden/unknown split *as a pair*, by name (round 8): each
/// half must be explained by one of these on its exact condition, so a split can only be a known
/// product drift — never an agreement between two implementations that are both wrong. D-454's
/// legacy history floor is here because the server still shows a `members`-audience message the
/// reference hides, and the two pre-1b reply/forward entries are here for the same reason.
const A4_PAIR_DRIFTS: &[&str] = &[
    "d454_guest_or_history_drift",
    "pre1b_reply_or_forward_hidden_denied_not_held",
    "pre1b_reply_or_forward_unknown_parent",
];

/// The accepted-split entries for a probed slot, if it is one (`reply`/`forward` are the hand list's
/// names for the same two slots).
fn accepted_split(kind: &str, field: &str) -> Option<[&'static str; 2]> {
    let (kind, field) = match (kind, field) {
        ("reply", _) => ("message.send", "reply_to"),
        ("forward", _) => ("message.forward", "forward_of_id"),
        other => other,
    };
    A4_ACCEPTED_SPLITS.iter().find(|(k, f, _)| *k == kind && *f == field).map(|(_, _, e)| *e)
}

/// Whether a hidden/unknown split of `(kind, field)` is one of the named, listed ones: the slot's
/// own entries when [`accepted_split`] names it, else each half either equals the reference or is
/// explained by an entry in [`A4_PAIR_DRIFTS`]. `explained_h`/`explained_u` are each half's own
/// `classify_answer_drift` id (`Some("equal")` when the half already matches the reference).
fn a4_split_accepted(
    kind: &str,
    field: &str,
    explained_h: Option<&'static str>,
    explained_u: Option<&'static str>,
) -> bool {
    const EQUAL: &str = "equal";
    let (Some(h), Some(u)) = (explained_h, explained_u) else { return false };
    let named = |e: &str| A4_PAIR_DRIFTS.contains(&e);
    // Both halves must be accounted for, and at least one by a listed entry: two answers that each
    // simply match the reference are a split the reference makes too, which is exactly the leak
    // this rule exists to catch (round 8's negative control).
    let listed = |e: &str| e == EQUAL || named(e);
    if !(listed(h) && listed(u)) || !(named(h) || named(u)) {
        return false;
    }
    // The pre-1b reply/forward entries belong to one named slot each, so they may only explain a
    // split on that slot.
    let pre1b = |e: &str| e.starts_with("pre1b_reply_or_forward");
    if pre1b(h) || pre1b(u) {
        return accepted_split(kind, field).is_some();
    }
    true
}

/// Whether this named slot is probed as a hidden-vs-unknown pair. A `channel.*` op's entity is
/// accepted for an id the log never saw — the device's create may still be on its way, which is
/// how a create-then-set batch converges (§2.3's accepted create-only oracle, D-446) — while the
/// same op on another space's channel is refused by the target rules; that pair is the oracle, and
/// `reg_r7_owner_channel_op_on_a_foreign_spaces_channel_is_refused` pins the half that matters.
fn probe_slot(kind: &str, field: &str) -> bool {
    let channel_early =
        field == "entity" && base_kind(kind).starts_with("channel.") && base_kind(kind) != "channel.create";
    !channel_early && !PROBE_SKIPPED.iter().any(|(k, f, _)| *k == base_kind(kind) && *f == field)
}

/// Set a named id in a probe payload (`quote.post_id` is nested).
fn set_payload_field(payload: &mut Value, field: &str, id: &str) {
    match field {
        "quote.post_id" => payload["quote"] = json!({"post_id": id}),
        "attachments[].blob" => payload["attachments"] = json!([{"blob": id}]),
        "authors[]" => payload["authors"] = json!([id]),
        "member_ids[]" => payload["member_ids"] = json!([id]),
        "profile_member_id"
        | "member_id"
        | "from_member_id"
        | "to_id"
        | "target_id"
        | "post_id"
        | "channel_id"
        | "message_id"
        | "parent_message_id"
        | "reply_to"
        | "repost_of"
        | "forward_of_id"
        | "account_id"
        | "follower_account_id" => {
            payload[field] = json!(id);
        }
        other => panic!("probe field {other} has no setter"),
    }
}

struct WorldHarness {
    env: ServerEnv,
    reflog: RefLog,
    cached_world: Option<World>,
    accounts: Vec<AcctState>,
    sp_internal: String,
    sp_shared: String,
    sp_dm: String,
    channels: Vec<(String, String)>, // (channel_id, scope)
    /// (owner, scope, channel): a channel in a space the account owns, for A.4's foreign-target
    /// `read.*` probe (review r4 Opus high 1). Kept out of `channels`, so random steps never use it.
    owned_rooms: Vec<(usize, String, String)>,
    messages: Vec<MsgMeta>,
    /// Seeded journal posts (round 7): one private post per account 1 and 2, with a poll.
    posts: Vec<PostMeta>,
    blob_a: String,
    blob_c_unheld: String,
    follow_ids: BTreeMap<(usize, usize), String>,
    now: i64,
    id_seq: u64,
    op_counter: u16,
    restore_opened_at: Option<i64>,
    seed: u64,
    last_op_id: Option<String>,
    checked_notifs: BTreeSet<String>,
    /// A.4's derived slots this case offered to pair, keyed by (kind, role, field), and the ones
    /// that ran a pair (`ACCESS.md` §6.1, round 8): a slot in the first set that never runs a pair
    /// for any actor by tier B fails, so a `PROBE_KINDS` entry is not evidence on its own.
    a4_expected: BTreeSet<(String, ProbeRole, String)>,
    a4_ran: BTreeSet<(String, ProbeRole, String)>,
    /// Root channels every account rings for (`notify_channel:<id>` = `all`, as in
    /// `fanout_agreement`), so the queue shows the whole fan-out (ACCESS.md §6.1 A.5 ii).
    rung: BTreeSet<String>,
    /// Accounts whose wants a step changed (`notify_member:`): left out of the equality checks.
    wants_touched: BTreeSet<String>,
    /// A.5 (ii): the rows whose delivery is compared as a set, recorded when they are queued with
    /// their recipient's wants forced (`forced_for`). Keying on the row, not on the recipient's
    /// state at delivery time, keeps a row cancelled after enqueue in the comparison (review r4
    /// high 5: a premature cancellation used to drop out of it).
    tracked_notifs: BTreeMap<String, (String, String)>, // row id -> (recipient, source op id)
    /// A.5 (ii): tracked rows already judged at a `Deliver` (delivered or cancelled), so a later
    /// clock never re-judges a historical delivery against the world as it became.
    decided_notifs: BTreeSet<String>,
    /// Whether devices in this run state `CAP_IDENT2` (`!init.identity_level`, so generated remaps
    /// let accounts keep writing while the `identity_level` negative control keeps level-1 devices).
    ident2_devices: bool,
    /// Accepted `(owner_acct_idx, remap_id)` pairs created during this run, for `RemapReverse`.
    remaps: Vec<(usize, String)>,
    /// R2a2: (owner, template) types written, and (owner, row id) relation rows accepted.
    rel_types: Vec<(usize, &'static str)>,
    relations: Vec<(usize, String)>,
}

type BuiltOp = (usize, usize, Op, bool, Option<MsgMeta>, Option<(String, String)>);

impl WorldHarness {
    fn new(init: &InitConfig) -> Self {
        let env = ServerEnv::new("acc-diff");
        let t0 = BASE_TIME_MS;
        let a_id = det_id(1, 1);
        let b_id = det_id(1, 2);
        let c_id = det_id(1, 3);
        let d_id = det_id(1, 4);

        let (devs_a, rt_a, devs_b, rt_b, devs_c, rt_c, devs_d, rt_d) = db_op(&env, |conn| {
            let (da, rta) = seed_account(conn, &a_id, "system", "alpha", true, t0);
            let (db, rtb) = seed_account(conn, &b_id, "person", "bravo", false, t0);
            let (dc, rtc) = seed_account(conn, &c_id, "system", "charlie", false, t0);
            let (dd, rtd) = seed_account(conn, &d_id, "person", "delta", init.d_is_admin, t0);
            (da, rta, db, rtb, dc, rtc, dd, rtd)
        });

        let blob_a_bytes = b"blob-owned-by-alpha";
        let blob_c_bytes = b"blob-owned-by-charlie-unheld";
        let blob_a = env.write_blob_bytes(&devs_a[0].1, blob_a_bytes, Some(&devs_b[0].1));
        let blob_c_unheld = env.write_blob_bytes(&devs_c[0].1, blob_c_bytes, None);

        let mut reflog = RefLog { key_records_after_seq: db_op(&env, key_admission_line), ..Default::default() };
        // the handles `seed_account` stored: notification titles name accounts by them (A.5 ii)
        for (id, kind, is_admin, handle) in [
            (&a_id, "system", true, "alpha"),
            (&b_id, "person", false, "bravo"),
            (&c_id, "system", false, "charlie"),
            (&d_id, "person", init.d_is_admin, "delta"),
        ] {
            reflog.accounts.insert(
                id.clone(),
                AccountRecord {
                    id: id.clone(),
                    exists: true,
                    kind: (*kind).into(),
                    is_admin,
                    suspended: false,
                    needs: Vec::new(),
                    avatar_blob: None,
                    display_name: None,
                    handle: Some(handle.into()),
                },
            );
        }
        // the negative control for review r4 high 4: account 0 requires identity level 2, so its
        // level-1 device sessions are refused `upgrade_required` by the reference's G1
        if init.identity_level {
            reflog.accounts.get_mut(&a_id).unwrap().needs = vec![chorus_core::sync::CAP_IDENT2.into()];
        }
        let mut h_a = BTreeSet::new();
        h_a.insert(a_id.clone());
        h_a.insert(b_id.clone());
        reflog.blobs.insert(
            blob_a.clone(),
            BlobFact { hash: blob_a.clone(), uploader: a_id.clone(), holders: h_a, complete: true },
        );
        let mut h_c = BTreeSet::new();
        h_c.insert(c_id.clone());
        reflog.blobs.insert(
            blob_c_unheld.clone(),
            BlobFact { hash: blob_c_unheld.clone(), uploader: c_id.clone(), holders: h_c, complete: true },
        );

        let accounts = vec![
            AcctState {
                id: a_id,
                is_admin: true,
                devices: devs_a,
                read_token: rt_a,
                members: Vec::new(),
                sub_group: None,
                top_group: None,
            },
            AcctState {
                id: b_id,
                is_admin: false,
                devices: devs_b,
                read_token: rt_b,
                members: Vec::new(),
                sub_group: None,
                top_group: None,
            },
            AcctState {
                id: c_id,
                is_admin: false,
                devices: devs_c,
                read_token: rt_c,
                members: Vec::new(),
                sub_group: None,
                top_group: None,
            },
            AcctState {
                id: d_id,
                is_admin: init.d_is_admin,
                devices: devs_d,
                read_token: rt_d,
                members: Vec::new(),
                sub_group: None,
                top_group: None,
            },
        ];

        let mut w = Self {
            env,
            reflog,
            cached_world: None,
            accounts,
            sp_internal: String::new(),
            sp_shared: String::new(),
            sp_dm: String::new(),
            channels: Vec::new(),
            owned_rooms: Vec::new(),
            messages: Vec::new(),
            posts: Vec::new(),
            blob_a,
            blob_c_unheld,
            follow_ids: BTreeMap::new(),
            now: t0 + 1_000,
            id_seq: 100,
            op_counter: 0,
            restore_opened_at: None,
            seed: init.seed,
            last_op_id: None,
            checked_notifs: BTreeSet::new(),
            a4_expected: BTreeSet::new(),
            a4_ran: BTreeSet::new(),
            tracked_notifs: BTreeMap::new(),
            decided_notifs: BTreeSet::new(),
            rung: BTreeSet::new(),
            wants_touched: BTreeSet::new(),
            ident2_devices: !init.identity_level,
            remaps: Vec::new(),
            rel_types: Vec::new(),
            relations: Vec::new(),
        };
        w.bootstrap(init);
        w
    }

    fn next_id(&mut self, tag: u16) -> String {
        self.id_seq += 1;
        det_id(tag, self.id_seq)
    }

    fn next_op(
        &mut self,
        actor: usize,
        dev: usize,
        kind: &str,
        scope: &str,
        entity: Option<&str>,
        payload: Value,
    ) -> Op {
        self.now += 100;
        self.op_counter = self.op_counter.wrapping_add(1);
        let id = self.next_id(90);
        let skew = if dev == 0 { -2_000 } else { 2_000 };
        let node = (actor as u32) * 10 + (dev as u32) + 1;
        make_op(id, kind, scope, entity, self.now + skew, self.op_counter, node, payload)
    }

    fn apply_seed_op(&mut self, actor: usize, kind: &str, scope: &str, entity: Option<&str>, payload: Value) -> String {
        let op = self.next_op(actor, 0, kind, scope, entity, payload);
        let acct = self.accounts[actor].id.clone();
        let dev = self.accounts[actor].devices[0].0.clone();
        let now = self.now;
        let s = self.session(&acct, &dev, now);
        let accepted = db_op(&self.env, |conn| {
            let (ack, acc) = ingest::accept(conn, &s, op, now, false).unwrap();
            assert!(ack.error.is_none(), "seed op `{kind}` failed: {:?}", ack.error);
            acc.unwrap()
        });
        let eid = accepted.op.entity_id.clone().unwrap_or_default();
        self.record_accepted(&accepted);
        eid
    }

    fn record_accepted(&mut self, acc: &ingest::Accepted) {
        self.reflog.push_accepted(&acc.op);
        for d in &acc.derived {
            self.reflog.push_accepted(d);
        }
        self.cached_world = None;
        self.last_op_id = Some(acc.op.id.clone());
    }

    fn bootstrap(&mut self, init: &InitConfig) {
        let a_id = self.accounts[0].id.clone();
        let b_id = self.accounts[1].id.clone();
        let c_id = self.accounts[2].id.clone();
        let a_scope = format!("account:{a_id}");
        let b_scope = format!("account:{b_id}");
        let c_scope = format!("account:{c_id}");
        let d_id = self.accounts[3].id.clone();
        let d_scope = format!("account:{d_id}");

        // Grant account scopes
        db_op(&self.env, |conn| {
            for id in [&a_id, &b_id, &c_id, &d_id] {
                chorus_server::access::scope::grant(conn, id, &format!("account:{id}")).unwrap();
            }
            for (id, name) in [(&b_id, "bravo"), (&d_id, "delta")] {
                chorus_server::auth::ensure_self_member(conn, id, name, BASE_TIME_MS).unwrap();
            }
            let mut st = conn.prepare("SELECT id FROM op ORDER BY seq").unwrap();
            let ids: Vec<String> = st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
            for oid in ids {
                if let Some(op) = chorus_server::oplog::by_id(conn, &oid).unwrap() {
                    self.reflog.push_accepted(&op);
                }
            }
        });

        // Members & nested subsystem on Alpha (A), self members on B/D, members on C
        let m_a1 = self.next_id(20);
        let m_a2 = self.next_id(20);
        let m_a3 = self.next_id(20);
        // a real member avatar, so A.5's sender card is compared, not vacuous (review r4 high 5)
        self.apply_seed_op(
            0,
            "member.create",
            &a_scope,
            Some(&m_a1),
            json!({"name": "AlphaOne", "avatar_blob": "a".repeat(64)}),
        );
        self.apply_seed_op(0, "member.create", &a_scope, Some(&m_a2), json!({"name": "AlphaSub"}));
        self.apply_seed_op(0, "member.create", &a_scope, Some(&m_a3), json!({"name": "AlphaHidden"}));

        let g_top = self.next_id(21);
        let g_sub = self.next_id(21);
        self.apply_seed_op(0, "group.create", &a_scope, Some(&g_top), json!({"name": "MainSys", "kind": "subsystem"}));
        self.apply_seed_op(
            0,
            "group.create",
            &a_scope,
            Some(&g_sub),
            json!({"name": "InnerSub", "kind": "subsystem", "parent_id": g_top}),
        );
        self.apply_seed_op(0, "group.add_member", &a_scope, Some(&g_sub), json!({"member_id": m_a2}));
        self.accounts[0].members = vec![m_a1.clone(), m_a2.clone(), m_a3];
        self.accounts[0].top_group = Some(g_top);
        self.accounts[0].sub_group = Some(g_sub);

        let m_b = self.next_id(20);
        self.apply_seed_op(1, "member.create", &b_scope, Some(&m_b), json!({"name": "BravoSelf"}));
        self.accounts[1].members = vec![m_b.clone()];

        let m_c1 = self.next_id(20);
        let m_c2 = self.next_id(20);
        self.apply_seed_op(2, "member.create", &c_scope, Some(&m_c1), json!({"name": "CharlieOne"}));
        self.apply_seed_op(2, "member.create", &c_scope, Some(&m_c2), json!({"name": "CharlieTwo"}));
        self.accounts[2].members = vec![m_c1.clone(), m_c2];

        let m_d = self.next_id(20);
        self.apply_seed_op(3, "member.create", &d_scope, Some(&m_d), json!({"name": "DeltaSelf"}));
        self.accounts[3].members = vec![m_d];

        // Internal space for Alpha
        let sp_int = self.next_id(30);
        let sc_int = format!("space:{sp_int}");
        db_op(&self.env, |c| chorus_server::access::scope::grant(c, &a_id, &sc_int).unwrap());
        self.apply_seed_op(0, "space.create", &sc_int, Some(&sp_int), json!({"kind": "internal", "name": "Internal"}));
        let ch_int = self.next_id(31);
        self.apply_seed_op(
            0,
            "channel.create",
            &sc_int,
            Some(&ch_int),
            json!({"space_id": sp_int, "kind": "text", "name": "notes"}),
        );
        let ch_handover = self.next_id(31);
        self.apply_seed_op(
            0,
            "channel.create",
            &sc_int,
            Some(&ch_handover),
            json!({"space_id": sp_int, "kind": "text", "name": "Handover"}),
        );
        self.sp_internal = sp_int;
        self.owned_rooms.push((0, sc_int.clone(), ch_int.clone()));
        self.channels.push((ch_int, sc_int.clone()));
        self.channels.push((ch_handover, sc_int));

        // Shared space owned by Alpha; Bravo joins as member; optional Charlie as guest
        let sp_shared = self.next_id(30);
        let sc_shared = format!("space:{sp_shared}");
        db_op(&self.env, |c| {
            chorus_server::access::scope::grant(c, &a_id, &sc_shared).unwrap();
            chorus_server::access::scope::grant(c, &b_id, &sc_shared).unwrap();
            if init.has_guest_c {
                chorus_server::access::scope::grant(c, &c_id, &sc_shared).unwrap();
            }
        });
        self.apply_seed_op(0, "space.create", &sc_shared, Some(&sp_shared), json!({"kind": "shared", "name": "Club"}));
        self.apply_seed_op(0, "space.join", &sc_shared, Some(&sp_shared), json!({"account_id": a_id}));
        self.apply_seed_op(0, "space.join", &sc_shared, Some(&sp_shared), json!({"account_id": b_id}));
        let ch_open = self.next_id(31);
        self.apply_seed_op(
            0,
            "channel.create",
            &sc_shared,
            Some(&ch_open),
            json!({"space_id": sp_shared, "kind": "text", "name": "open"}),
        );
        let ch_secret = self.next_id(31);
        self.apply_seed_op(
            0,
            "channel.create",
            &sc_shared,
            Some(&ch_secret),
            json!({"space_id": sp_shared, "kind": "text", "name": "mods"}),
        );
        self.apply_seed_op(
            0,
            "channel.set_permission",
            &sc_shared,
            Some(&ch_secret),
            json!({"target_type": "account", "target_id": b_id, "allow": [], "deny": ["view"]}),
        );
        if init.has_guest_c {
            self.apply_seed_op(
                0,
                "channel.set_permission",
                &sc_shared,
                Some(&ch_open),
                json!({"target_type": "account", "target_id": c_id, "allow": ["view", "send", "react"], "deny": []}),
            );
        }
        // A message in the channel Bravo may not view: the hidden target *inside* a space the
        // account is a member of, which is the "member" role A.4 now probes for every named object
        // (round 7; the old probes had only the outsider and owner roles).
        let secret_msg = self.next_id(42);
        self.apply_seed_op(
            0,
            "message.send",
            &sc_shared,
            Some(&secret_msg),
            json!({"channel_id": ch_secret, "authors": [m_a1], "text": "mods only", "entities": [], "attachments": []}),
        );
        let secret_meta = MsgMeta {
            id: secret_msg,
            scope: sc_shared.clone(),
            channel_id: ch_secret.clone(),
            has_poll: false,
            author: a_id.clone(),
        };
        self.sp_shared = sp_shared;
        self.channels.push((ch_open.clone(), sc_shared.clone()));
        self.channels.push((ch_secret, sc_shared.clone()));

        // DM space Alpha <-> Bravo
        let sp_dm = self.next_id(30);
        let sc_dm = format!("space:{sp_dm}");
        db_op(&self.env, |c| {
            chorus_server::access::scope::grant(c, &a_id, &sc_dm).unwrap();
            chorus_server::access::scope::grant(c, &b_id, &sc_dm).unwrap();
        });
        self.apply_seed_op(0, "space.create", &sc_dm, Some(&sp_dm), json!({"kind": "dm", "name": "DM"}));
        self.apply_seed_op(0, "space.join", &sc_dm, Some(&sp_dm), json!({"account_id": a_id}));
        self.apply_seed_op(0, "space.join", &sc_dm, Some(&sp_dm), json!({"account_id": b_id}));
        let ch_dm = self.next_id(31);
        self.apply_seed_op(
            0,
            "channel.create",
            &sc_dm,
            Some(&ch_dm),
            json!({"space_id": sp_dm, "kind": "text", "name": "dm"}),
        );
        self.sp_dm = sp_dm;
        self.channels.push((ch_dm, sc_dm.clone()));

        // Delta's own internal space: every account owns one, so A.4 asks hidden-vs-unknown of an
        // owner naming a target outside the space it owns (review r4 Opus high 1).
        let sp_d_int = self.next_id(30);
        let sc_d_int = format!("space:{sp_d_int}");
        db_op(&self.env, |c| chorus_server::access::scope::grant(c, &d_id, &sc_d_int).unwrap());
        self.apply_seed_op(
            3,
            "space.create",
            &sc_d_int,
            Some(&sp_d_int),
            json!({"kind": "internal", "name": "Internal"}),
        );
        let ch_d_int = self.next_id(31);
        self.apply_seed_op(
            3,
            "channel.create",
            &sc_d_int,
            Some(&ch_d_int),
            json!({"space_id": sp_d_int, "kind": "text", "name": "notes"}),
        );
        self.owned_rooms.push((3, sc_d_int, ch_d_int));

        // Seed 1 initial public message in shared #open
        let init_msg = self.next_id(40);
        self.apply_seed_op(
            0,
            "message.send",
            &sc_shared,
            Some(&init_msg),
            json!({
                "channel_id": ch_open,
                "authors": [m_a1],
                "text": "welcome to club",
                "entities": [],
                "attachments": []
            }),
        );
        self.messages.push(MsgMeta {
            id: init_msg.clone(),
            scope: sc_shared.clone(),
            channel_id: ch_open.clone(),
            has_poll: false,
            author: a_id.clone(),
        });
        // Appended after the seed message so the fixed specs' message indices are unchanged.
        self.messages.push(secret_meta);

        // Private journal posts, each with a poll (round 7): for every other account an existing
        // post and an existing poll it may not see, for the quote, repost, highlight, post-reaction
        // and poll-parent probes.
        for (idx, scope, member, tag) in
            [(1usize, b_scope.clone(), m_b.clone(), 50u16), (2, c_scope.clone(), m_c1.clone(), 51)]
        {
            let pid = self.next_id(tag);
            self.apply_seed_op(
                idx,
                "post.create",
                &scope,
                Some(&pid),
                json!({
                    "kind": "note",
                    "authors": [member],
                    "text": "private probe",
                    "entities": [],
                    "visibility": {"mode": "private"},
                    "poll": {
                        "question": "Pick one?",
                        "multiple": false,
                        "options": [{"id": "o1", "text": "One"}, {"id": "o2", "text": "Two"}]
                    }
                }),
            );
            self.posts.push(PostMeta { id: pid, author: self.accounts[idx].id.clone(), has_poll: true });
        }
        // Server-visible Alpha posts (one with a poll, one without) so `GenStep::PollAction` with
        // `post.poll_close` exercises author-only close and non-poll post refusal alongside
        // private-post holds (Wave 11 Hydrogen Finding 2).
        let pub_poll_pid = self.next_id(52);
        self.apply_seed_op(
            0,
            "post.create",
            &a_scope,
            Some(&pub_poll_pid),
            json!({
                "kind": "note",
                "authors": [m_a1.clone()],
                "text": "public poll",
                "entities": [],
                "visibility": {"mode": "server"},
                "poll": {
                    "question": "Pick one?",
                    "multiple": false,
                    "options": [{"id": "o1", "text": "One"}, {"id": "o2", "text": "Two"}]
                }
            }),
        );
        self.posts.push(PostMeta { id: pub_poll_pid, author: a_id.clone(), has_poll: true });
        let pub_nonpoll_pid = self.next_id(53);
        self.apply_seed_op(
            0,
            "post.create",
            &a_scope,
            Some(&pub_nonpoll_pid),
            json!({
                "kind": "note",
                "authors": [m_a1.clone()],
                "text": "public plain post",
                "entities": [],
                "visibility": {"mode": "server"}
            }),
        );
        self.posts.push(PostMeta { id: pub_nonpoll_pid, author: a_id.clone(), has_poll: false });

        // Optional follow Bravo -> Alpha
        if init.follow_b_to_a {
            let asked = db_op(&self.env, |c| follows::ask(c, &b_id, &a_id, self.now).unwrap());
            if let Some(op) = asked.op {
                self.record_accepted(&op);
            }
            self.follow_ids.insert((1, 0), asked.id.clone());
            self.apply_seed_op(0, "follow.accept", &a_scope, Some(&asked.id), json!({}));
        }

        // Optional deep 32-hop thread chain to exercise MAX_THREAD_DEPTH=32 boundary (too_deep at 33)
        if init.build_deep_thread {
            let mut cur_msg = init_msg;
            for depth in 0..32usize {
                let th = self.next_id(32);
                self.apply_seed_op(
                    0,
                    "channel.create",
                    &sc_shared,
                    Some(&th),
                    json!({
                        "space_id": self.sp_shared,
                        "kind": "thread",
                        "name": format!("th-{depth}"),
                        "parent_message_id": cur_msg,
                    }),
                );
                let next_msg = self.next_id(41);
                self.apply_seed_op(
                    0,
                    "message.send",
                    &sc_shared,
                    Some(&next_msg),
                    json!({
                        "channel_id": th,
                        "authors": [m_a1],
                        "text": format!("hop-{depth}"),
                        "entities": [],
                        "attachments": []
                    }),
                );
                if depth == 30 || depth == 31 {
                    self.channels.push((th.clone(), sc_shared.clone()));
                    self.messages.push(MsgMeta {
                        id: next_msg.clone(),
                        scope: sc_shared.clone(),
                        channel_id: th,
                        has_poll: false,
                        author: a_id.clone(),
                    });
                }
                cur_msg = next_msg;
            }
        }

        // Enable sharing opt-ins on Alpha and Bravo to test Action::Live / receipts / typing
        self.apply_seed_op(
            0,
            "pref.set",
            &a_scope,
            Some(&a_id),
            json!({"device": "", "key": "share_typing", "value": true}),
        );
        self.apply_seed_op(
            0,
            "pref.set",
            &a_scope,
            Some(&a_id),
            json!({"device": "", "key": "share_reads", "value": true}),
        );
        self.apply_seed_op(
            1,
            "pref.set",
            &b_scope,
            Some(&b_id),
            json!({"device": "", "key": "share_typing", "value": true}),
        );

        // A.5 (ii): every account's wants are forced to ring for every root channel there is now
        let roots: Vec<String> = self.channels.iter().map(|(c, _)| c.clone()).collect();
        for idx in 0..self.accounts.len() {
            let id = self.accounts[idx].id.clone();
            let scope = format!("account:{id}");
            for ch in &roots {
                self.apply_seed_op(
                    idx,
                    "pref.set",
                    &scope,
                    Some(&id),
                    json!({"device": "", "key": format!("notify_channel:{ch}"), "value": "all"}),
                );
            }
        }
        self.rung = roots.into_iter().collect();

        if init.open_restore_early {
            db_op(&self.env, |c| reconcile::start(c, self.now).unwrap());
            self.restore_opened_at = Some(self.now);
        }
    }

    fn world_snapshot(&mut self) -> World {
        if self.cached_world.is_none() {
            let mut facts = self.reflog.facts();
            if let Some(opened) = self.restore_opened_at {
                facts.restore_windows.push((opened, opened + reconcile::WINDOW_MS));
            }
            self.cached_world = Some(World::from_log(&self.reflog.ops, &facts));
        }
        self.cached_world.as_ref().unwrap().clone()
    }

    fn owner_subject(&self, idx: usize) -> Subject {
        Subject::owner(&self.accounts[idx].id, self.accounts[idx].is_admin)
    }

    fn session(&self, acct: &str, dev: &str, now: i64) -> ingest::Session {
        let mut s = make_session(acct, dev, now, 0);
        if self.ident2_devices {
            // a current device states this release's identity caps (R2a2 adds ident4)
            s.caps.push(chorus_core::sync::CAP_IDENT2.to_string());
            s.caps.push(chorus_core::sync::CAP_IDENT4.to_string());
        }
        s
    }

    fn device_subject(&self, idx: usize, dev_idx: usize) -> Subject {
        Subject {
            account: self.accounts[idx].id.clone(),
            principal: Principal::Device {
                device_id: self.accounts[idx].devices[dev_idx].0.clone(),
                caps: if self.ident2_devices {
                    vec![chorus_core::sync::CAP_IDENT2.into(), chorus_core::sync::CAP_IDENT4.into()]
                } else {
                    Vec::new()
                },
            },
            is_admin: self.accounts[idx].is_admin,
        }
    }

    fn token_subject(&self, idx: usize) -> Subject {
        Subject {
            account: self.accounts[idx].id.clone(),
            principal: Principal::Token { scopes: vec!["read:messages".into()], own_only: true },
            is_admin: self.accounts[idx].is_admin,
        }
    }

    fn server_token_principal(&self, conn: &rusqlite::Connection, idx: usize) -> ServerPrincipal {
        api_data::principal(conn, &self.accounts[idx].read_token, chorus_server::now_ms(), 86_400_000).unwrap()
    }

    /// Execute one generated step + Tier A checks.
    fn run_step(&mut self, step: &GenStep, step_idx: usize) -> Result<(), TestCaseError> {
        let mut touched_msgs: BTreeSet<String> = BTreeSet::new();
        let mut touched_chs: BTreeSet<String> = BTreeSet::new();

        // Negative control (review r4 high 5): a server that drops a queued notification between
        // two steps. Before the tracked rows, a `Deliver` only looked at rows still pending, so
        // the lost ping disappeared from the comparison.
        if plant() == Plant::PrematureCancel && !self.tracked_notifs.is_empty() {
            let ids: Vec<String> = self.tracked_notifs.keys().cloned().collect();
            let now = self.now;
            db_op(&self.env, |conn| {
                for id in ids {
                    conn.execute(
                        "UPDATE notification SET cancelled_at = ?2
                         WHERE id = ?1 AND delivered_at IS NULL AND cancelled_at IS NULL",
                        rusqlite::params![id, now],
                    )
                    .unwrap();
                }
            });
        }

        match step {
            GenStep::DeliverAndAdvance { dt_ms, deliver } => {
                self.now += *dt_ms;
                if *deliver {
                    let now = self.now;
                    let w = self.world_snapshot();
                    let delivered_rows = db_op(&self.env, |conn| {
                        chorus_server::activity::process_due(conn, now).unwrap();
                        let mut st = conn
                            .prepare(
                                "SELECT id, recipient_account_id, source_op_id, payload, due_at, delivered_at
                                 FROM notification WHERE cancelled_at IS NULL AND delivered_at = ?1",
                            )
                            .unwrap();
                        st.query_map([now], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, Option<String>>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, i64>(4)?,
                                r.get::<_, Option<i64>>(5)?,
                            ))
                        })
                        .unwrap()
                        .collect::<Result<Vec<_>, _>>()
                        .unwrap()
                    });
                    for (nid, recipient, src_id, payload_str, _due_at, deliv) in delivered_rows {
                        let Some(src_op_id) = src_id else { continue };
                        let Some(src_op) = self.reflog.ops.iter().find(|o| o.id == src_op_id) else { continue };
                        let is_admin = w.accounts.get(&recipient).is_some_and(|a| a.is_admin);
                        let notify_denied = src_op.entity_id.as_deref().is_some_and(|mid| {
                            matches!(src_op.kind.as_str(), "message.send" | "message.forward")
                                && !can(
                                    &w,
                                    &Subject::owner(&recipient, is_admin),
                                    Action::Notify,
                                    &Object::Message(mid.into()),
                                    now,
                                )
                                .is_allowed()
                        });
                        if deliv == Some(now) && (!receives(&w, &recipient, src_op, now) || notify_denied) {
                            handle_drift(
                                "notify_deliver_vs_receives",
                                "differential",
                                &format!(
                                    "delivered notification {nid} for {recipient} src_op={src_op_id}, reference receives/notify=false"
                                ),
                                Some(src_op),
                                None,
                                self.seed,
                                step_idx,
                            )?;
                        }
                        if let Some(expected_payload) = notify_payload(&w, &recipient, src_op, now)
                            && let Ok(actual_v) = serde_json::from_str::<Value>(&payload_str)
                            && let Some(why) = payload_differs(&actual_v, &expected_payload)
                        {
                            handle_drift(
                                "notify_payload_mismatch",
                                "differential",
                                &format!(
                                    "delivered payload for {recipient}: {why}: server={actual_v} ref={expected_payload:?}"
                                ),
                                Some(src_op),
                                None,
                                self.seed,
                                step_idx,
                            )?;
                        }
                    }
                    // A.5 (ii) at this `Deliver`'s own clock: every tracked row (queued while its
                    // recipient's wants were forced) that is due by now is delivered exactly when
                    // the reference would notify that recipient now, else cancelled; never the
                    // other way round. Each row is judged once, at the first `Deliver` that can
                    // judge it, so one cancelled between two `Deliver`s is judged too (review r4
                    // high 5: only rows still pending at a `Deliver` used to be compared).
                    let state_now: BTreeMap<String, (Option<i64>, Option<i64>)> = db_op(&self.env, |conn| {
                        let mut st = conn
                            .prepare("SELECT id, delivered_at, cancelled_at FROM notification WHERE due_at <= ?1")
                            .unwrap();
                        st.query_map([now], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?))))
                            .unwrap()
                            .collect::<Result<_, _>>()
                            .unwrap()
                    });
                    for (nid, (recipient, src_id)) in self.tracked_notifs.clone() {
                        if self.decided_notifs.contains(&nid) {
                            continue;
                        }
                        let Some((delivered_at, _)) = state_now.get(&nid) else { continue };
                        let Some(src_op) = self.reflog.ops.iter().find(|o| o.id == src_id) else { continue };
                        self.decided_notifs.insert(nid.clone());
                        let expected = notify_payload(&w, &recipient, src_op, now).is_some();
                        let delivered = delivered_at.is_some();
                        if delivered != expected {
                            handle_drift(
                                "notify_delivery_set_mismatch",
                                "differential",
                                &format!(
                                    "row {nid} for {recipient} src={src_id} kind={}: delivered={delivered} reference notifies={expected} at {now}",
                                    src_op.kind
                                ),
                                Some(src_op),
                                None,
                                self.seed,
                                step_idx,
                            )?;
                        }
                    }
                }
            }
            GenStep::FollowAction { follower, target, mode } => {
                let f = (*follower as usize) % self.accounts.len();
                let t = (*target as usize) % self.accounts.len();
                if f != t {
                    let f_id = self.accounts[f].id.clone();
                    let t_id = self.accounts[t].id.clone();
                    let now = self.now;
                    match mode % 3 {
                        0 => {
                            let asked = db_op(&self.env, |c| follows::ask(c, &f_id, &t_id, now));
                            if let Ok(asked) = asked {
                                if let Some(acc) = asked.op {
                                    self.record_accepted(&acc);
                                }
                                self.follow_ids.insert((f, t), asked.id);
                            }
                        }
                        1 => {
                            if let Some(fid) = self.follow_ids.get(&(f, t)).cloned() {
                                let t_scope = format!("account:{t_id}");
                                let op = self.next_op(t, 0, "follow.accept", &t_scope, Some(&fid), json!({}));
                                self.submit_op_and_compare(t, 0, op, false, step_idx)?;
                            }
                        }
                        _ => {
                            if let Some(fid) = self.follow_ids.get(&(f, t)).cloned()
                                && let Ok(Some(acc)) = db_op(&self.env, |c| follows::end(c, &f_id, &fid, now))
                            {
                                self.record_accepted(&acc);
                            }
                        }
                    }
                }
            }
            GenStep::PurgeMessage { msg } => {
                if !self.messages.is_empty() {
                    let meta = &self.messages[(*msg as usize) % self.messages.len()];
                    let mid = meta.id.clone();
                    touched_msgs.insert(mid.clone());
                    let cfg = self.env.state.cfg.clone();
                    let op_ids = {
                        let mut conn = self.env.state.db.write(chorus_server::metrics::Class::Other);
                        let ids = purge::ops_for(&conn, &purge::Target::Message(mid.clone())).unwrap();
                        if !ids.is_empty() {
                            purge::run(&cfg, &mut conn, &purge::Target::Message(mid.clone()), &self.accounts[0].id)
                                .unwrap();
                        }
                        self.reflog.blobs.retain(|h, _| {
                            conn.query_row("SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)", [h.as_str()], |r| {
                                r.get::<_, bool>(0)
                            })
                            .unwrap()
                        });
                        ids
                    };
                    for oid in &op_ids {
                        if let Some(op_mut) = self.reflog.ops.iter_mut().find(|o| &o.id == oid) {
                            let orig_kind = op_mut.kind.clone();
                            let orig_acct = op_mut.account_id.clone();
                            let ch = op_mut.payload.get("channel_id").and_then(Value::as_str).map(str::to_string);
                            let meta = self.reflog.op_meta.get(oid).cloned();
                            let ek = if orig_kind.starts_with("channel.") {
                                ErasedKind::Channel
                            } else if orig_kind.starts_with("space.") {
                                ErasedKind::Space
                            } else {
                                ErasedKind::Message
                            };
                            let orig_eid = op_mut.entity_id.clone();
                            // D-463: mirror the server's tombstone exactly (`data_locations::
                            // erase_rows`): `visibility` is rebuilt as its mode alone, and a
                            // message send/forward that omitted it (the public default) keeps
                            // `{"mode":"all"}` so its thread keeps the audience it had. Anything
                            // else keeps no visibility at all and stays "unknown, so hidden".
                            let vis = match op_mut.payload.get("visibility").and_then(|v| v.get("mode")) {
                                Some(Value::String(mode)) => Some(json!({"mode": mode})),
                                _ if matches!(orig_kind.as_str(), "message.send" | "message.forward") => {
                                    Some(json!({"mode": "all"}))
                                }
                                _ => None,
                            };
                            let mut tombstone = json!({"purged": true, "channel_id": ch});
                            if let Some(v) = &vis {
                                tombstone["visibility"] = v.clone();
                            }
                            op_mut.payload = tombstone;
                            let fact_id = orig_eid.unwrap_or_else(|| oid.clone());
                            self.reflog
                                .purged
                                .entry(fact_id)
                                .and_modify(|e| {
                                    if e.channel_id.is_none() {
                                        e.channel_id = ch.clone();
                                    }
                                    if e.visibility.is_none() {
                                        e.visibility = vis.clone();
                                    }
                                    if e.account_id.is_none() {
                                        e.account_id = orig_acct.clone();
                                    }
                                })
                                .or_insert(PurgeFact {
                                    kind: ek,
                                    account_id: orig_acct,
                                    received_at: meta.map(|m| m.received_at),
                                    occurred_at: op_mut.occurred_at.or(Some(op_mut.time())),
                                    channel_id: ch,
                                    visibility: vis,
                                });
                        }
                    }
                    self.cached_world = None;
                }
            }
            GenStep::RestoreToggle { open } => {
                let now = self.now;
                if *open {
                    db_op(&self.env, |c| reconcile::start(c, now).unwrap());
                    if self.restore_opened_at.is_none() {
                        self.restore_opened_at = Some(now);
                    }
                } else {
                    if let Some(opened) = self.restore_opened_at.take() {
                        self.reflog.restore_windows.push((opened, now));
                    }
                    db_op(&self.env, |c| reconcile::close(c).unwrap());
                }
                self.cached_world = None;
            }
            GenStep::OutOfOrderChildFirst { actor, ch } => {
                let a = (*actor as usize) % self.accounts.len();
                let (ch_id, scope) = self.channels[(*ch as usize) % self.channels.len()].clone();
                let missing_parent = self.next_id(42);
                let reply_id = self.next_id(43);
                let reply_op = self.next_op(
                    a,
                    0,
                    "message.send",
                    &scope,
                    Some(&reply_id),
                    json!({
                        "channel_id": ch_id,
                        "authors": [self.accounts[a].members[0]],
                        "text": "reply before parent",
                        "entities": [],
                        "attachments": [],
                        "reply_to": missing_parent
                    }),
                );
                let _ = self.submit_op_and_compare(a, 0, reply_op, false, step_idx)?;
                // Now parent arrives afterward
                let parent_op = self.next_op(
                    0,
                    0,
                    "message.send",
                    &scope,
                    Some(&missing_parent),
                    json!({
                        "channel_id": ch_id,
                        "authors": [self.accounts[0].members[0]],
                        "text": "late parent",
                        "entities": [],
                        "attachments": []
                    }),
                );
                if self.submit_op_and_compare(0, 0, parent_op, false, step_idx)? {
                    self.messages.push(MsgMeta {
                        id: missing_parent.clone(),
                        scope,
                        channel_id: ch_id.clone(),
                        has_poll: false,
                        author: self.accounts[0].id.clone(),
                    });
                    touched_msgs.insert(missing_parent);
                }
                touched_chs.insert(ch_id);
            }
            _ => {
                if let Some((actor, dev, op, restore_flag, opt_new_msg, opt_new_ch)) = self.build_op(step) {
                    let ch_hint = op.payload.get("channel_id").and_then(Value::as_str).map(str::to_string);
                    let eid_hint = op.entity_id.clone();
                    let accepted = self.submit_op_and_compare(actor, dev, op, restore_flag, step_idx)?;
                    if accepted {
                        if let Some(m) = opt_new_msg {
                            touched_msgs.insert(m.id.clone());
                            self.messages.push(m);
                        }
                        if let Some(c) = opt_new_ch {
                            touched_chs.insert(c.0.clone());
                            self.channels.push(c);
                        }
                        if matches!(step, GenStep::Remap { .. })
                            && let Some(rid) = &eid_hint
                        {
                            self.remaps.push((actor, rid.clone()));
                        }
                        if let GenStep::Relation { template, .. } = step
                            && let Some(eid) = &eid_hint
                        {
                            let name = RELATION_TEMPLATES[(*template as usize) % RELATION_TEMPLATES.len()];
                            if eid.as_str()
                                == chorus_core::identity::template_patches(&self.accounts[actor].id, name).unwrap().0
                            {
                                self.rel_types.push((actor, name));
                            } else if !self.relations.iter().any(|(_, r)| r == eid) {
                                self.relations.push((actor, eid.clone()));
                            }
                        }
                    }
                    if let Some(c) = ch_hint {
                        touched_chs.insert(c);
                    }
                    if let Some(e) = eid_hint {
                        touched_msgs.insert(e);
                    }
                }
            }
        }

        // Tier A.2 Read Matrix (touched every step, full every 3rd step)
        let full_scan = step_idx.is_multiple_of(3);
        self.check_read_matrix(&touched_chs, &touched_msgs, full_scan, step_idx)?;

        // Tier A.3 Non-mutating Write Probe Matrix (SAVEPOINT)
        self.check_write_probes(&touched_chs, &touched_msgs, step_idx)?;

        // Tier A.4 Hidden == Unknown (§2.3 Oracle Check, every 4th step): the hand-listed kinds,
        // and the set derived from the catalogue's named targets (round 7)
        if step_idx.is_multiple_of(4) {
            self.check_hidden_unknown_oracle(step_idx)?;
            self.check_named_target_oracle(step_idx)?;
        }

        // Tier A.2 for erased ids: every op naming an erased message, every account (D-463)
        self.check_erased_target_receives(step_idx)?;

        // Tier A.5 Universal notification sanity on active queued/delivered rows
        self.check_notifications(step_idx, matches!(step, GenStep::SendMessage { .. }))?;

        // Periodically exercise rotating reader families including HTTP blobs, search, spaces, receipts, typing, digest
        self.check_reader_families(step_idx)?;

        Ok(())
    }

    fn build_op(&mut self, step: &GenStep) -> Option<BuiltOp> {
        match step {
            GenStep::SendMessage {
                actor,
                dev,
                ch,
                vis,
                with_blob,
                with_poll,
                reply_to,
                forward_of,
                mention_member,
            } => {
                let a = (*actor as usize) % self.accounts.len();
                let d = (*dev as usize) % 2;
                let (ch_id, scope) = self.channels[(*ch as usize) % self.channels.len()].clone();
                let msg_id = self.next_id(40);
                let author_mem = self.accounts[a].members[0].clone();
                let mut payload = json!({
                    "channel_id": ch_id,
                    "authors": [author_mem],
                    "text": format!("msg-{msg_id}"),
                    "entities": [],
                    "attachments": []
                });
                match vis {
                    MsgVis::All => {}
                    MsgVis::SystemOnly => {
                        payload["visibility"] = json!({"mode": "system_only"});
                    }
                    MsgVis::MembersGroupOrFirst => {
                        let mem = self.accounts[0].members.get(1).unwrap_or(&self.accounts[0].members[0]);
                        payload["visibility"] = json!({"mode": "members", "member_ids": [mem]});
                    }
                }
                if *with_blob {
                    let hash = if a == 2 { &self.blob_c_unheld } else { &self.blob_a };
                    payload["blob_hash"] = json!(hash);
                }
                if *with_poll {
                    payload["poll"] = json!({
                        "question": "Pick one?",
                        "multiple": false,
                        "options": [{"id": "o1", "text": "One"}, {"id": "o2", "text": "Two"}]
                    });
                }
                if let Some(ri) = reply_to
                    && !self.messages.is_empty()
                {
                    let ref_id = &self.messages[(*ri as usize) % self.messages.len()].id;
                    payload["reply_to"] = json!(ref_id);
                }
                if let Some(fi) = forward_of
                    && !self.messages.is_empty()
                {
                    let ref_id = &self.messages[(*fi as usize) % self.messages.len()].id;
                    payload["forward_of_id"] = json!(ref_id);
                }
                if *mention_member {
                    let target_mem = self.accounts[0].members[0].clone();
                    payload["text"] = json!("hey");
                    payload["entities"] =
                        json!([{"type": "mention", "offset": 0, "length": 3, "member_id": target_mem}]);
                }
                let new_msg = Some(MsgMeta {
                    id: msg_id.clone(),
                    scope: scope.clone(),
                    channel_id: ch_id,
                    has_poll: *with_poll,
                    author: self.accounts[a].id.clone(),
                });
                let op = self.next_op(a, d, "message.send", &scope, Some(&msg_id), payload);
                Some((a, d, op, false, new_msg, None))
            }
            GenStep::EditMessage { actor, msg, tag } => {
                if self.messages.is_empty() {
                    return None;
                }
                let a = (*actor as usize) % self.accounts.len();
                let meta = &self.messages[(*msg as usize) % self.messages.len()];
                let scope = meta.scope.clone();
                let mid = meta.id.clone();
                let op = self.next_op(
                    a,
                    0,
                    "message.edit",
                    &scope,
                    Some(&mid),
                    json!({"text": format!("edited-{tag}"), "entities": []}),
                );
                Some((a, 0, op, false, None, None))
            }
            GenStep::DeleteOrRestoreMessage { actor, msg, restore } => {
                if self.messages.is_empty() {
                    return None;
                }
                let a = (*actor as usize) % self.accounts.len();
                let meta = &self.messages[(*msg as usize) % self.messages.len()];
                let scope = meta.scope.clone();
                let mid = meta.id.clone();
                let kind = if *restore { "message.restore" } else { "message.delete" };
                let op = self.next_op(a, 0, kind, &scope, Some(&mid), json!({}));
                Some((a, 0, op, false, None, None))
            }
            GenStep::PinOrUnpinMessage { actor, msg, pin } => {
                if self.messages.is_empty() {
                    return None;
                }
                let a = (*actor as usize) % self.accounts.len();
                let meta = &self.messages[(*msg as usize) % self.messages.len()];
                let scope = meta.scope.clone();
                let mid = meta.id.clone();
                let kind = if *pin { "message.pin" } else { "message.unpin" };
                let op = self.next_op(a, 0, kind, &scope, Some(&mid), json!({}));
                Some((a, 0, op, false, None, None))
            }
            GenStep::CreateThread { actor, msg } => {
                if self.messages.is_empty() {
                    return None;
                }
                let a = (*actor as usize) % self.accounts.len();
                let meta = &self.messages[(*msg as usize) % self.messages.len()];
                let scope = meta.scope.clone();
                let sp_id = scope.strip_prefix("space:").unwrap().to_string();
                let parent_id = meta.id.clone();
                let th_id = self.next_id(33);
                let new_ch = Some((th_id.clone(), scope.clone()));
                let op = self.next_op(
                    a,
                    0,
                    "channel.create",
                    &scope,
                    Some(&th_id),
                    json!({
                        "space_id": sp_id,
                        "kind": "thread",
                        "name": format!("th-{th_id}"),
                        "parent_message_id": parent_id
                    }),
                );
                Some((a, 0, op, false, None, new_ch))
            }
            GenStep::ReactMessage { actor, msg, add } => {
                if self.messages.is_empty() {
                    return None;
                }
                let a = (*actor as usize) % self.accounts.len();
                let meta = &self.messages[(*msg as usize) % self.messages.len()];
                let scope = meta.scope.clone();
                let mid = meta.id.clone();
                let member = self.accounts[a].members[0].clone();
                let kind = if *add { "reaction.add" } else { "reaction.remove" };
                let op = self.next_op(
                    a,
                    0,
                    kind,
                    &scope,
                    None,
                    json!({"target_type": "message", "target_id": mid, "emoji": "✨", "member_id": member}),
                );
                Some((a, 0, op, false, None, None))
            }
            GenStep::PollAction { actor, msg, action } => {
                let a = (*actor as usize) % self.accounts.len();
                let acct_scope = format!("account:{}", self.accounts[a].id);
                if matches!(action, PollOpKind::PostClose) {
                    // Sample across both posts and messages (including message polls) to verify
                    // kind-scoped `post.poll_close` lookup parity (Wave 11 Opus p5 M1).
                    let total = self.posts.len() + self.messages.len();
                    if total == 0 {
                        return None;
                    }
                    let idx = (*msg as usize) % total;
                    let pid = if idx < self.posts.len() {
                        self.posts[idx].id.clone()
                    } else {
                        self.messages[idx - self.posts.len()].id.clone()
                    };
                    let op = self.next_op(a, 0, "post.poll_close", &acct_scope, Some(&pid), json!({}));
                    return Some((a, 0, op, false, None, None));
                }
                let polls: Vec<&MsgMeta> = self.messages.iter().filter(|m| m.has_poll).collect();
                let target = if !polls.is_empty() {
                    polls[(*msg as usize) % polls.len()]
                } else if !self.messages.is_empty() {
                    &self.messages[(*msg as usize) % self.messages.len()]
                } else {
                    return None;
                };
                let mem = self.accounts[a].members[0].clone();
                let mid = target.id.clone();
                let mscope = target.scope.clone();
                let ch_id = target.channel_id.clone();
                let op = match action {
                    PollOpKind::Vote => self.next_op(
                        a,
                        0,
                        "poll.vote",
                        &acct_scope,
                        Some(&mid),
                        json!({"member_id": mem, "choices": ["o1"]}),
                    ),
                    PollOpKind::Close => {
                        self.next_op(a, 0, "message.poll_close", &mscope, Some(&mid), json!({"channel_id": ch_id}))
                    }
                    PollOpKind::Nudge => self.next_op(
                        a,
                        0,
                        "poll.nudge",
                        &acct_scope,
                        Some(&mid),
                        json!({"member_ids": [self.accounts[0].members[0]], "by_member": mem}),
                    ),
                    PollOpKind::PostClose => unreachable!(),
                };
                Some((a, 0, op, false, None, None))
            }
            GenStep::SetPermission { actor, on_channel, target_role_or_acc, perm_bit, allow } => {
                let a = (*actor as usize) % self.accounts.len();
                let perms = ["view", "send", "thread", "react", "pin", "manage", "invite", "history"];
                let perm = perms[(*perm_bit as usize) % perms.len()];
                let (ttype, tid) = match target_role_or_acc % 4 {
                    0 => ("role", "member".to_string()),
                    1 => ("role", "guest".to_string()),
                    2 => ("account", self.accounts[1].id.clone()),
                    _ => ("account", self.accounts[2].id.clone()),
                };
                let (allow_arr, deny_arr) = if *allow { (vec![perm], vec![]) } else { (vec![], vec![perm]) };
                let payload = json!({
                    "target_type": ttype,
                    "target_id": tid,
                    "allow": allow_arr,
                    "deny": deny_arr
                });
                if let Some(ci) = on_channel {
                    let (ch_id, scope) = self.channels[(*ci as usize) % self.channels.len()].clone();
                    let op = self.next_op(a, 0, "channel.set_permission", &scope, Some(&ch_id), payload);
                    Some((a, 0, op, false, None, None))
                } else {
                    let sc = format!("space:{}", self.sp_shared);
                    let sp = self.sp_shared.clone();
                    let op = self.next_op(a, 0, "space.set_permission", &sc, Some(&sp), payload);
                    Some((a, 0, op, false, None, None))
                }
            }
            GenStep::MembershipChurn { actor, target, join } => {
                let a = (*actor as usize) % self.accounts.len();
                let t = (*target as usize) % self.accounts.len();
                let t_id = self.accounts[t].id.clone();
                let sp = self.sp_shared.clone();
                let sc = format!("space:{sp}");
                let kind = if *join { "space.join" } else { "space.leave" };
                let op = self.next_op(a, 0, kind, &sc, Some(&sp), json!({"account_id": t_id}));
                Some((a, 0, op, false, None, None))
            }
            GenStep::FrontSwitch { actor, member_sel, clear } => {
                let a = (*actor as usize) % self.accounts.len();
                let acct_scope = format!("account:{}", self.accounts[a].id);
                let entries = if *clear {
                    json!([])
                } else {
                    let mems = &self.accounts[a].members;
                    let m = &mems[(*member_sel as usize) % mems.len()];
                    json!([{"subject_type": "member", "subject_id": m, "is_primary": true}])
                };
                let sw_id = self.next_id(60);
                let op = self.next_op(a, 0, "front.switch", &acct_scope, Some(&sw_id), json!({"entries": entries}));
                Some((a, 0, op, false, None, None))
            }
            GenStep::SetPrefOrExclusion { actor, kind, ch, sp: _sp, on } => {
                let a = (*actor as usize) % self.accounts.len();
                let acct_id = self.accounts[a].id.clone();
                let acct_scope = format!("account:{acct_id}");
                let (ch_id, _) = self.channels[(*ch as usize) % self.channels.len()].clone();
                let mem = self.accounts[a].members[0].clone();
                if kind % 5 == 2 {
                    self.wants_touched.insert(acct_id.clone());
                }
                let (key, val) = match kind % 5 {
                    0 => (
                        format!("chat_exclude:{ch_id}"),
                        if *on { json!(self.accounts[a].members.clone()) } else { json!([]) },
                    ),
                    1 => (format!("chat_hidden:{ch_id}"), if *on { json!(self.now) } else { json!(null) }),
                    2 => (
                        format!("notify_member:{}", self.accounts[0].id),
                        json!({"mode": if *on { "only" } else { "all" }, "member_ids": [mem]}),
                    ),
                    3 => ("share_typing".into(), json!(*on)),
                    _ => ("share_reads".into(), json!(*on)),
                };
                let op = self.next_op(
                    a,
                    0,
                    "pref.set",
                    &acct_scope,
                    Some(&acct_id),
                    json!({"device": "", "key": key, "value": val}),
                );
                Some((a, 0, op, false, None, None))
            }
            GenStep::ChatExclusion { actor, ch, mode } => {
                let a = (*actor as usize) % self.accounts.len();
                let acct_id = self.accounts[a].id.clone();
                let acct_scope = format!("account:{acct_id}");
                let (ch_id, _) = self.channels[(*ch as usize) % self.channels.len()].clone();
                let members = &self.accounts[a].members;
                let value = match mode % 5 {
                    0 => json!(members),
                    1 => {
                        let first = &members[0];
                        let second = members.get(1).unwrap_or(first);
                        json!([first, second, first])
                    }
                    2 => Value::Null,
                    3 => json!([]),
                    _ => json!([members[0], self.accounts[(a + 1) % self.accounts.len()].members[0]]),
                };
                let op = self.next_op(
                    a,
                    0,
                    "pref.set",
                    &acct_scope,
                    Some(&acct_id),
                    json!({"device": "", "key": format!("chat_exclude:{ch_id}"), "value": value}),
                );
                Some((a, 0, op, false, None, None))
            }
            GenStep::SetSharing { actor, member_names, fronts, delay_min } => {
                let a = (*actor as usize) % self.accounts.len();
                let sp = self.sp_shared.clone();
                let sc = format!("space:{sp}");
                let mut p = serde_json::Map::new();
                if let Some(mn) = member_names {
                    p.insert("member_names".into(), json!(*mn));
                }
                if let Some(fr) = fronts {
                    p.insert("fronts".into(), json!(*fr));
                }
                if let Some(dm) = delay_min {
                    p.insert("fronts_delay_min".into(), json!(*dm));
                }
                if p.is_empty() {
                    p.insert("member_names".into(), json!(true));
                }
                let op = self.next_op(a, 0, "space.set_sharing", &sc, Some(&sp), Value::Object(p));
                Some((a, 0, op, false, None, None))
            }
            GenStep::ReadMark { actor, msg } => {
                if self.messages.is_empty() {
                    return None;
                }
                let a = (*actor as usize) % self.accounts.len();
                let meta = &self.messages[(*msg as usize) % self.messages.len()];
                let scope = meta.scope.clone();
                let mid = meta.id.clone();
                let ch_id = meta.channel_id.clone();
                let op = self.next_op(
                    a,
                    0,
                    "read.mark",
                    &scope,
                    Some(&mid),
                    json!({"channel_id": ch_id, "message_id": mid, "reader_member_id": ""}),
                );
                Some((a, 0, op, false, None, None))
            }
            GenStep::Lifecycle { actor, ch, mode } => {
                let a = (*actor as usize) % self.accounts.len();
                let (ch_id, scope) = self.channels[(*ch as usize) % self.channels.len()].clone();
                let op = match mode % 4 {
                    0 => self.next_op(a, 0, "channel.archive", &scope, Some(&ch_id), json!({})),
                    1 => self.next_op(a, 0, "channel.delete", &scope, Some(&ch_id), json!({})),
                    2 => {
                        let dm_id = self.sp_dm.clone();
                        self.next_op(a, 0, "space.delete", &format!("space:{dm_id}"), Some(&dm_id), json!({}))
                    }
                    _ => {
                        // Soft-delete one of Alpha's public seeded posts (leaving indices 0..2
                        // private A.4 probe posts untouched) to exercise M2 deleted-post polls.
                        if self.posts.len() <= 2 {
                            return None;
                        }
                        let pid = self.posts[2 + ((*ch as usize) % (self.posts.len() - 2))].id.clone();
                        let sc_a = format!("account:{}", self.accounts[0].id);
                        return Some((
                            0,
                            0,
                            self.next_op(0, 0, "post.delete", &sc_a, Some(&pid), json!({})),
                            false,
                            None,
                            None,
                        ));
                    }
                };
                Some((a, 0, op, false, None, None))
            }
            GenStep::RestoreReplay { orig_actor, sender, ch, preserved, restore_flag } => {
                let oa = (*orig_actor as usize) % self.accounts.len();
                let s = (*sender as usize) % self.accounts.len();
                let (ch_id, scope) = self.channels[(*ch as usize) % self.channels.len()].clone();
                let msg_id = self.next_id(44);
                let mut op = self.next_op(
                    s,
                    0,
                    "message.send",
                    &scope,
                    Some(&msg_id),
                    json!({
                        "channel_id": ch_id,
                        "authors": [self.accounts[oa].members[0]],
                        "text": "replayed historical",
                        "entities": [],
                        "attachments": []
                    }),
                );
                if *preserved {
                    op.account_id = Some(self.accounts[oa].id.clone());
                    op.device_id = Some(self.accounts[oa].devices[0].0.clone());
                    op.occurred_at = Some(self.now - 10_000);
                    op.received_at = Some(self.now - 9_000);
                }
                let new_msg = Some(MsgMeta {
                    id: msg_id.clone(),
                    scope: scope.clone(),
                    channel_id: ch_id,
                    has_poll: false,
                    author: self.accounts[oa].id.clone(),
                });
                Some((s, 0, op, *restore_flag, new_msg, None))
            }
            GenStep::HostileOp { kind, actor, ch, msg } => {
                let a = (*actor as usize) % self.accounts.len();
                let (ch_id, scope) = self.channels[(*ch as usize) % self.channels.len()].clone();
                match kind {
                    HostileKind::SpoofedAccountId => {
                        let victim = self.accounts[(a + 1) % self.accounts.len()].id.clone();
                        let mid = self.next_id(45);
                        let mut op = self.next_op(
                            a,
                            0,
                            "message.send",
                            &scope,
                            Some(&mid),
                            json!({"channel_id": ch_id, "authors": [], "text": "spoof", "entities": []}),
                        );
                        op.account_id = Some(victim);
                        Some((a, 0, op, false, None, None))
                    }
                    HostileKind::CrossSpaceChannel => {
                        let wrong_scope = format!("space:{}", self.sp_dm);
                        let src_ch = self.channels[0].0.clone();
                        let mid = self.next_id(46);
                        let op = self.next_op(
                            a,
                            0,
                            "message.send",
                            &wrong_scope,
                            Some(&mid),
                            json!({"channel_id": src_ch, "authors": [], "text": "cross", "entities": []}),
                        );
                        Some((a, 0, op, false, None, None))
                    }
                    HostileKind::SubjectMismatch => {
                        if self.messages.len() < 2 {
                            return None;
                        }
                        let m1 = &self.messages[(*msg as usize) % self.messages.len()];
                        let m2 = &self.messages[((*msg as usize) + 1) % self.messages.len()];
                        let m1_scope = m1.scope.clone();
                        let m1_id = m1.id.clone();
                        let m2_id = m2.id.clone();
                        let op = self.next_op(
                            a,
                            0,
                            "message.edit",
                            &m1_scope,
                            Some(&m1_id),
                            json!({"message_id": m2_id, "text": "x", "entities": []}),
                        );
                        Some((a, 0, op, false, None, None))
                    }
                    HostileKind::UnheldForeignBlob => {
                        let hash = self.blob_c_unheld.clone();
                        let mid = self.next_id(47);
                        let op = self.next_op(0, 0, "message.send", &scope, Some(&mid), json!({"channel_id": ch_id, "authors": [], "text": "blob", "entities": [], "blob_hash": hash}));
                        Some((0, 0, op, false, None, None))
                    }
                    HostileKind::ClientFollowRequest => {
                        let fid = self.next_id(70);
                        let a_id = self.accounts[0].id.clone();
                        let b_id = self.accounts[1].id.clone();
                        let t_scope = format!("account:{a_id}");
                        let op = self.next_op(
                            1,
                            0,
                            "follow.request",
                            &t_scope,
                            Some(&fid),
                            json!({"follower_account_id": b_id, "target_account_id": a_id}),
                        );
                        Some((1, 0, op, false, None, None))
                    }
                    HostileKind::ClientPollTally => {
                        let mid = self.messages.first()?.id.clone();
                        let msc = self.messages.first()?.scope.clone();
                        let op = self.next_op(
                            0,
                            0,
                            "message.poll_tally",
                            &msc,
                            Some(&mid),
                            json!({"counts": {"o1": 99}, "voters": 99}),
                        );
                        Some((0, 0, op, false, None, None))
                    }
                    HostileKind::PersonSelfMemberDelete => {
                        let b_id = self.accounts[1].id.clone();
                        let b_mem = self.accounts[1].members[0].clone();
                        let b_sc = format!("account:{b_id}");
                        let op = self.next_op(1, 0, "member.delete", &b_sc, Some(&b_mem), json!({}));
                        Some((1, 0, op, false, None, None))
                    }
                    HostileKind::DuplicateOpId => {
                        let existing_id = self.last_op_id.clone()?;
                        let mid = self.next_id(48);
                        let mut op = self.next_op(
                            0,
                            0,
                            "message.send",
                            &scope,
                            Some(&mid),
                            json!({"channel_id": ch_id, "authors": [], "text": "dup", "entities": []}),
                        );
                        op.id = existing_id;
                        Some((0, 0, op, false, None, None))
                    }
                    HostileKind::ExpiredRestoreReplay => {
                        let op_ts = BASE_TIME_MS - 1_000_000;
                        let mid = self.next_id(49);
                        let a_id = self.accounts[0].id.clone();
                        let mut op = self.next_op(0, 0, "message.send", &scope, Some(&mid), json!({"channel_id": ch_id, "authors": [], "text": "old", "entities": [{"type": "bold", "offset": 0, "length": 3}]}));
                        op.occurred_at = Some(op_ts);
                        op.device_at = op_ts;
                        op.account_id = Some(a_id);
                        Some((0, 0, op, true, None, None))
                    }
                }
            }
            GenStep::Remap { actor, mode, from_idx, to_idx, temporal } => {
                // Pick one of the multi-member system accounts (0 = alpha, 2 = charlie).
                let a = if actor % 2 == 0 { 0 } else { 2 };
                let members = &self.accounts[a].members;
                if members.len() < 2 {
                    return None;
                }
                let fi = (*from_idx as usize) % members.len();
                let mut ti = (*to_idx as usize) % members.len();
                if ti == fi {
                    ti = (ti + 1) % members.len();
                }
                let from_id = members[fi].clone();
                let to_id = members[ti].clone();
                let (mode_str, to_arr) = match mode % 6 {
                    0 => ("replaced", json!([to_id])),
                    1 => ("recreated", json!([to_id])),
                    2 => ("shared", json!([to_id])),
                    3 => ("dormant", json!([])),
                    4 => ("unknown", json!([])),
                    _ => ("ended", json!([])),
                };
                // Pick temporal windows that have the same active/inactive state at both synthetic
                // `self.now` and wall-clock `now_ms()` (REST reads like `messages::one` use wall clock).
                let real_now = chorus_server::now_ms();
                let (effective_at, until_at) = match temporal % 4 {
                    0 => (self.now - 10_000, None),
                    1 => (self.now - 10_000, Some(real_now + 86_400_000)),
                    2 => (self.now - 20_000, Some(self.now - 5_000)),
                    _ => (real_now + 86_400_000, None),
                };
                let rid = self.next_id(88);
                let scope = format!("account:{}", self.accounts[a].id);
                let mut payload = json!({
                    "effective_at": effective_at,
                    "scope": "partial",
                    "entries": [{
                        "id": "e1",
                        "from": [from_id],
                        "to": to_arr,
                        "mode": mode_str,
                        "past": "keep",
                        "counts": "split",
                        "handles": "keep",
                    }],
                });
                if let Some(u) = until_at {
                    payload["until_at"] = json!(u);
                }
                let op = self.next_op(a, 0, "remap.create", &scope, Some(&rid), payload);
                Some((a, 0, op, false, None, None))
            }
            GenStep::Relation { actor, template, from_idx, to_idx, effect } => {
                // the multi-member system accounts (0 = alpha, 2 = charlie) own types and rows
                let owner = if actor % 2 == 0 { 0 } else { 2 };
                let name = RELATION_TEMPLATES[(*template as usize) % RELATION_TEMPLATES.len()];
                let owner_id = self.accounts[owner].id.clone();
                let (ty, [_, v2]) = chorus_core::identity::template_patches(&owner_id, name).unwrap();
                // one write in six is another account's, in its own scope, naming the owner's type,
                // members or row (must be refused: D-119, a63)
                let a = if actor % 6 == 5 { (owner + 1) % self.accounts.len() } else { owner };
                let scope = format!("account:{}", self.accounts[a].id);
                let (kind, entity, payload) = if !self.rel_types.contains(&(owner, name)) {
                    // the type first: its structural patch makes the row (`set` upserts)
                    ("reltype.set", ty.clone(), v2)
                } else if *effect == 5 && !self.relations.is_empty() {
                    let (_, rid) = self.relations[(*from_idx as usize) % self.relations.len()].clone();
                    ("relationship.delete", rid, json!({}))
                } else {
                    let members = &self.accounts[owner].members;
                    if members.len() < 2 {
                        return None;
                    }
                    let fi = (*from_idx as usize) % members.len();
                    let mut ti = (*to_idx as usize) % members.len();
                    if ti == fi {
                        ti = (ti + 1) % members.len();
                    }
                    let role = |r: &str| if name == "overseer" { r.to_string() } else { "peer".to_string() };
                    let ends = json!([
                        {"role": role("from"), "kind": "member", "id": members[fi]},
                        {"role": role("to"), "kind": "member", "id": members[ti]},
                    ]);
                    let mut payload = json!({"form": "v2", "type_id": ty, "ends": ends});
                    match effect % 5 {
                        1 => payload["see"] = json!("both"),
                        2 => payload["see_messages"] = json!("both"),
                        3 => payload["act"] = json!("off"),
                        4 => payload["present"] = json!({"access": "both"}),
                        _ => {}
                    }
                    ("relationship.set", self.next_id(87), payload)
                };
                let mut op = self.next_op(a, 0, kind, &scope, Some(&entity), payload);
                op.v = chorus_core::op::patch_version(&op.kind, &op.payload);
                Some((a, 0, op, false, None, None))
            }
            GenStep::RemapReverse { actor, which, reversed } => {
                if self.remaps.is_empty() {
                    return None;
                }
                let (owner, rid) = self.remaps[(*which as usize) % self.remaps.len()].clone();
                // 80% owner reversing their own remap, 20% foreign actor (must be refused).
                let a = if actor % 5 == 0 { (owner + 1) % self.accounts.len() } else { owner };
                let scope = format!("account:{}", self.accounts[a].id);
                let op = self.next_op(a, 0, "remap.reverse", &scope, Some(&rid), json!({ "reversed": reversed }));
                Some((a, 0, op, false, None, None))
            }
            GenStep::DeliverAndAdvance { .. }
            | GenStep::FollowAction { .. }
            | GenStep::PurgeMessage { .. }
            | GenStep::RestoreToggle { .. }
            | GenStep::OutOfOrderChildFirst { .. } => unreachable!(),
        }
    }

    fn submit_op_and_compare(
        &mut self,
        actor: usize,
        dev: usize,
        op: Op,
        restore_flag: bool,
        step_idx: usize,
    ) -> Result<bool, TestCaseError> {
        let now = self.now;
        let acct = self.accounts[actor].id.clone();
        let dev_id = self.accounts[actor].devices[dev].0.clone();
        // Op-id replay is not an access decision (`ACCESS.md` §6.1 accepted oracles; `docs/SYNC.md`
        // §4.2 idempotent acks): the server replays the *original* op's ack and must never apply this
        // payload, so the reference's judgement of the replay does not apply.
        if let Some(prior) = self.reflog.ops.iter().find(|e| e.id == op.id).cloned() {
            let s = self.session(&acct, &dev_id, now);
            let (ack, accepted) =
                db_op(&self.env, |conn| ingest::accept(conn, &s, op.clone(), now, restore_flag).unwrap());
            if accepted.is_some() {
                return Err(TestCaseError::fail(format!(
                    "REPLAYED OP APPLIED AGAIN seed={} step={step_idx}: id={} kind={} replayed kind={}",
                    self.seed, op.id, prior.kind, op.kind
                )));
            }
            // D-547 (Astra d547 H1, r2, r3; SYNC §1): only the op's own account (or a restore copy
            // the device would be handed by ordinary sync) gets the stored stamp. Another account
            // reusing the id is refused like a free id, and learns nothing of the stored op.
            let own = prior.account_id.as_deref() == Some(acct.as_str());
            let stamped = ack.error.is_none() && ack.seq == prior.seq && ack.received_at == prior.received_at;
            let silent = ack.error.is_some()
                && ack.seq.is_none()
                && ack.received_at.is_none()
                && ack.account_id.is_none()
                && ack.device_id.is_none();
            let fine = if own {
                stamped
            } else if restore_flag {
                stamped || silent
            } else {
                silent
            };
            if !fine {
                return Err(TestCaseError::fail(format!(
                    "REPLAYED OP ACK MISMATCH seed={} step={step_idx}: own={own} restore={restore_flag} id={} ack={ack:?} prior={prior:?}",
                    self.seed, op.id
                )));
            }
            return Ok(false);
        }
        let w = self.world_snapshot();
        let subj = self.device_subject(actor, dev);
        let mode = if restore_flag { Mode::Replay } else { Mode::Live };
        let ref_ans = judge_write(&w, &subj, &op, mode, now);

        // asked of the state the op meets, so before it is stored
        let before = self.below_level_answers(&w, &subj, &op, mode);
        let s = self.session(&acct, &dev_id, now);
        let (ack, accepted) = db_op(&self.env, |conn| {
            let (ack, accepted) = ingest::accept(conn, &s, op.clone(), now, restore_flag).unwrap();
            (planted_ack(conn, &op, ack), accepted)
        });
        self.compare_answers(&w, &subj, &op, &ack, &ref_ans, "write", mode, step_idx)?;
        self.probe_below_level(before, step_idx)?;

        if let Some(acc) = accepted {
            // Only record in RefLog if not already present (idempotent retry doesn't duplicate op seq).
            let already = self.reflog.ops.iter().any(|existing| existing.id == acc.op.id);
            if !already {
                self.record_accepted(&acc);
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// IDENTITY §11.2 (I3u): every op a case pushes is also asked of a device below its account's
    /// identity level, as is a pref of that device's own and one of another device's, on both sides:
    /// the account needs `ident2` in a savepoint, and the same world with the level raised. Each
    /// entry: the op, the server's answer, the reference's, and the server's to a device at the level.
    fn below_level_answers(&self, w: &World, subj: &Subject, op: &Op, mode: Mode) -> Vec<BelowLevel> {
        let Principal::Device { device_id, .. } = &subj.principal else { return Vec::new() };
        let (now, acct) = (self.now, &subj.account);
        let mut asked = vec![op.clone()];
        if op.kind == "pref.set" {
            for device in [device_id.as_str(), "another-device"] {
                let mut own = op.clone();
                own.payload["device"] = json!(device);
                asked.push(own);
            }
        }
        let mut raised = w.clone();
        let raised_needs = &mut raised.accounts.get_mut(acct).expect("the author's account").needs;
        if !raised_needs.iter().any(|c| c == chorus_core::sync::CAP_IDENT2) {
            raised_needs.push(chorus_core::sync::CAP_IDENT2.into());
            raised_needs.sort();
        }
        let below_subj = Subject {
            account: subj.account.clone(),
            principal: Principal::Device { device_id: device_id.clone(), caps: Vec::new() },
            is_admin: subj.is_admin,
        };
        asked
            .into_iter()
            .map(|op| {
                let reference = judge_write(&raised, &below_subj, &op, mode, now);
                let (below, at_level) = db_op(&self.env, |conn| {
                    let ask = |caps: &[&str]| {
                        with_savepoint(conn, "below_level_sp", || {
                            let mut cur = chorus_server::accounts::needs(conn, acct).unwrap();
                            if !cur.iter().any(|c| c == chorus_core::sync::CAP_IDENT2) {
                                cur.push(chorus_core::sync::CAP_IDENT2.into());
                                cur.sort();
                                conn.execute(
                                    "UPDATE account SET needs = ?2 WHERE id = ?1",
                                    rusqlite::params![acct, serde_json::to_string(&cur).unwrap()],
                                )
                                .unwrap();
                            }
                            let mut s = make_session(acct, device_id, now, 0);
                            s.caps = caps.iter().map(|c| c.to_string()).collect();
                            ingest::accept(conn, &s, op.clone(), now, mode == Mode::Replay).unwrap().0
                        })
                    };
                    (ask(&[]), ask(&[chorus_core::sync::CAP_IDENT2]))
                });
                BelowLevel {
                    may_push: chorus_server::accounts::below_level_may_push(&op, device_id),
                    op,
                    below,
                    at_level,
                    reference,
                }
            })
            .collect()
    }

    /// The two sides agree about each of [`Self::below_level_answers`]; a refusal of the level gate is
    /// each side's exact answer, never a drift; what the gate lets through is answered as it is for a
    /// device at the level; and of the kinds it lets through, it refuses only what that one is refused
    /// for good.
    fn probe_below_level(&self, answers: Vec<BelowLevel>, step_idx: usize) -> Result<(), TestCaseError> {
        let refused: Sig = ("upgrade_required".into(), chorus_core::sync::UPGRADE_LEVEL_TEXT.into(), false, None);
        for BelowLevel { op, may_push, below, at_level, reference } in answers {
            let (srv, rf) = (ack_sig(&below), ref_sig(&reference));
            let gated = srv == refused || rf == refused;
            let refused_anyway = at_level.error.as_ref().is_some_and(|e| !e.retry);
            let fails = if gated { srv != rf || (may_push && !refused_anyway) } else { srv != ack_sig(&at_level) };
            if fails {
                return Err(TestCaseError::fail(format!(
                    "BELOW THE LEVEL seed={} step={step_idx}: srv={srv:?} ref={rf:?} at the level={:?}\nop={op:?}",
                    self.seed,
                    ack_sig(&at_level)
                )));
            }
            LEVEL_PROBES[usize::from(gated)].fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Tier A.1 / A.3: the server's answer equals `judge_write`'s, code, text and retry
    /// (`ACCESS.md` §6.1). A difference passes only through `classify_answer_drift`'s guarded,
    /// registered entries; anything else fails.
    #[allow(clippy::too_many_arguments)]
    fn compare_answers(
        &self,
        w: &World,
        subject: &Subject,
        op: &Op,
        ack: &AckResult,
        ref_ans: &Answer,
        ctx: &str,
        mode: Mode,
        step_idx: usize,
    ) -> Result<(), TestCaseError> {
        let srv = ack_sig(ack);
        let rf = ref_sig(ref_ans);
        if srv == rf {
            return Ok(());
        }
        let acct = &subject.account;
        let detail = format!(
            "{ctx} answer mismatch acct={acct} kind={} scope={} entity={:?} srv={srv:?} ref={rf:?} targets=[{}]",
            op.kind,
            op.scope,
            op.entity_id,
            target_facts(w, subject, op, self.now)
        );
        match classify_answer_drift(w, subject, op, &srv, &rf, self.now, mode) {
            Some(id) => handle_drift(id, "differential", &detail, Some(op), Some(ref_ans), self.seed, step_idx),
            None => Err(TestCaseError::fail(format!(
                "UNLISTED {ctx} MISMATCH seed={} step={step_idx}: {detail}
op={op:?}
ref={ref_ans:#?}",
                self.seed
            ))),
        }
    }

    fn check_read_matrix(
        &mut self,
        touched_chs: &BTreeSet<String>,
        touched_msgs: &BTreeSet<String>,
        full: bool,
        step_idx: usize,
    ) -> Result<(), TestCaseError> {
        let w = self.world_snapshot();
        let ch_list: Vec<String> = if full {
            self.channels.iter().map(|(c, _)| c.clone()).collect()
        } else {
            touched_chs.iter().cloned().collect()
        };
        let mut msg_list: Vec<String> = if full {
            self.messages.iter().map(|m| m.id.clone()).collect()
        } else {
            touched_msgs.iter().cloned().collect()
        };
        // two ids nobody has seen, every step (§6.1 A.2): never readable, by anyone
        msg_list.extend([det_id(230, step_idx as u64 * 2), det_id(230, step_idx as u64 * 2 + 1)]);

        db_op(&self.env, |conn| -> Result<(), TestCaseError> {
            for a_idx in 0..self.accounts.len() {
                let acct = &self.accounts[a_idx].id;
                let owner_subj = self.owner_subject(a_idx);
                let tok_subj = self.token_subject(a_idx);
                let owner_p = ServerPrincipal::owner(acct);
                let tok_p = self.server_token_principal(conn, a_idx);

                // Channel reads: Fetch & Live
                for ch_id in &ch_list {
                    let obj = Object::Channel(ch_id.clone());
                    let ref_fetch = can(&w, &owner_subj, Action::Fetch, &obj, self.now);
                    let srv_elig = receipts::eligible_space(conn, acct, ch_id).is_some();
                    let srv_typing = app::typing_channel_eligible(conn, acct, ch_id);
                    // `receipts::eligible_space` restricts to live shared/dm spaces; `typing_channel_eligible`
                    // (per-site channel helper; `typing::receive` checks `kind != "internal"` externally) tracks Fetch.
                    let ch_is_shared_or_dm = w
                        .channels
                        .get(ch_id)
                        .and_then(|c| c.space_id.as_deref())
                        .and_then(|sid| w.spaces.get(sid))
                        .is_some_and(|sp| matches!(sp.kind.as_deref(), Some("shared" | "dm")));
                    let exp_live_chan = ref_fetch.is_allowed() && ch_is_shared_or_dm;
                    let exp_typing = ref_fetch.is_allowed();
                    if srv_elig != exp_live_chan || srv_typing != exp_typing {
                        handle_drift(
                            "channel_live_elig_drift",
                            "differential",
                            &format!(
                                "acct={acct} ch={ch_id} srv_elig={srv_elig} srv_typing={srv_typing} exp={exp_live_chan}"
                            ),
                            None,
                            Some(&ref_fetch),
                            self.seed,
                            step_idx,
                        )?;
                    }
                }

                // Message reads across Owner Fetch/Find and ReadToken Fetch
                for mid in &msg_list {
                    let obj = Object::Message(mid.clone());
                    let ref_fetch = can(&w, &owner_subj, Action::Fetch, &obj, self.now);
                    let ref_find = can(&w, &owner_subj, Action::Find, &obj, self.now);
                    let ref_tok_fetch = can(&w, &tok_subj, Action::Fetch, &obj, self.now);

                    let srv_one = messages::one(conn, &owner_p, mid).unwrap().is_some()
                        || (plant() == Plant::PreJoinAsideShown && planted_pre_join_aside(&w, acct, mid));
                    let srv_tok_one = messages::one(conn, &tok_p, mid).unwrap().is_some();
                    let mut cv = CurrentView::new_at(conn, &owner_p, self.now).unwrap();
                    let srv_cv = cv.message(mid).unwrap()
                        || (plant() == Plant::ClearedSearchShown && planted_cleared(&w, acct, mid));

                    if srv_one != ref_fetch.is_allowed() {
                        handle_drift(
                            classify_read_drift(&w, acct, mid, srv_one, ref_fetch.is_allowed(), false, self.now),
                            "differential",
                            &format!(
                                "messages::one mismatch acct={acct} msg={mid} srv={srv_one} ref_fetch={}",
                                ref_fetch.is_allowed()
                            ),
                            None,
                            Some(&ref_fetch),
                            self.seed,
                            step_idx,
                        )?;
                    }
                    if srv_tok_one != ref_tok_fetch.is_allowed() {
                        handle_drift(
                            "token_own_only_read_drift",
                            "differential",
                            &format!(
                                "messages::one token mismatch acct={acct} msg={mid} srv={srv_tok_one} ref={}",
                                ref_tok_fetch.is_allowed()
                            ),
                            None,
                            Some(&ref_tok_fetch),
                            self.seed,
                            step_idx,
                        )?;
                    }
                    if srv_cv != ref_find.is_allowed() {
                        handle_drift(
                            classify_read_drift(&w, acct, mid, srv_cv, ref_find.is_allowed(), true, self.now),
                            "differential",
                            &format!(
                                "CurrentView::message mismatch acct={acct} msg={mid} srv={srv_cv} ref_find={} fetch={} message={:?} channel={:?}",
                                ref_find.is_allowed(),
                                ref_fetch.is_allowed(),
                                w.messages.get(mid),
                                w.messages
                                    .get(mid)
                                    .and_then(|m| m.channel_id.as_deref())
                                    .and_then(|c| w.channels.get(c))
                            ),
                            None,
                            Some(&ref_find),
                            self.seed,
                            step_idx,
                        )?;
                    }
                }
            }
            Ok(())
        })
    }

    fn check_write_probes(
        &mut self,
        touched_chs: &BTreeSet<String>,
        touched_msgs: &BTreeSet<String>,
        step_idx: usize,
    ) -> Result<(), TestCaseError> {
        let w = self.world_snapshot();
        let mut probe_msgs: Vec<String> = touched_msgs.iter().cloned().collect();
        for (idx, m) in self.messages.iter().enumerate() {
            if idx % 8 == step_idx % 8 && !probe_msgs.contains(&m.id) {
                probe_msgs.push(m.id.clone());
            }
        }
        let now = self.now;
        let mut counter = 0u64;

        // every standing, the space's owner included (1a review r3 high 7)
        for a_idx in 0..self.accounts.len() {
            let subj = self.device_subject(a_idx, 0);
            let acct = self.accounts[a_idx].id.clone();
            let dev = self.accounts[a_idx].devices[0].0.clone();

            for mid in &probe_msgs {
                let Some(meta) = self.messages.iter().find(|m| &m.id == mid) else { continue };
                // every write naming a message (1a review r3 high 7): its own actions, a read mark,
                // and a reply, a forward and a thread referring to it
                for kind in [
                    "message.edit",
                    "message.delete",
                    "message.restore",
                    "message.pin",
                    "reaction.add",
                    "read.mark",
                    "reply",
                    "forward",
                    "thread",
                ] {
                    counter += 1;
                    let op_id = det_id(120, (step_idx as u64) * 10_000 + counter);
                    let fresh = det_id(123, (step_idx as u64) * 10_000 + counter);
                    let member = self.accounts[a_idx].members[0].clone();
                    let sends = |key: &str| {
                        let mut p = json!({"channel_id": meta.channel_id, "authors": [member], "text": "probe", "entities": [], "attachments": []});
                        p[key] = json!(mid);
                        p
                    };
                    let (op_kind, entity, payload) = match kind {
                        "message.edit" => (kind, Some(mid.as_str()), json!({"text": "probe", "entities": []})),
                        "message.delete" | "message.restore" | "message.pin" => (kind, Some(mid.as_str()), json!({})),
                        "read.mark" => (
                            kind,
                            Some(mid.as_str()),
                            json!({"channel_id": meta.channel_id, "message_id": mid, "reader_member_id": ""}),
                        ),
                        "reply" => ("message.send", Some(fresh.as_str()), sends("reply_to")),
                        "forward" => ("message.forward", Some(fresh.as_str()), sends("forward_of_id")),
                        "thread" => (
                            "channel.create",
                            Some(fresh.as_str()),
                            json!({"space_id": meta.scope.strip_prefix("space:").unwrap_or_default(), "kind": "thread", "name": "probe", "parent_message_id": mid}),
                        ),
                        _ => (
                            kind,
                            None,
                            json!({"target_type": "message", "target_id": mid, "emoji": "👍", "member_id": member}),
                        ),
                    };
                    let probe =
                        make_op(op_id, op_kind, &meta.scope, entity, now, (counter % 60_000) as u16, 77, payload);
                    let ref_ans = judge_write(&w, &subj, &probe, Mode::Live, now);
                    let s = self.session(&acct, &dev, now);
                    let srv_ack = db_op(&self.env, |conn| {
                        with_savepoint(conn, "probe_sp", || {
                            planted_ack(conn, &probe, ingest::accept(conn, &s, probe.clone(), now, false).unwrap().0)
                        })
                    });
                    self.compare_answers(&w, &subj, &probe, &srv_ack, &ref_ans, "probe", Mode::Live, step_idx)?;
                }
            }

            for cid in touched_chs {
                let Some((_, scope)) = self.channels.iter().find(|(c, _)| c == cid) else { continue };
                counter += 1;
                let op_id = det_id(121, (step_idx as u64) * 10_000 + counter);
                let probe = make_op(
                    op_id,
                    "message.send",
                    scope,
                    Some(&det_id(122, counter)),
                    now,
                    (counter % 60_000) as u16,
                    77,
                    json!({"channel_id": cid, "authors": [self.accounts[a_idx].members[0]], "text": "probe", "entities": [], "attachments": []}),
                );
                let ref_ans = judge_write(&w, &subj, &probe, Mode::Live, now);
                let s = self.session(&acct, &dev, now);
                let srv_ack = db_op(&self.env, |conn| {
                    with_savepoint(conn, "probe_send_sp", || {
                        planted_ack(conn, &probe, ingest::accept(conn, &s, probe.clone(), now, false).unwrap().0)
                    })
                });
                self.compare_answers(&w, &subj, &probe, &srv_ack, &ref_ans, "send probe", Mode::Live, step_idx)?;
            }
        }
        Ok(())
    }

    /// Tier A.4: hidden equals unknown (`ACCESS.md` §2.3, §6.1). Every fourth step, for every
    /// standing (the shared space's owner, its present member, a guest or outsider, a stranger) and
    /// every hold-eligible kind, two ops that differ only in their target id - a message the account
    /// may not see (hidden, or another account's erased message) and an id nobody has seen - must
    /// get the same answer: code, text and retry. The channel half is the same pair with a
    /// channel-only `read.*` naming a channel (review r5 Kimi high 1): an existing channel the
    /// account may not see and a fresh channel id. The one listed exception is §6.3's pre-1b pass
    /// for a reply/forward naming an unarrived message (D-446), checked exactly. The three accepted
    /// oracles (create-only collisions, first scope) never arise: every created id here is fresh.
    fn check_hidden_unknown_oracle(&mut self, step_idx: usize) -> Result<(), TestCaseError> {
        const KINDS: [&str; 21] = [
            "message.edit",
            "message.delete",
            "message.restore",
            "message.pin",
            "message.unpin",
            "message.poll_close",
            "reaction.add",
            "reaction.remove",
            "handover.ack",
            "checklist.set",
            "channel.create",
            "reply",
            "forward",
            "poll.vote",
            "poll.nudge",
            "read.mark",
            "read.set",
            // the same, sent in a space the actor owns while the target lies elsewhere
            "read.mark@own",
            "read.set@own",
            // channel-only `read.*` in a space the actor owns, naming a channel instead of a message
            "read.mark@ownch",
            "read.set@ownch",
        ];
        let w = self.world_snapshot();
        let now = self.now;
        let shared_scope = format!("space:{}", self.sp_shared);
        let open_ch =
            self.channels.iter().find(|(_, sc)| sc == &shared_scope).map(|(c, _)| c.clone()).unwrap_or_default();
        let mut n = 0u64;
        for actor in 0..self.accounts.len() {
            let subj = self.owner_subject(actor);
            let acct = self.accounts[actor].id.clone();
            let dev = self.accounts[actor].devices[0].0.clone();
            let mem = self.accounts[actor].members.first().cloned().unwrap_or_default();
            let hidden: Vec<&MsgMeta> = self
                .messages
                .iter()
                .filter(|m| {
                    m.author != acct && !can(&w, &subj, Action::Exist, &Object::Message(m.id.clone()), now).is_allowed()
                })
                .collect();
            if hidden.is_empty() {
                continue;
            }
            let hm = hidden[(step_idx / 4 + actor) % hidden.len()];
            let space_of_hm = hm.scope.strip_prefix("space:").unwrap_or_default().to_string();
            let own_room = self
                .owned_rooms
                .iter()
                .find(|(owner, sc, _)| *owner == actor && sc != &hm.scope)
                .map(|(_, sc, ch)| (sc.clone(), ch.clone()));
            // the channel half (review r5 Kimi high 1): an existing channel this actor may not see —
            // another account's private room, or a space it never joined. `self.channels` first, so
            // a member of the shared space sees a channel-denied one if the seed has it.
            let hidden_ch = self
                .channels
                .iter()
                .map(|(c, _)| c)
                .chain(self.owned_rooms.iter().map(|(_, _, c)| c))
                .find(|c| !can(&w, &subj, Action::Exist, &Object::Channel((*c).clone()), now).is_allowed())
                .cloned();
            for kind in KINDS {
                n += 1;
                if (kind.ends_with("@own") || kind.ends_with("@ownch")) && own_room.is_none() {
                    continue;
                }
                let channel_probe = kind.ends_with("@ownch");
                if channel_probe && hidden_ch.is_none() {
                    continue;
                }
                let unknown = det_id(200, (step_idx as u64) * 1_000 + n);
                // the unknown half of the channel pair is a fresh channel id, not a message id
                let unknown_ch = det_id(201, (step_idx as u64) * 1_000 + n);
                let build = |target: &str, tag: u64| -> Op {
                    let fresh = det_id(202, ((step_idx as u64) * 1_000 + n) * 2 + tag);
                    let (op_kind, scope, entity, payload) = match kind {
                        "message.edit" => (
                            kind,
                            hm.scope.clone(),
                            Some(target.to_string()),
                            json!({"text": "oracle", "entities": []}),
                        ),
                        "message.delete" | "message.restore" | "message.pin" | "message.unpin" => {
                            (kind, hm.scope.clone(), Some(target.to_string()), json!({}))
                        }
                        "message.poll_close" => {
                            (kind, hm.scope.clone(), Some(target.to_string()), json!({"channel_id": hm.channel_id}))
                        }
                        "reaction.add" | "reaction.remove" => (
                            kind,
                            hm.scope.clone(),
                            None,
                            json!({"target_type": "message", "target_id": target, "emoji": "🔥", "member_id": mem}),
                        ),
                        "handover.ack" => (
                            kind,
                            hm.scope.clone(),
                            Some(target.to_string()),
                            json!({"message_id": target, "member_id": mem}),
                        ),
                        "checklist.set" => (
                            kind,
                            hm.scope.clone(),
                            Some(target.to_string()),
                            json!({"message_id": target, "member_id": mem, "item_id": "a", "done": true}),
                        ),
                        "channel.create" => (
                            kind,
                            hm.scope.clone(),
                            Some(fresh),
                            json!({"space_id": space_of_hm, "kind": "thread", "name": "oracle", "parent_message_id": target}),
                        ),
                        "reply" | "forward" => {
                            let (key, op_kind) = if kind == "reply" {
                                ("reply_to", "message.send")
                            } else {
                                ("forward_of_id", "message.forward")
                            };
                            let mut p = json!({"channel_id": open_ch, "authors": [mem], "text": "oracle", "entities": [], "attachments": []});
                            p[key] = json!(target);
                            (op_kind, shared_scope.clone(), Some(fresh), p)
                        }
                        "read.mark" | "read.set" => (
                            kind,
                            hm.scope.clone(),
                            Some(target.to_string()),
                            json!({"channel_id": hm.channel_id, "message_id": target, "reader_member_id": ""}),
                        ),
                        "read.mark@own" | "read.set@own" => {
                            // a fresh entity: the target's id as the `read_state` entity in
                            // another scope would hit §6.1's accepted first-scope oracle instead
                            let (own_scope, own_ch) = own_room.clone().unwrap_or_default();
                            (
                                kind.trim_end_matches("@own"),
                                own_scope,
                                Some(fresh),
                                json!({"channel_id": own_ch, "message_id": target, "reader_member_id": ""}),
                            )
                        }
                        "read.mark@ownch" | "read.set@ownch" => {
                            // channel-only (`no message_id`), sent in a space the actor owns, with
                            // `target` as the channel: hidden and unknown must answer alike
                            let (own_scope, _) = own_room.clone().unwrap_or_default();
                            (
                                kind.trim_end_matches("@ownch"),
                                own_scope,
                                Some(fresh),
                                json!({"channel_id": target, "reader_member_id": ""}),
                            )
                        }
                        "poll.vote" => (
                            kind,
                            format!("account:{acct}"),
                            Some(target.to_string()),
                            json!({"member_id": mem, "choices": ["a"]}),
                        ),
                        _ => (
                            kind,
                            format!("account:{acct}"),
                            Some(target.to_string()),
                            json!({"member_ids": [mem], "by_member_id": mem}),
                        ),
                    };
                    let id = det_id(210 + tag as u16, (step_idx as u64) * 1_000 + n);
                    make_op(id, op_kind, &scope, entity.as_deref(), now, (n % 60_000) as u16, 9, payload)
                };
                let (t_h, t_u) = if channel_probe {
                    (hidden_ch.as_deref().unwrap_or_default(), unknown_ch.as_str())
                } else {
                    (hm.id.as_str(), unknown.as_str())
                };
                let op_h = build(t_h, 0);
                let op_u = build(t_u, 1);
                let s = self.session(&acct, &dev, now);
                let (ack_h, ack_u) = db_op(&self.env, |conn| {
                    let h = with_savepoint(conn, "oracle_h", || {
                        planted_ack(conn, &op_h, ingest::accept(conn, &s, op_h.clone(), now, false).unwrap().0)
                    });
                    let u = with_savepoint(conn, "oracle_u", || {
                        planted_ack(conn, &op_u, ingest::accept(conn, &s, op_u.clone(), now, false).unwrap().0)
                    });
                    (h, u)
                });
                // each of the pair is also an A.3 probe: the server's answer equals the reference's,
                // or a listed entry's exact condition explains the difference (`compare_answers`)
                let mut ref_sigs = Vec::with_capacity(2);
                for (op, ack) in [(&op_h, &ack_h), (&op_u, &ack_u)] {
                    let ref_ans = judge_write(&w, &self.device_subject(actor, 0), op, Mode::Live, now);
                    self.compare_answers(
                        &w,
                        &self.device_subject(actor, 0),
                        op,
                        ack,
                        &ref_ans,
                        "oracle probe",
                        Mode::Live,
                        step_idx,
                    )?;
                    ref_sigs.push(ref_sig(&ref_ans));
                }
                // the shared-split control: the same wrong answer on the server and the reference
                // for the hidden half, which only the pair rule below can see
                let planted_split = match plant() {
                    Plant::SharedSplit => true,
                    // review r8 medium 1: the pair that was skipped before round 9
                    Plant::SharedSplitPostTarget => matches!(base_kind(kind), "post.react" | "post.unreact"),
                    _ => false,
                };
                let (sig_h, ref_h) = if planted_split {
                    let planted: Sig = ("forbidden".into(), "planted shared split".into(), false, None);
                    (planted.clone(), planted)
                } else {
                    (ack_sig(&ack_h), ref_sigs[0].clone())
                };
                let sig_u = ack_sig(&ack_u);
                if sig_h == sig_u {
                    continue;
                }
                // Review r7 medium 1: the server's hidden answer must equal its unknown one on its
                // OWN, not only where the reference happens to agree. A split is a leak unless the
                // slot is one of the named accepted splits AND the two listed entries explain each
                // half by itself (1a review r3: no pair-level exception of its own).
                let field = if kind == "reply" {
                    "reply_to"
                } else if kind == "forward" {
                    "forward_of_id"
                } else {
                    "entity"
                };
                let explained = |op: &Op, srv: &Sig, rf: &Sig| -> Option<&'static str> {
                    if *srv == *rf {
                        Some("equal")
                    } else {
                        classify_answer_drift(&w, &self.device_subject(actor, 0), op, srv, rf, now, Mode::Live)
                    }
                };
                let accepted = a4_split_accepted(
                    kind,
                    field,
                    explained(&op_h, &sig_h, &ref_h),
                    explained(&op_u, &sig_u, &ref_sigs[1]),
                );
                if !accepted {
                    let detail = format!(
                        "hidden != unknown acct={acct} kind={kind} hidden={} ({}): hidden={sig_h:?} unknown={sig_u:?} reference hidden={:?} unknown={:?}",
                        hm.id, hm.scope, ref_sigs[0], ref_sigs[1]
                    );
                    return Err(TestCaseError::fail(format!(
                        "ORACLE LEAK seed={} step={step_idx}: {detail}\nhidden op={op_h:?}",
                        self.seed
                    )));
                }
            }
        }
        Ok(())
    }

    /// Tier A.4, derived from the catalogue (round 7). For every kind that names another object —
    /// the field list per kind is `named_targets`, the reference's own target construction, so a
    /// hand list cannot fall behind — and for each author role the world offers (owner of the op's
    /// space, present member, outsider), two ops that differ only in that one named id (an existing
    /// object the author cannot see, a fresh never-seen id, fresh entity ids otherwise) must get
    /// the same answer, and each must equal the reference's. A quarter of the kinds runs per pass
    /// (the pass runs every fourth step), so every kind runs within four passes.
    fn check_named_target_oracle(&mut self, step_idx: usize) -> Result<(), TestCaseError> {
        let w = self.world_snapshot();
        let now = self.now;
        let pass = step_idx / 4;
        let mut failures: Vec<String> = Vec::new();
        let mut n = 0u64;
        for (i, kind) in PROBE_KINDS.iter().enumerate() {
            if i % 4 != pass % 4 {
                continue;
            }
            for actor in 0..self.accounts.len() {
                let acct = self.accounts[actor].id.clone();
                let dev = self.accounts[actor].devices[0].0.clone();
                for shape in self.probe_shapes(actor, kind) {
                    let template = self.probe_variant(actor, kind, &shape, "", "", 0, step_idx as u64);
                    let slots = named_targets(&template);
                    if slots.is_empty() {
                        failures.push(format!("probe template {kind} names no object"));
                        continue;
                    }
                    for slot in slots {
                        if !probe_slot(kind, slot.field) {
                            continue;
                        }
                        let key = (kind.to_string(), shape.role, slot.field.to_string());
                        self.a4_expected.insert(key.clone());
                        // Reference and poll slots are judged with `Fetch`, a direct target with
                        // `Exist` (the same action their own gate asks, ACCESS.md §2.9).
                        let reference = matches!(slot.field, "reply_to" | "forward_of_id")
                            || matches!(slot.object, NamedObject::Poll);
                        let Some((hidden, unknown, home)) =
                            self.probe_ids(&w, actor, slot.object, shape.role, step_idx as u64, reference)
                        else {
                            // no hidden object of this kind for this role yet: the pair is recorded
                            // as expected and tier B fails if it never ran in the whole case
                            continue;
                        };
                        n += 1;
                        // A kind whose own entity is the target must be judged in that target's
                        // space (the author is then an outsider there); payload-named kinds keep
                        // the role's own space.
                        let scope = if probe_home_scope(kind) && !home.is_empty() { home } else { shape.scope.clone() };
                        let op_h =
                            self.probe_variant(actor, kind, &shape, slot.field, &hidden, 1, step_idx as u64 * 16 + n);
                        let op_u =
                            self.probe_variant(actor, kind, &shape, slot.field, &unknown, 2, step_idx as u64 * 16 + n);
                        let op_h = Op { scope: scope.clone(), ..op_h };
                        let op_u = Op { scope, ..op_u };
                        let s = self.session(&acct, &dev, now);
                        let (ack_h, ack_u) = db_op(&self.env, |conn| {
                            let h = with_savepoint(conn, "named_h", || {
                                planted_ack(conn, &op_h, ingest::accept(conn, &s, op_h.clone(), now, false).unwrap().0)
                            });
                            let u = with_savepoint(conn, "named_u", || {
                                planted_ack(conn, &op_u, ingest::accept(conn, &s, op_u.clone(), now, false).unwrap().0)
                            });
                            (h, u)
                        });
                        self.a4_ran.insert(key);
                        let before = failures.len();
                        let mut ref_sigs = Vec::with_capacity(2);
                        for (label, op, ack) in [("hidden", &op_h, &ack_h), ("unknown", &op_u, &ack_u)] {
                            let subj = self.device_subject(actor, 0);
                            let ref_ans = judge_write(&w, &subj, op, Mode::Live, now);
                            ref_sigs.push(ref_sig(&ref_ans));
                            if let Err(e) = self.compare_answers(
                                &w,
                                &subj,
                                op,
                                ack,
                                &ref_ans,
                                "named-target probe",
                                Mode::Live,
                                step_idx,
                            ) {
                                failures.push(format!(
                                    "kind={kind} role={:?} field={} acct={acct} half={label} does not equal the reference: {e:?}",
                                    shape.role, slot.field
                                ));
                            }
                        }
                        // Review r7 medium 1: the pair rule is the server's own — its hidden answer
                        // equals its unknown one, with the reference not consulted. Only a named
                        // accepted split may differ, and then the two listed entries must explain
                        // each half by itself (D-446, §6.1).
                        let subj = self.device_subject(actor, 0);
                        let explained = |op: &Op, srv: &Sig, rf: &Sig| -> Option<&'static str> {
                            if *srv == *rf {
                                Some("equal")
                            } else {
                                classify_answer_drift(&w, &subj, op, srv, rf, now, Mode::Live)
                            }
                        };
                        let (sig_h, sig_u) = (ack_sig(&ack_h), ack_sig(&ack_u));
                        // Review r8 medium 1: the same shared split planted on
                        // `post.react`/`post.unreact` `target_id` — the post being reacted to, a
                        // G2–G4 target that was wrongly skipped before round 9. Both
                        // implementations answer the planted value, so the pair rule is the only
                        // check that can see it.
                        let (sig_h, ref_h, sig_u) = if matches!(plant(), Plant::SharedSplitPostTarget)
                            && matches!(base_kind(kind), "post.react" | "post.unreact")
                        {
                            let planted: Sig = ("forbidden".into(), "planted shared split".into(), false, None);
                            (planted.clone(), planted, sig_u)
                        } else {
                            (sig_h, ref_sigs[0].clone(), sig_u)
                        };
                        if failures.len() == before && sig_h != sig_u {
                            let accepted = a4_split_accepted(
                                kind,
                                slot.field,
                                explained(&op_h, &sig_h, &ref_h),
                                explained(&op_u, &sig_u, &ref_sigs[1]),
                            );
                            if !accepted {
                                failures.push(format!(
                                    "ORACLE LEAK kind={kind} role={:?} field={} acct={acct} scope={} hidden={hidden}: hidden={sig_h:?} unknown={sig_u:?} reference={:?}\nhidden op={op_h:?}\nunknown op={op_u:?}",
                                    shape.role, slot.field, op_h.scope, ref_sigs[0]
                                ));
                            }
                        }
                    }
                }
            }
        }
        if !failures.is_empty() {
            return Err(TestCaseError::fail(format!(
                "NAMED-TARGET ORACLE seed={} step={step_idx} ({} failing halves/pairs):\n{}",
                self.seed,
                failures.len(),
                failures.join("\n")
            )));
        }
        Ok(())
    }

    /// The ops a probe kind is judged in, one per author role the world offers for it (round 7):
    /// `Owner` = a space the author owns, `Member` = the shared space it is present in, `Outsider` =
    /// the target's own space (the author is not in it). Account-scoped kinds have no op's space.
    fn probe_shapes(&self, actor: usize, kind: &str) -> Vec<ProbeShape> {
        let base = base_kind(kind);
        let mem = self.accounts[actor].members.first().cloned().unwrap_or_default();
        let own = self.owned_rooms.iter().find(|(o, _, _)| *o == actor).cloned();
        let shared = format!("space:{}", self.sp_shared);
        let shared_ch = self.channels.iter().find(|(_, sc)| *sc == shared).map(|(c, _)| c.clone()).unwrap_or_default();
        let acct_scope = format!("account:{}", self.accounts[actor].id);
        let owned = own.as_ref().map(|(_, sc, ch)| (sc.clone(), ch.clone()));
        let room = owned.clone().unwrap_or_else(|| (shared.clone(), shared_ch.clone()));
        let fresh = |tag: u16, salt: u64| det_id(tag, salt);
        let mut out = Vec::new();
        let subject = |out: &mut Vec<ProbeShape>, role: ProbeRole, entity: Option<String>, payload: Value| {
            out.push(ProbeShape { role, scope: String::new(), entity, payload });
        };
        match base {
            "message.send" | "message.forward" => {
                // The member role exists only for the shared space's present members (Alpha and
                // Bravo seed the space; a guest can be let into a channel, not into the space).
                let mut roles = vec![(ProbeRole::Owner, room.clone())];
                if actor <= 1 {
                    roles.push((ProbeRole::Member, (shared.clone(), shared_ch.clone())));
                }
                for (role, (scope, ch)) in roles {
                    out.push(ProbeShape {
                        role,
                        scope,
                        entity: Some(fresh(222, role as u64)),
                        payload: json!({"channel_id": ch, "authors": [mem], "text": "probe", "entities": [],
                                        "attachments": [], "reply_to": fresh(223, 1), "forward_of_id": fresh(223, 2)}),
                    });
                }
            }
            "message.edit" => {
                subject(&mut out, ProbeRole::Outsider, Some(fresh(224, 1)), json!({"text": "probe", "entities": []}))
            }
            "message.delete" | "message.restore" | "message.pin" | "message.unpin" => {
                subject(&mut out, ProbeRole::Outsider, Some(fresh(224, 2)), json!({}))
            }
            "message.poll_close" => {
                subject(&mut out, ProbeRole::Outsider, Some(fresh(224, 3)), json!({"channel_id": room.1}))
            }
            "handover.ack" => subject(
                &mut out,
                ProbeRole::Outsider,
                Some(fresh(224, 4)),
                json!({"message_id": fresh(224, 4), "member_id": mem}),
            ),
            "checklist.set" => subject(
                &mut out,
                ProbeRole::Outsider,
                Some(fresh(224, 5)),
                json!({"message_id": fresh(224, 5), "member_id": mem, "item_id": "a", "done": true}),
            ),
            "reaction.add" | "reaction.remove" => {
                if kind.ends_with("@post") {
                    out.push(ProbeShape {
                        role: ProbeRole::Owner,
                        scope: room.0.clone(),
                        entity: None,
                        payload: json!({"target_type": "post", "target_id": fresh(225, 1), "emoji": "🔥",
                                        "member_id": mem}),
                    });
                } else {
                    subject(
                        &mut out,
                        ProbeRole::Outsider,
                        None,
                        json!({"target_type": "message", "target_id": fresh(225, 2), "emoji": "🔥",
                               "member_id": mem}),
                    )
                }
            }
            "poll.vote" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: acct_scope.clone(),
                entity: Some(fresh(226, 1)),
                payload: json!({"member_id": mem, "choices": ["o1"]}),
            }),
            "poll.nudge" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: acct_scope.clone(),
                entity: Some(fresh(226, 2)),
                payload: json!({"member_ids": [mem], "by_member_id": mem}),
            }),
            "channel.create" => {
                let mut roles = vec![(ProbeRole::Owner, room.clone())];
                if actor <= 1 {
                    roles.push((ProbeRole::Member, (shared.clone(), shared_ch.clone())));
                }
                for (role, (scope, _)) in roles {
                    out.push(ProbeShape {
                        role,
                        scope: scope.clone(),
                        entity: Some(fresh(227, role as u64)),
                        payload: json!({"space_id": scope.strip_prefix("space:").unwrap_or_default(), "kind": "thread",
                                        "name": "probe", "parent_message_id": fresh(227, 3)}),
                    });
                }
            }
            "channel.set" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: room.0.clone(),
                entity: Some(fresh(228, 1)),
                payload: json!({"name": "probe"}),
            }),
            "channel.archive" | "channel.unarchive" | "channel.delete" | "channel.restore" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: room.0.clone(),
                entity: Some(fresh(228, 2)),
                payload: json!({}),
            }),
            "channel.set_permission" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: room.0.clone(),
                entity: Some(fresh(228, 3)),
                payload: json!({"target_type": "role", "target_id": "member", "allow": [], "deny": []}),
            }),
            "read.mark" | "read.set" => {
                let channel_only = kind.ends_with("@ownch");
                out.push(ProbeShape {
                    role: ProbeRole::Owner,
                    scope: room.0.clone(),
                    entity: Some(fresh(229, 1)),
                    payload: if channel_only {
                        json!({"channel_id": room.1, "reader_member_id": ""})
                    } else {
                        json!({"channel_id": room.1, "message_id": fresh(229, 2), "reader_member_id": ""})
                    },
                });
            }
            "post.create" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: acct_scope.clone(),
                entity: Some(fresh(230, 1)),
                payload: json!({"kind": "note", "authors": [mem], "text": "probe", "entities": [],
                                "reply_to": fresh(230, 2), "repost_of": fresh(230, 3),
                                "quote": {"post_id": fresh(230, 4)}}),
            }),
            "post.edit" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: acct_scope.clone(),
                entity: Some(fresh(231, 1)),
                payload: json!({"text": "probe", "entities": []}),
            }),
            "post.delete" | "post.restore" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: acct_scope.clone(),
                entity: Some(fresh(231, 2)),
                payload: json!({}),
            }),
            "post.set_visibility" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: acct_scope.clone(),
                entity: Some(fresh(231, 3)),
                payload: json!({"visibility": "private"}),
            }),
            "post.react" | "post.unreact" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: acct_scope.clone(),
                entity: Some(fresh(232, 1)),
                payload: json!({"target_type": "post", "target_id": fresh(232, 2), "member_id": mem, "emoji": "🔥"}),
            }),
            "post.poll_close" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: acct_scope.clone(),
                entity: Some(fresh(233, 1)),
                payload: json!({}),
            }),
            "highlight.add" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: acct_scope.clone(),
                entity: Some(fresh(234, 1)),
                payload: json!({"profile_member_id": mem, "post_id": fresh(234, 2)}),
            }),
            "group.add_member" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: acct_scope.clone(),
                entity: Some(fresh(235, 1)),
                payload: json!({"member_id": fresh(235, 2)}),
            }),
            "relationship.set" => out.push(ProbeShape {
                role: ProbeRole::Owner,
                scope: acct_scope.clone(),
                entity: Some(fresh(236, 1)),
                payload: json!({"from_member_id": mem, "to_kind": "member", "to_id": fresh(236, 2),
                                "type_id": fresh(236, 3)}),
            }),
            _ => {}
        }
        out
    }

    /// The pair's ids (round 7): an existing object the author may not see, and a fresh id, plus
    /// the hidden object's home scope for kinds whose entity *is* the target. The "may not see" is
    /// asked with the action the write's own target check uses (`ACCESS.md` §2.9): `Fetch` for a
    /// reference or a poll target (a message the author cannot read), `Exist` for a direct target (a
    /// message the author cannot even name). Asking the wrong one paired an aside — hidden to
    /// `Fetch`, visible to `Exist` — with a fresh id and reported a split both implementations
    /// share (round 8). `None` when the world has no such object for this role.
    fn probe_ids(
        &self,
        w: &World,
        actor: usize,
        object: NamedObject,
        role: ProbeRole,
        salt: u64,
        reference: bool,
    ) -> Option<(String, String, String)> {
        let acct = self.accounts[actor].id.clone();
        let shared = format!("space:{}", self.sp_shared);
        let fresh = det_id(240 + object as u16, salt);
        let action = if reference { Action::Fetch } else { Action::Exist };
        let visible = |o: &Object| can(w, &self.owner_subject(actor), action, o, self.now).is_allowed();
        let pick = |items: Vec<(String, String, String)>| items.into_iter().next();
        match object {
            NamedObject::Message => {
                let rows: Vec<(String, String, String)> = self
                    .messages
                    .iter()
                    .filter(|m| m.author != acct)
                    .filter(|m| role != ProbeRole::Member || m.scope == shared)
                    .filter(|m| !visible(&Object::Message(m.id.clone())))
                    .map(|m| (m.id.clone(), m.scope.clone()))
                    .map(|(id, sc)| (id, sc.clone(), sc))
                    .collect();
                pick(rows).map(|(id, sc, _)| (id, fresh, sc))
            }
            NamedObject::Channel => {
                let rows: Vec<(String, String)> = self
                    .channels
                    .iter()
                    .filter(|(_, sc)| role != ProbeRole::Member || *sc == shared)
                    .filter(|(c, _)| !visible(&Object::Channel(c.clone())))
                    .cloned()
                    .collect();
                let picked: Option<(String, String, String)> =
                    pick(rows.into_iter().map(|(c, sc)| (c, sc.clone(), sc)).collect());
                picked.map(|(id, sc, _)| (id, fresh, sc))
            }
            NamedObject::Post | NamedObject::Poll => {
                let rows: Vec<String> = self
                    .posts
                    .iter()
                    .filter(|p| p.author != acct && (object != NamedObject::Poll || p.has_poll))
                    .filter(|p| !visible(&Object::Post(p.id.clone())))
                    .map(|p| p.id.clone())
                    .collect();
                let picked: Option<(String, String, String)> =
                    pick(rows.into_iter().map(|id| (id, String::new(), String::new())).collect());
                picked.map(|(id, _, _)| (id, fresh, String::new()))
            }
            NamedObject::Member => self
                .accounts
                .iter()
                .filter(|a| a.id != acct)
                .flat_map(|a| a.members.first().cloned())
                .next()
                .map(|m| (m, fresh, String::new())),
            NamedObject::Space => {
                // The shared space is Alpha's, so it is hidden from every other account; Alpha's
                // hidden space is another account's internal room.
                let hidden = if actor == 0 {
                    self.owned_rooms
                        .iter()
                        .find(|(o, _, _)| *o != actor)
                        .map(|(_, sc, _)| sc.strip_prefix("space:").unwrap_or_default().to_string())
                } else {
                    Some(self.sp_shared.clone())
                };
                hidden.filter(|id| !id.is_empty()).map(|id| (id, fresh, String::new()))
            }
            NamedObject::Highlight => None,
            // first scope (D-119): an attachment, an account id or an own row is never a G2–G4
            // target, and every slot that names one is skipped in `PROBE_SKIPPED`
            NamedObject::Attachment | NamedObject::Account | NamedObject::OwnRow => None,
        }
    }

    /// One op of a probe kind with `field` set to `id` (the op's entity when `field` is
    /// `"entity"`), a fresh op id and — for a creating kind — a fresh entity id per half.
    #[allow(clippy::too_many_arguments)]
    fn probe_variant(
        &self,
        actor: usize,
        kind: &str,
        shape: &ProbeShape,
        field: &str,
        id: &str,
        half: u16,
        salt: u64,
    ) -> Op {
        let base = base_kind(kind);
        let mut payload = shape.payload.clone();
        // The template carries every named field so `named_targets` reports them; a submitted
        // variant keeps only the one being probed, so a benign dummy reference cannot refuse the
        // op for a reason of its own.
        for key in ["reply_to", "forward_of_id", "repost_of"] {
            if field != key {
                payload.as_object_mut().map(|o| o.remove(key));
            }
        }
        if field != "quote.post_id" {
            payload.as_object_mut().map(|o| o.remove("quote"));
        }
        if !field.is_empty() && field != "entity" {
            set_payload_field(&mut payload, field, id);
        }
        let entity = if field == "entity" {
            id.to_string()
        } else {
            match &shape.entity {
                Some(e) => e.clone(),
                None => det_id(241, salt),
            }
        };
        // A handover or a checklist op repeats its message in `message_id`, which must be the
        // entity the projector keys on (D-132).
        if matches!(base, "handover.ack" | "checklist.set") {
            payload["message_id"] = json!(entity);
        }
        make_op(
            det_id(242, salt * 4 + half as u64),
            base,
            &shape.scope,
            Some(&entity),
            self.now + half as i64,
            (salt % 60_000) as u16,
            3 + actor as u32,
            payload,
        )
    }

    /// Tier A.2 `receive` for erased ids, every step: each op that names an erased message (its
    /// tombstone, a delete, a reaction), for every account, syncs exactly when the reference's
    /// `receives` says (D-463: to whoever could read what the purge kept). Only the op author's own
    /// D-453 retention is a listed difference.
    fn check_erased_target_receives(&mut self, step_idx: usize) -> Result<(), TestCaseError> {
        let w = self.world_snapshot();
        if w.erased.is_empty() {
            return Ok(());
        }
        let ops: Vec<String> = self
            .reflog
            .ops
            .iter()
            .filter(|o| subject_id(o).is_some_and(|id| w.erased.contains_key(&id)))
            .map(|o| o.id.clone())
            .collect();
        db_op(&self.env, |c| -> Result<(), TestCaseError> {
            for oid in &ops {
                let Ok(Some(srv_op)) = oplog::by_id(c, oid) else { continue };
                for a in &self.accounts {
                    let acct = a.id.as_str();
                    let srv_vis = server_receives(c, &w, acct, &srv_op);
                    let ref_vis = receives(&w, acct, &srv_op, self.now);
                    if srv_vis == ref_vis {
                        continue;
                    }
                    let drift_id = if srv_vis && !ref_vis && d453_explains(&w, acct, &srv_op, self.now) {
                        "d453_own_message_visible"
                    } else if receives(&with_legacy_history_floor(&w, acct), acct, &srv_op, self.now) == srv_vis {
                        "d454_guest_or_history_drift"
                    } else {
                        "op_visible_to_drift"
                    };
                    handle_drift(
                        drift_id,
                        "differential",
                        &format!(
                            "erased-target op_visible_to acct={acct} kind={} op={} srv={srv_vis} ref={ref_vis}",
                            srv_op.kind, srv_op.id
                        ),
                        Some(&srv_op),
                        None,
                        self.seed,
                        step_idx,
                    )?;
                }
            }
            Ok(())
        })
    }

    /// Whether `recipient`'s notifications for `src` are compared as a set (A.5 ii): a message in a
    /// root channel every account rings for, someone else's, and wants no step changed.
    fn forced_for(&self, recipient: &str, src: &Op) -> bool {
        matches!(src.kind.as_str(), "message.send" | "message.forward")
            && src.account_id.as_deref() != Some(recipient)
            && !self.wants_touched.contains(recipient)
            && src.payload.get("channel_id").and_then(Value::as_str).is_some_and(|c| self.rung.contains(c))
    }

    /// A.5 (ii) at enqueue: for a message accepted live at this step, the recipients queued equal,
    /// in both directions, the forced recipients the reference would notify now, with the
    /// access-bearing payload fields (title, text, `reply_as`) equal (1a review r3 high 5).
    fn check_enqueue_sets(&mut self, w: &World, step_idx: usize) -> Result<(), TestCaseError> {
        let now = self.now;
        let fresh: Vec<Op> = self
            .reflog
            .ops
            .iter()
            .filter(|o| matches!(o.kind.as_str(), "message.send" | "message.forward"))
            .filter(|o| self.reflog.op_meta.get(&o.id).is_some_and(|m| m.received_at == now))
            .cloned()
            .collect();
        for op in fresh {
            let rows: Vec<(String, String)> = db_op(&self.env, |conn| {
                let mut st = conn
                    .prepare(
                        "SELECT recipient_account_id, payload FROM notification
                         WHERE source_op_id = ?1 AND cancelled_at IS NULL",
                    )
                    .unwrap();
                st.query_map([&op.id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap()
            });
            for a in self.accounts.iter().map(|a| a.id.clone()).collect::<Vec<_>>() {
                if !self.forced_for(&a, &op) {
                    continue;
                }
                let expected = notify_payload(w, &a, &op, now);
                let queued: Vec<&String> = rows.iter().filter(|(r, _)| *r == a).map(|(_, p)| p).collect();
                let why = match (&expected, queued.is_empty()) {
                    (Some(_), true) => Some("the reference notifies it, nothing was queued".to_string()),
                    (None, false) => Some("queued where the reference does not notify".to_string()),
                    (Some(exp), false) => queued
                        .iter()
                        .filter_map(|p| serde_json::from_str::<Value>(p).ok())
                        .find_map(|v| payload_differs(&v, exp).map(|d| format!("{d}: server={v}"))),
                    (None, true) => None,
                };
                if let Some(why) = why {
                    handle_drift(
                        "notify_enqueue_set_mismatch",
                        "differential",
                        &format!("message {} for {a} at {now}: {why}; ref={expected:?}", op.id),
                        Some(&op),
                        None,
                        self.seed,
                        step_idx,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn check_notifications(&mut self, step_idx: usize, live_send: bool) -> Result<(), TestCaseError> {
        let w = self.world_snapshot();
        // a restore replay or a hostile op does not ring (and the reference's payload does not
        // know replays): the set equality judges the live sends of `SendMessage` steps
        if live_send {
            self.check_enqueue_sets(&w, step_idx)?;
        }
        let rows = db_op(&self.env, |conn| {
            let mut st = conn
                .prepare(
                    "SELECT id, recipient_account_id, source_op_id, due_at
                     FROM notification WHERE cancelled_at IS NULL AND delivered_at IS NULL",
                )
                .unwrap();
            st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
        });
        for (nid, recipient, src, due_at) in rows {
            if !self.checked_notifs.insert(nid.clone()) {
                continue;
            }
            let Some(oid) = src else { continue };
            let Some(op) = self.reflog.ops.iter().find(|o| o.id == oid) else { continue };
            // A.5 (ii): a row queued while its recipient's wants were forced is tracked until it
            // is delivered or cancelled, so a later wants change cannot drop it from the set
            // comparison (review r4 high 5)
            if self.forced_for(&recipient, op) {
                self.tracked_notifs.insert(nid.clone(), (recipient.clone(), oid.clone()));
            }
            // §6.1 A.5: the queue is judged at enqueue time, this step's clock, not at its due time
            let _ = due_at;
            let eval_at = self.now;
            let is_admin = w.accounts.get(&recipient).is_some_and(|a| a.is_admin);
            let notify_denied = op.entity_id.as_deref().is_some_and(|mid| {
                matches!(op.kind.as_str(), "message.send" | "message.forward")
                    && !can(
                        &w,
                        &Subject::owner(&recipient, is_admin),
                        Action::Notify,
                        &Object::Message(mid.into()),
                        eval_at,
                    )
                    .is_allowed()
            });
            if !receives(&w, &recipient, op, eval_at) || notify_denied {
                handle_drift(
                    "notify_deliver_vs_receives",
                    "differential",
                    &format!(
                        "newly queued notification for {recipient} op={oid} kind={} not allowed by reference receives()/can(notify)",
                        op.kind
                    ),
                    Some(op),
                    None,
                    self.seed,
                    step_idx,
                )?;
            }
        }
        Ok(())
    }

    fn check_reader_families(&mut self, step_idx: usize) -> Result<(), TestCaseError> {
        let w = self.world_snapshot();
        let a_idx = step_idx % self.accounts.len();
        let acct = &self.accounts[a_idx].id;
        let subj = self.owner_subject(a_idx);
        let p = ServerPrincipal::owner(acct);
        let fam = step_idx % 7;

        match fam {
            0 => {
                // blobs HTTP GET/HEAD vs can_read_blob
                let token = &self.accounts[a_idx].devices[0].1;
                for h in [&self.blob_a, &self.blob_c_unheld] {
                    let ref_ok = can_read_blob(&w, &subj, h, self.now).is_allowed();
                    let g = http_blob_get(&self.env, token, h);
                    let hd = http_blob_head(&self.env, token, h);
                    let srv_ok = g == 200;
                    if srv_ok != ref_ok || (g == 200) != (hd == 200) {
                        handle_drift(
                            "blob_read_drift",
                            "differential",
                            &format!("HTTP /blobs/{h} acct={acct} get={g} head={hd} ref={ref_ok}"),
                            None,
                            None,
                            self.seed,
                            step_idx,
                        )?;
                    }
                }
            }
            1 => {
                // spaces::list + spaces::authors vs reference Space/Member visibility
                db_op(&self.env, |c| -> Result<(), TestCaseError> {
                    let list = spaces::list(c, acct).unwrap();
                    let listed: BTreeSet<String> = list["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|sp| sp.get("id").and_then(Value::as_str).map(str::to_string))
                        .collect();
                    // both ways (review r4 high 7): a space the reference lets it know and the
                    // account holds a scope for (the server's own guest rule, `refresh_guest`, can
                    // be narrower than the reference's) is listed
                    let scoped: BTreeSet<String> = c
                        .prepare("SELECT scope FROM scope_access WHERE account_id = ?1")
                        .unwrap()
                        .query_map([acct], |r| r.get::<_, String>(0))
                        .unwrap()
                        .filter_map(|s| s.ok().and_then(|s| s.strip_prefix("space:").map(str::to_string)))
                        .collect();
                    for sid in w.spaces.keys() {
                        // a soft-deleted space is not listed (the server lists live spaces); the
                        // reference still lets the account *exist* in it, which is `receives`, not
                        // the listing's question
                        if scoped.contains(sid)
                            && w.spaces.get(sid).is_some_and(|sp| !sp.deleted)
                            && can(&w, &subj, Action::Exist, &Object::Space(sid.clone()), self.now).is_allowed()
                            && !listed.contains(sid)
                        {
                            handle_drift(
                                "read_page_drift",
                                "differential",
                                &format!("spaces::list omitted {sid}, which {acct} may exist in"),
                                None,
                                None,
                                self.seed,
                                step_idx,
                            )?;
                        }
                    }
                    if let Some(arr) = list.get("items").and_then(Value::as_array) {
                        for sp_val in arr {
                            let sid = sp_val.get("id").and_then(Value::as_str).unwrap_or("");
                            if !can(&w, &subj, Action::Exist, &Object::Space(sid.into()), self.now).is_allowed() {
                                return Err(TestCaseError::fail(format!(
                                    "LEAK spaces::list returned unreachable space {sid} to {acct} seed={}",
                                    self.seed
                                )));
                            }
                            if let Some(accts) = sp_val.get("accounts").and_then(Value::as_array) {
                                let is_member = w.spaces.get(sid).is_some_and(|sp| {
                                    sp.owner == *acct || sp.members.get(acct).is_some_and(|m| m.is_present)
                                });
                                if !is_member && !accts.is_empty() {
                                    return Err(TestCaseError::fail(format!(
                                        "LEAK spaces::list exposed {} accounts of {sid} to guest {acct} seed={}",
                                        accts.len(),
                                        self.seed
                                    )));
                                }
                            }
                        }
                    }
                    if let Ok(authors_val) = chorus_server::access::redact::authors(c, acct, &self.sp_shared) {
                        let is_member = w
                            .spaces
                            .get(&self.sp_shared)
                            .is_some_and(|sp| sp.owner == *acct || sp.members.get(acct).is_some_and(|m| m.is_present));
                        if !is_member
                            && authors_val.get("accounts").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
                        {
                            return Err(TestCaseError::fail(format!(
                                "LEAK spaces::authors exposed accounts of {} to guest {acct} seed={}",
                                self.sp_shared, self.seed
                            )));
                        }
                    }
                    Ok(())
                })?;
            }
            2 => {
                // messages::channels and messages::list vs the reference's sets, both ways: every
                // listed item must be one the reference lets it fetch, and every item the
                // reference lets it fetch (within the page's bound) must be listed (review r4
                // high 7: a page that always omits everything used to rebuild-compare equal).
                db_op(&self.env, |c| -> Result<(), TestCaseError> {
                    for sp in [&self.sp_internal, &self.sp_shared, &self.sp_dm] {
                        let ref_sp = can(&w, &subj, Action::Exist, &Object::Space(sp.clone()), self.now).is_allowed();
                        let srv_chs = messages::channels(c, &p, sp).unwrap();
                        if srv_chs.is_some() != ref_sp {
                            return Err(TestCaseError::fail(format!(
                                "LEAK/DRIFT messages::channels space={sp} acct={acct} srv={} ref={ref_sp} seed={}",
                                srv_chs.is_some(),
                                self.seed
                            )));
                        }
                        if let Some(val) = srv_chs
                            && let Some(chs) = val.get("items").and_then(Value::as_array)
                        {
                            let listed: BTreeSet<String> = chs
                                .iter()
                                .filter_map(|ch| ch.get("id").and_then(Value::as_str).map(str::to_string))
                                .collect();
                            for cid in &listed {
                                if !can(&w, &subj, Action::Fetch, &Object::Channel(cid.clone()), self.now).is_allowed()
                                {
                                    return Err(TestCaseError::fail(format!(
                                        "LEAK messages::channels exposed channel {cid} to {acct} seed={}",
                                        self.seed
                                    )));
                                }
                            }
                            // and the other way round: a channel of the space it may fetch is listed
                            for (cid, ch) in &w.channels {
                                if ch.space_id.as_deref() != Some(sp.as_str()) || ch.deleted {
                                    continue;
                                }
                                if can(&w, &subj, Action::Fetch, &Object::Channel(cid.clone()), self.now).is_allowed()
                                    && !listed.contains(cid)
                                {
                                    handle_drift(
                                        "read_page_drift",
                                        "differential",
                                        &format!(
                                            "messages::channels omitted channel {cid} of {sp}, which {acct} may fetch"
                                        ),
                                        None,
                                        None,
                                        self.seed,
                                        step_idx,
                                    )?;
                                }
                            }
                        }
                    }
                    for (cid, ch) in &w.channels {
                        if ch.deleted {
                            continue;
                        }
                        let page = messages::list(
                            c,
                            &p,
                            cid,
                            &messages::Page { before: None, after: None, around: None, limit: Some(100) },
                        )
                        .unwrap();
                        let expected: BTreeSet<String> = w
                            .messages
                            .iter()
                            .filter(|(_, m)| m.channel_id.as_deref() == Some(cid.as_str()))
                            .filter(|(mid, _)| {
                                can(&w, &subj, Action::Fetch, &Object::Message((*mid).clone()), self.now).is_allowed()
                            })
                            .map(|(mid, _)| mid.clone())
                            .collect();
                        let mut seen: BTreeSet<String> = match &page {
                            Some(v) => v["items"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string))
                                .collect(),
                            None => BTreeSet::new(),
                        };
                        // the two negative controls (review r4 high 7)
                        match plant() {
                            Plant::PageShowsPrivate => {
                                if let Some(hidden) = w.messages.iter().find_map(|(mid, m)| {
                                    (m.channel_id.as_deref() == Some(cid.as_str())
                                        && !can(&w, &subj, Action::Fetch, &Object::Message(mid.clone()), self.now)
                                            .is_allowed())
                                    .then(|| mid.clone())
                                }) {
                                    seen.insert(hidden);
                                }
                            }
                            Plant::PageOmitsVisible => {
                                if let Some(visible) = expected.iter().next() {
                                    seen.remove(visible);
                                }
                            }
                            _ => {}
                        }
                        for mid in &seen {
                            if !expected.contains(mid) {
                                handle_drift(
                                    classify_read_drift(&w, acct, mid, true, false, false, self.now),
                                    "differential",
                                    &format!(
                                        "messages::list returned {mid} of {cid} to {acct}, which it may not fetch"
                                    ),
                                    None,
                                    None,
                                    self.seed,
                                    step_idx,
                                )?;
                            }
                        }
                        // the page bound is 100 rows; a channel with more fetchable rows than that
                        // is checked for leaks only
                        if expected.len() < 100 {
                            for mid in &expected {
                                if !seen.contains(mid) {
                                    handle_drift(
                                        classify_read_drift(&w, acct, mid, false, true, false, self.now),
                                        "differential",
                                        &format!(
                                            "messages::list omitted {mid} of {cid} from {acct}, which may fetch it"
                                        ),
                                        None,
                                        None,
                                        self.seed,
                                        step_idx,
                                    )?;
                                }
                            }
                        }
                    }
                    Ok(())
                })?;
            }
            3 => {
                // search::messages vs Action::Find
                db_op(&self.env, |c| -> Result<(), TestCaseError> {
                    let q = MessageQuery { q: "msg".into(), ..Default::default() };
                    let res = search::messages(c, &p, &q).unwrap();
                    if let Some(arr) = res.get("items").and_then(Value::as_array) {
                        for m in arr {
                            if let Some(mid) = m.get("id").and_then(Value::as_str)
                                && !can(&w, &subj, Action::Find, &Object::Message(mid.into()), self.now).is_allowed()
                            {
                                handle_drift(
                                    classify_read_drift(&w, acct, mid, true, false, true, self.now),
                                    "differential",
                                    &format!("search::messages returned unreadable/excluded {mid} to {acct}"),
                                    None,
                                    None,
                                    self.seed,
                                    step_idx,
                                )?;
                            }
                        }
                    }
                    Ok(())
                })?;
            }
            4 => {
                // chorus_server::access::read::op_visible_to + scope_access vs reference receives() for sample ops
                db_op(&self.env, |c| -> Result<(), TestCaseError> {
                    // every op in the log, not a sample (1a review r3 high 7)
                    for op in self.reflog.ops.iter() {
                        let Ok(Some(srv_op)) = oplog::by_id(c, &op.id) else { continue };
                        let ref_vis = receives(&w, acct, &srv_op, self.now);
                        let srv_vis = server_receives(c, &w, acct, &srv_op);
                        if srv_vis != ref_vis && !own_leave_unobserved(&srv_op, acct, srv_vis, ref_vis) {
                            let drift_id = if srv_vis && !ref_vis && d453_explains(&w, acct, &srv_op, self.now) {
                                // Pre-1c D-453 (`visibility.rs:339`): sender retains own ops even after
                                // losing `view` or when an ancestor in the chain was erased.
                                "d453_own_message_visible"
                            } else if receives(&with_legacy_history_floor(&w, acct), acct, &srv_op, self.now) == srv_vis
                            {
                                // D-454: the same op judged with today's history floor (exact)
                                "d454_guest_or_history_drift"
                            } else {
                                "op_visible_to_drift"
                            };
                            handle_drift(
                                drift_id,
                                "differential",
                                &format!(
                                    "op_visible_to acct={acct} kind={} op={} srv={srv_vis} ref={ref_vis}",
                                    srv_op.kind, srv_op.id
                                ),
                                Some(&srv_op),
                                None,
                                self.seed,
                                step_idx,
                            )?;
                        }
                    }
                    Ok(())
                })?;
            }
            5 => {
                // receipts::reads vs Action::Fetch + opt-in readers
                db_op(&self.env, |c| -> Result<(), TestCaseError> {
                    for (cid, _) in &self.channels {
                        let srv = receipts::reads(c, &p, cid).unwrap();
                        let ref_fetch =
                            can(&w, &subj, Action::Fetch, &Object::Channel(cid.clone()), self.now).is_allowed();
                        if srv.is_some() != ref_fetch {
                            return Err(TestCaseError::fail(format!(
                                "LEAK/DRIFT receipts::reads channel={cid} acct={acct} srv={} ref_fetch={ref_fetch}",
                                srv.is_some()
                            )));
                        }
                        if let Some(val) = srv
                            && let Some(readers) = val.get("reads").and_then(Value::as_array)
                        {
                            for r in readers {
                                if let Some(ra) = r.get("account_id").and_then(Value::as_str)
                                    && ra != acct
                                    && !w.share_flag(ra, "share_reads")
                                {
                                    return Err(TestCaseError::fail(format!(
                                        "LEAK receipts::reads exposed non-opt-in reader {ra} in {cid} to {acct}"
                                    )));
                                }
                            }
                        }
                    }
                    Ok(())
                })?;
            }
            _ => {
                // scope_access table & visible_digest_in stability
                db_op(&self.env, |c| -> Result<(), TestCaseError> {
                    let scopes = ingest::scopes_of(c, acct).unwrap();
                    let sc_shared = format!("space:{}", self.sp_shared);
                    let _ = chorus_server::access::read::visible_digest_in(c, acct, &sc_shared, None).unwrap();
                    for sc in scopes {
                        if let Some(sid) = sc.strip_prefix("space:")
                            && !can(&w, &subj, Action::Exist, &Object::Space(sid.into()), self.now).is_allowed()
                        {
                            return Err(TestCaseError::fail(format!(
                                "SCOPE LEAK: scope_access holds {sc} for {acct} but reference Exist(Space) denied! seed={}",
                                self.seed
                            )));
                        }
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    /// Tier B end-of-case: exports completeness/isolation + 9 reader snapshot + project::rebuild equivalence.
    fn finish_tier_b(&mut self) -> Result<(), TestCaseError> {
        // A.4 (round 8): every slot the derived pass offered in this case must have executed its
        // pair somewhere — a `PROBE_KINDS` entry or an executed slot list is not evidence on its own.
        let missing: Vec<String> = self
            .a4_expected
            .difference(&self.a4_ran)
            .map(|(kind, role, field)| format!("kind={kind} role={role:?} field={field}"))
            .collect();
        if !missing.is_empty() {
            return Err(TestCaseError::fail(format!(
                "A.4 slot(s) never ran a pair in this case ({} of {}):\n{}",
                missing.len(),
                self.a4_expected.len(),
                missing.join("\n")
            )));
        }
        let w = self.world_snapshot();
        // 1. Exports vs export_set + cross-account leak guard
        db_op(&self.env, |c| -> Result<(), TestCaseError> {
            for a_idx in 0..self.accounts.len() {
                let acct = &self.accounts[a_idx].id;
                let jsonl = exports::ops_jsonl(c, acct).unwrap();
                let srv_ids = collect_exported_op_ids(&jsonl);
                let ref_set = export_set(&w, acct);
                if srv_ids != ref_set.ops {
                    let extra: Vec<&String> = srv_ids.difference(&ref_set.ops).collect();
                    let missing: Vec<&String> = ref_set.ops.difference(&srv_ids).collect();
                    // Check if any foreign account's private op leaked!
                    for eid in &extra {
                        if let Some(op) = self.reflog.ops.iter().find(|o| &o.id == *eid)
                            && op.scope.starts_with("account:")
                            && op.scope != format!("account:{acct}")
                        {
                            return Err(TestCaseError::fail(format!(
                                "EXPORT LEAK: foreign account op {eid} ({}) exported for {acct}!",
                                op.scope
                            )));
                        }
                    }
                    handle_drift(
                        "export_set_drift",
                        "differential",
                        &format!("export mismatch acct={acct} extra={extra:?} missing={missing:?}"),
                        None,
                        None,
                        self.seed,
                        usize::MAX,
                    )?;
                }
            }
            Ok(())
        })?;

        // 2. The full read and write matrices, and every reader family for every account, each
        //    compared with the reference (1a review r3 high 7: a consistently wrong reader
        //    survives a before/after rebuild snapshot)
        self.check_read_matrix(&BTreeSet::new(), &BTreeSet::new(), true, 999_999)?;
        let all_chs: BTreeSet<String> = self.channels.iter().map(|(c, _)| c.clone()).collect();
        let all_msgs: BTreeSet<String> = self.messages.iter().map(|m| m.id.clone()).collect();
        self.check_write_probes(&all_chs, &all_msgs, 999_999)?;
        // `step_idx % 7` picks the family and `% accounts` the account: 7 x accounts indices
        // (coprime) visit every pair once
        for idx in 0..7 * self.accounts.len() {
            self.check_reader_families(999_999 - 999_999 % (7 * self.accounts.len()) + idx)?;
        }

        // 3. Snapshot all reader families -> project::rebuild -> assert exact equality
        let before = self.snapshot_all_readers();
        {
            let mut conn = self.env.state.db.write(chorus_server::metrics::Class::Other);
            project::rebuild(&mut conn).unwrap();
        }
        let after = self.snapshot_all_readers();
        prop_assert_eq!(before, after, "rebuild changed reader outputs! seed={}", self.seed);
        Ok(())
    }

    fn snapshot_all_readers(&self) -> Vec<Value> {
        let mut out = Vec::new();
        db_op(&self.env, |c| {
            for a in &self.accounts {
                let p = ServerPrincipal::owner(&a.id);
                out.push(spaces::list(c, &a.id).unwrap());
                out.push(chorus_server::access::redact::authors(c, &a.id, &self.sp_shared).unwrap_or(Value::Null));
                out.push(messages::channels(c, &p, &self.sp_shared).unwrap().unwrap_or(Value::Null));
                for (cid, _) in &self.channels {
                    out.push(
                        messages::list(
                            c,
                            &p,
                            cid,
                            &messages::Page { before: None, after: None, around: None, limit: Some(50) },
                        )
                        .unwrap()
                        .unwrap_or(Value::Null),
                    );
                    out.push(receipts::reads(c, &p, cid).unwrap().unwrap_or(Value::Null));
                }
                for m in &self.messages {
                    out.push(messages::one(c, &p, &m.id).unwrap().unwrap_or(Value::Null));
                    let mut cv = CurrentView::new_at(c, &p, self.now).unwrap();
                    out.push(json!(cv.message(&m.id).unwrap()));
                }
                let q = MessageQuery { q: "msg".into(), ..Default::default() };
                out.push(search::messages(c, &p, &q).unwrap());
            }
        });
        out
    }
}

/// The access-bearing fields of a notification payload that differ from the reference's: its
/// title (which names the chat and the members), its text, its sender (the name and the avatar,
/// which D-133 redacts together) and `reply_as`, present or absent alike (1a review r3 high 5,
/// review r4 high 5: a private name or avatar in the nested sender alone used to pass).
fn payload_differs(actual: &Value, expected: &NotifyPayload) -> Option<String> {
    if actual.get("title").and_then(Value::as_str) != Some(expected.title.as_str()) {
        return Some("title".into());
    }
    if actual.get("text").and_then(Value::as_str) != Some(expected.text.as_str()) {
        return Some("text".into());
    }
    if actual.get("sender").and_then(|s| s.get("name")).and_then(Value::as_str) != Some(expected.sender_name.as_str()) {
        return Some("sender name".into());
    }
    if actual.get("sender").and_then(|s| s.get("avatar_blob")).and_then(Value::as_str)
        != expected.sender_avatar.as_deref()
    {
        return Some("sender avatar".into());
    }
    if actual.get("reply_as").and_then(Value::as_str) != expected.reply_as.as_deref() {
        return Some("reply_as".into());
    }
    None
}

/// The registered, decision-backed differences between the server's answer and `judge_write`'s
/// (`ACCESS.md` §6.3). Each entry is matched by re-judging the op with **only** the legacy rule its
/// decision describes put back (the history floor today's server applies, an unarrived or hidden
/// reference passing or refused as today, the gate order of today's ingest) and requiring the
/// server's whole answer (code, text, retry, duration) to equal that: every other gate stays in
/// force, so a second, independent reason to refuse is never swallowed (1a review r3; review r2
/// finding 2).
fn classify_answer_drift(
    w: &World,
    s: &Subject,
    op: &Op,
    srv: &Sig,
    rf: &Sig,
    now: i64,
    mode: Mode,
) -> Option<&'static str> {
    // every alternative judgement uses the subject and mode the op was actually judged by
    // (review r4 high 4: an owner subject with a higher identity level and a live mode could match
    // a device-standing or restore answer that no entry may explain)
    let judge = |w: &World, op: &Op| judge_write(w, s, op, mode, now);
    let known = |id: &str| w.messages.contains_key(id) || w.erased.contains_key(id);
    let fetchable = |id: &str| can(w, s, Action::Fetch, &Object::Message(id.into()), now).is_allowed();
    let refs = reference_ids(op);
    let sends = matches!(op.kind.as_str(), "message.send" | "message.forward") && !refs.is_empty();
    let held = |sig: &Sig| is_hold(sig, "that message isn't here yet");
    // D-454 (Q49/Q54, product change until slice 1c): today's server applies the member's join
    // floor alone and no guest let-in floor. The same op in the same world with that floor.
    if ref_sig(&judge(&with_legacy_history_floor(w, &s.account), op)) == *srv {
        return Some("d454_guest_or_history_drift");
    }
    // D-446 changed answers (§6.3): until `ACCESS-core-deps`, a reference to a message that has
    // not arrived passes for the op space's owner or a present member, as if it were not there.
    if sends && held(rf) && in_op_space(w, op, &s.account) {
        let unknown: Vec<&str> = refs.iter().copied().filter(|r| !known(r)).collect();
        if !unknown.is_empty() && ref_sig(&judge(w, &without_refs(op, &unknown))) == *srv {
            return Some("pre1b_reply_or_forward_unknown_parent");
        }
    }
    // D-446 changed answers (§6.3): a reference the sender may not see is refused "no such
    // message" by today's related-write rule (G5) where §2.3 holds it: only when nothing before
    // G5 refuses the op without its references.
    if sends && *srv == no_such_message() && held(rf) {
        let hidden: Vec<&str> = refs.iter().copied().filter(|r| known(r) && !fetchable(r)).collect();
        if !hidden.is_empty() {
            let alt = judge(w, &without_refs(op, &refs));
            if alt.is_allowed() || alt.decided_by >= Gate::G5Ownership {
                return Some("pre1b_reply_or_forward_hidden_denied_not_held");
            }
        }
    }
    // D-446 gate order (G0 before G1): today's ingest refuses an unwritable scope before it holds
    // an unproven blob. Without the blob the reference must refuse the scope with the same words.
    if rf.0 == "blob_pending" && rf.2 {
        let unwritable = ("forbidden".to_string(), format!("{} not writable", op.scope), false, None);
        if *srv == unwritable && ref_sig(&judge(w, &without_blobs(op))) == unwritable {
            return Some("pre1b_scope_before_unproven_blob");
        }
    }
    None
}

/// Known gap (ACCESS.md §6.1): §2.6 returns the leaving author's own `space.leave` as the scope's
/// last op, while today's sync drops the scope with it, so the harness cannot observe the return
/// (slice 1b's `receives_sql`). Only that exact op, to that one account, only that way round:
/// another account's view of the same leave is still compared.
fn own_leave_unobserved(op: &Op, acct: &str, srv_vis: bool, ref_vis: bool) -> bool {
    op.kind == "space.leave"
        && op.account_id.as_deref() == Some(acct)
        && op.payload.get("account_id").and_then(Value::as_str) == Some(acct)
        && ref_vis
        && !srv_vis
}

/// A.4's probes are derived from the catalogue (round 7), so a new kind cannot be missed:
/// - every kind whose own field list holds an object id (`*_id`/`*_ids`) either reports that field
///   through `named_targets` — and so must be probed — or declares it in `NOT_NAMED_FIELDS` with a
///   reason;
/// - every catalogue kind `named_targets` reports an object for has an A.4 probe, or is listed in
///   `PROBE_KIND_SKIPPED` with a reason (§6.1's bounds: first scope, D-446);
/// - every probe kind is a catalogue kind whose template names at least one object.
#[test]
fn every_catalogue_kind_that_names_an_object_has_an_a4_probe() {
    use chorus_core::op::CATALOGUE;
    // Probe payload keys the reference may legitimately ignore, each for a stated reason. `"*"` in
    // the kind column means every kind that carries the field.
    const NOT_NAMED_FIELDS: &[(&str, &str, &str)] = &[
        ("*", "pinned_post_id", "the member's own journal pin: journal rows are slice 4 (§2.13, D-127)"),
        ("*", "short_id", "an import identifier, not an object id"),
        ("*", "pk_id", "an import identifier, not an object id"),
        ("*", "parent_id", "a group's parent, an own-account row (first scope, D-446)"),
        ("*", "space_id", "the place a channel is made in, judged by the same-space rule"),
        ("*", "member_ids", "own members put in one's own channel (D-119)"),
        ("*", "type_id", "the account's own relationship type (D-119)"),
        // IDENTITY §3.2 (I3a): a remap names only the author's own members and ops (D-119, first
        // scope; `remap::refusal`), never a G2–G4 target
        ("remap.create", "entity", "the remap row is the author's own (D-119, first scope)"),
        ("remap.create", "root", "the author's own member (D-119)"),
        ("remap.create", "maintainer", "the author's own member (D-119)"),
        ("remap.create", "entries[].from[]", "the author's own members (D-119)"),
        ("remap.create", "entries[].to[]", "the author's own members (D-119)"),
        ("remap.create", "companion_ids[]", "the author's own ops, §3.2's manifest (D-119)"),
        ("remap.create", "companion_ids", "the author's own ops, §3.2's manifest (D-119)"),
        // Round 8's reader-driven rule: ids the readers read that are not separate objects.
        ("handover.ack", "message_id", "the message a handover keys on: its entity (`op::message_subject`, D-132)"),
        (
            "checklist.set",
            "message_id",
            "the message a checklist tick keys on: its entity (`op::message_subject`, D-132)",
        ),
        ("post.attachment", "post_id", "the appended row's own post row (D-119, first scope)"),
        ("poll.nudge", "by_member_id", "the nudging member: the author's own (D-119)"),
        ("group.add_member", "entity", "the group row is the author's own (D-119, first scope)"),
        ("group.remove_member", "entity", "the group row is the author's own (D-119, first scope)"),
        // The speaker/actor of an op that carries no payload row of its own (D-119: the author's
        // own member, checked by G7/G0, never a G2–G4 target).
        ("reaction.add", "member_id", "the reacting member is the author's own (D-119)"),
        ("reaction.remove", "member_id", "the reacting member is the author's own (D-119)"),
        ("post.react", "member_id", "the reacting member is the author's own (D-119)"),
        ("post.unreact", "member_id", "the reacting member is the author's own (D-119)"),
        ("handover.ack", "member_id", "the acking member is the author's own (D-132, D-119)"),
        ("checklist.set", "member_id", "the ticking member is the author's own (D-132, D-119)"),
        ("poll.vote", "member_id", "the voting member is the author's own (D-086, D-119)"),
        // The op's own scope is not a payload target: the space a join/leave is sent in is judged by
        // scope access, and the space row is the op's entity only where the catalogue says so.
        ("space.join", "entity", "the space is the op's own scope (D-133)"),
        ("space.leave", "entity", "the space is the op's own scope (D-119)"),
        ("relationship.set", "entity", "the relationship row is the author's own (D-119, first scope)"),
        // A highlight's post row on remove/reorder is the row the highlight already holds (§2.13).
        ("highlight.remove", "post_id", "the highlight row's own post (§2.13, slice 4)"),
        ("highlight.reorder", "post_id", "the highlight row's own post (§2.13, slice 4)"),
        ("post.attachment", "entity", "the appended attachment row is the author's own (D-119)"),
    ];
    // Kinds whose only named objects are the account's own payload ids (D-119, first scope): the
    // pair answers alike for a visible and a hidden foreign id because ownership is visibility
    // independent, which is why §2.3's rule does not reach them (see §6.1's bounds).
    const PROBE_KIND_SKIPPED: &[(&str, &str)] = &[
        ("field.set_value", "the author's own member and field (D-119)"),
        ("group.remove_member", "the same member rule as group.add_member, which is probed (D-119)"),
        (
            "highlight.remove",
            "the author's own highlight row and member; the only foreign content a highlight names \
             is its post, probed on highlight.add (D-119, §2.13)",
        ),
        ("highlight.reorder", "the same row as highlight.remove (D-119, §2.13)"),
        ("post.poll_tally", "server-derived; a client's tally is refused at G1 (D-081, D-086)"),
        // Round 8's wider extraction: the ids these kinds name are all first scope — the author's
        // own rows and own members/accounts (D-119, G5), never a G2–G4 target §2.3's hold reaches.
        ("list.add", "the author's own list row and member (D-119, first scope)"),
        ("list.remove", "the same rows as list.add (D-119)"),
        ("bucket.assign", "the author's own bucket and a follower account (D-119, first scope)"),
        ("bucket.unassign", "the same rows as bucket.assign (D-119)"),
        ("space.join", "the invitee's account is first scope (D-133); the space is the op's scope"),
        ("space.leave", "the leaving account is first scope (D-119)"),
        ("space.set_role", "a member's account in the op's own space (D-119, first scope)"),
        ("space.set_permission", "the grant subject is first scope (D-119); the space is the op's scope"),
        ("post.attachment", "the appended attachment row is the author's own (D-119)"),
    ];
    let bases: BTreeSet<&str> = PROBE_KINDS.iter().map(|k| base_kind(k)).collect();
    let mut problems: Vec<String> = Vec::new();
    for spec in CATALOGUE {
        let mut payload = json!({});
        for key in [
            "channel_id",
            "message_id",
            "post_id",
            "parent_message_id",
            "reply_to",
            "forward_of_id",
            "repost_of",
            "target_id",
            "space_id",
            "account_id",
            "member_id",
            "field_id",
            "follower_account_id",
            "from_member_id",
            "to_id",
            "type_id",
            "profile_member_id",
        ] {
            payload[key] = json!(det_id(250, 1));
        }
        payload["quote"] = json!({"post_id": det_id(250, 2)});
        for field in (1..=spec.v).flat_map(|v| spec.fields_at(v)) {
            payload[field] = json!(det_id(251, 1));
        }
        // arrays last: a catalogue field of the same name would otherwise overwrite them with a bare id
        payload["ends"] = json!([{"id":det_id(250,6),"kind":"member"}]);
        // a relationship condition names its ids inside the expression (R2b, `condition.ids[]`)
        payload["condition"] = json!({"present": {"who": {"member": det_id(250, 9)}}});
        payload["member_ids"] = json!([det_id(250, 3)]);
        payload["authors"] = json!([det_id(250, 4)]);
        payload["attachments"] = json!([{"blob": det_id(250, 5)}]);
        let op = make_op(det_id(252, 1), spec.kind, "space:s", Some(&det_id(253, 1)), 0, 1, 1, payload.clone());
        let named = named_targets(&op);
        // The reader-driven rule (round 8): every id the readers read for this kind must be a named
        // target or explained. The list comes from `reader_id_fields` — the payload ids `ingest`,
        // `perms`, `polls`, `posts`, `highlights` and the projector actually read — not only from
        // `KindSpec.fields`, whose `Special`/`SetAdd` kinds carry none.
        for field in chorus_core::access::reference::reader_id_fields(spec.kind) {
            let reported = named.iter().any(|t| t.field == *field);
            let explained = NOT_NAMED_FIELDS.iter().any(|(k, f, _)| f == field && (*k == "*" || *k == spec.kind));
            if !reported && !explained {
                problems.push(format!("{} reads `{field}` but it is neither a named target nor explained", spec.kind));
            }
        }
        // A create-only field cannot be a reference on the ops that may not set it (channel.set's
        // `parent_message_id`), so only the kinds that can set it are held to the field rule.
        for field in (1..=spec.v)
            .flat_map(|v| spec.fields_at(v))
            .filter(|f| (f.ends_with("_id") || f.ends_with("_ids")) && !spec.create_only.contains(f))
        {
            let explained = NOT_NAMED_FIELDS.iter().any(|(k, f, _)| f == field && (*k == "*" || *k == spec.kind));
            if !named.iter().any(|t| t.field == *field) && !explained {
                problems.push(format!(
                    "{} names `{field}` but the field is neither a named target nor explained",
                    spec.kind
                ));
            }
        }
        if !named.is_empty() && !bases.contains(spec.kind) && !PROBE_KIND_SKIPPED.iter().any(|(k, _)| *k == spec.kind) {
            problems.push(format!(
                "{} names an object via {:?} but has no A.4 probe",
                spec.kind,
                named.iter().map(|t| t.field).collect::<Vec<_>>()
            ));
        }
    }
    // Negative control 1 (round 8): a `read.*` op carrying both ids reports both. The old extraction
    // chose one and silently dropped the other.
    {
        let both = make_op(
            det_id(252, 2),
            "read.mark",
            "space:s",
            Some(&det_id(253, 2)),
            0,
            1,
            1,
            json!({"message_id": det_id(250, 6), "channel_id": det_id(250, 7)}),
        );
        let fields: Vec<&str> = named_targets(&both).iter().map(|t| t.field).collect();
        for want in ["message_id", "channel_id"] {
            if !fields.contains(&want) {
                problems.push(format!("read.mark with both ids does not report `{want}`: {fields:?}"));
            }
        }
    }
    // Negative control 2: a special op whose payload names a target the extraction must not miss.
    for (kind, field) in [
        ("channel.set_permission", "target_id"),
        ("space.set_permission", "target_id"),
        ("space.set_role", "account_id"),
        ("list.add", "member_id"),
        ("bucket.assign", "follower_account_id"),
    ] {
        let special = make_op(
            det_id(252, 3),
            kind,
            "space:s",
            Some(&det_id(253, 3)),
            0,
            1,
            1,
            json!({field: det_id(250, 8), "target_type": "account"}),
        );
        if !named_targets(&special).iter().any(|t| t.field == field) {
            problems.push(format!("{kind} does not report its `{field}`"));
        }
    }
    for kind in PROBE_KINDS {
        if chorus_core::op::spec(base_kind(kind)).is_none() {
            problems.push(format!("probe kind {kind} is not a catalogue kind"));
        }
    }
    assert!(problems.is_empty(), "A.4's probe set is not complete by construction:\n{}", problems.join("\n"));
}

/// 1a review r4 (Opus) nit 4: the `space.leave` skip in reader family 4 stays exactly as narrow
/// as §6.1 says. Alpha leaves; Bravo's view of that leave, a removal of someone else, a join, and
/// the other direction are all still compared.
#[test]
fn the_own_leave_skip_is_one_op_to_one_account_one_way() {
    let (alpha, bravo) = (det_id(240, 1), det_id(240, 2));
    let leave = |by: &str, whom: &str, kind: &str| {
        let mut op = make_op(det_id(241, 1), kind, "space:s", Some("s"), 0, 1, 1, json!({"account_id": whom}));
        op.account_id = Some(by.to_string());
        op
    };
    let own = leave(&alpha, &alpha, "space.leave");
    assert!(own_leave_unobserved(&own, &alpha, false, true), "the leaver's own return is the listed gap");
    for (what, op, acct, srv, rf) in [
        ("another account's view of the leave", &own, &bravo, false, true),
        ("the server sending it where the reference does not", &own, &alpha, true, false),
        ("a removal of another account, to the remover", &leave(&alpha, &bravo, "space.leave"), &alpha, false, true),
        ("a removal of another account, to the removed", &leave(&alpha, &bravo, "space.leave"), &bravo, false, true),
        ("a join", &leave(&alpha, &alpha, "space.join"), &alpha, false, true),
    ] {
        assert!(!own_leave_unobserved(op, acct, srv, rf), "{what} must still be compared");
    }
}

/// 1a review r4 (Opus) nit 3: D-453 explains an own op only when the reference refuses it at or
/// after reach, for an own tombstone exactly as for a live row. A standing refusal of the author's
/// own erased message (here G1's read standing: an account the world no longer has) is an
/// independent rule, not D-453.
#[test]
fn d453_never_explains_a_standing_refusal_of_an_own_tombstone() {
    let mut h = WorldHarness::new(&InitConfig {
        seed: 0x000A_CCE5_51A0_0008,
        d_is_admin: false,
        has_guest_c: false,
        follow_b_to_a: false,
        open_restore_early: false,
        build_deep_thread: false,
        identity_level: false,
    });
    let alpha = h.accounts[0].id.clone();
    let (mid, scope, channel) = {
        let m = h.messages.iter().find(|m| m.author == alpha).expect("Alpha's welcome message");
        (m.id.clone(), m.scope.clone(), m.channel_id.clone())
    };
    let mut tomb = make_op(
        det_id(242, 1),
        "message.send",
        &scope,
        Some(&mid),
        h.now,
        1,
        1,
        json!({"channel_id": channel, "purged": true}),
    );
    tomb.account_id = Some(alpha.clone());
    let mut w = h.world_snapshot();
    w.accounts.get_mut(&alpha).expect("Alpha in the world").exists = false;
    let ans = can(&w, &Subject::owner(&alpha, false), Action::Receive, &subject_object(&w, &tomb), h.now);
    assert!(
        !ans.is_allowed() && ans.decided_by < Gate::G2Reach,
        "an account the world does not have is refused by standing: {ans:?}"
    );
    assert!(!d453_explains(&w, &alpha, &tomb, h.now), "a standing refusal of an own tombstone is not D-453");
}

/// The op's space's owner or a present member of it (`perms::is_member` in the reference's world).
fn in_op_space(w: &World, op: &Op, acct: &str) -> bool {
    op.scope
        .strip_prefix("space:")
        .and_then(|sp| w.spaces.get(sp))
        .is_some_and(|sp| sp.owner == acct || sp.members.get(acct).is_some_and(|m| m.is_present))
}

/// `op` without the reference fields (`op::REFERENCE_KEYS`) naming any of `ids`. `reply_to_id`
/// is not a reference (the fold drops it), so it stays, as it does for the server.
fn without_refs(op: &Op, ids: &[&str]) -> Op {
    let mut out = op.clone();
    if let Some(p) = out.payload.as_object_mut() {
        p.retain(|k, v| {
            !(chorus_core::op::REFERENCE_KEYS.contains(&k.as_str()) && v.as_str().is_some_and(|id| ids.contains(&id)))
        });
    }
    out
}

/// `op` without the file fields G0's `blob_pending` reads.
fn without_blobs(op: &Op) -> Op {
    let mut out = op.clone();
    if let Some(p) = out.payload.as_object_mut() {
        for key in ["blob_hash", "thumb_blob_hash", "avatar_blob", "banner_blob"] {
            p.remove(key);
        }
    }
    out
}

/// `w` with the history floor today's server applies to `acct` in place of D-454's (Q49/Q54): a
/// present member's floor is its join alone (a guest grant of its adds no earlier floor), and a
/// guest of a channel sees its whole history (no let-in floor yet). Nothing else changes.
fn with_legacy_history_floor(w: &World, acct: &str) -> World {
    let mut legacy = w.clone();
    let joined: BTreeMap<String, i64> = legacy
        .spaces
        .iter()
        .filter_map(|(id, sp)| {
            sp.members.get(acct).filter(|m| m.is_present).and_then(|m| m.joined_at).map(|j| (id.clone(), j))
        })
        .collect();
    for ch in legacy.channels.values_mut() {
        let join = ch.space_id.as_deref().and_then(|sp| joined.get(sp)).copied();
        if let Some(g) = ch.guest_grants.get_mut(acct) {
            match join {
                Some(j) => {
                    g.history = false;
                    g.let_in_at = Some(j);
                }
                None => g.history = true,
            }
        }
    }
    legacy
}

/// D-453's legacy rule as today's server reads it (`messages::readable`'s own-row branch): the
/// author reads its own message while the message is live and its channel chain and space are
/// live, whatever its `view`.
fn legacy_own_row_readable(w: &World, acct: &str, mid: &str) -> bool {
    let Some(m) = w.messages.get(mid) else { return false };
    if m.account_id.as_deref() != Some(acct) || m.deleted {
        return false;
    }
    // G0 first (review r4 high 4): a row whose stored audience is not a known mode is refused by
    // shape, not by the own-content widening, so D-453 must not explain REST returning it.
    if !valid_message_visibility(m.visibility.as_ref()) {
        return false;
    }
    let mut channel = m.channel_id.clone();
    for _ in 0..40 {
        let Some(ch) = channel.as_deref().and_then(|c| w.channels.get(c)) else { return false };
        if ch.deleted || ch.space_id.as_deref().and_then(|sp| w.spaces.get(sp)).is_none_or(|sp| sp.deleted) {
            return false;
        }
        let Some(parent) = ch.parent_message_id.as_deref().filter(|_| ch.kind.as_deref() == Some("thread")) else {
            return true;
        };
        channel = match w.messages.get(parent) {
            Some(pm) => pm.channel_id.clone(),
            None => w.erased.get(parent).and_then(|e| e.channel_id.clone()),
        };
    }
    false
}

/// D-453's exact condition (review r4 high 4): the server delivered an op to its own author that
/// the reference refuses **at or after reach**, and the op's row is one G0 accepts. A refusal at
/// G0 shape (a damaged row) or G1 standing (a suspended account, a device below its account's
/// identity level) is an independent rule; no listed entry may excuse a difference caused by it.
fn d453_explains(w: &World, acct: &str, op: &Op, now: i64) -> bool {
    if op.account_id.as_deref() != Some(acct) {
        return false;
    }
    // G1 read standing for an owner subject (the reference's `g1_standing`: the account exists),
    // asked of own tombstones and erased targets exactly as of live rows (1a review r4 Opus nit
    // 3). A tombstone may keep nothing that names its target (a reaction's keeps only `purged`),
    // so its standing cannot be read off a `can` on the object it names.
    if !w.accounts.get(acct).is_some_and(|a| a.exists) {
        return false;
    }
    // A D-463 tombstone keeps only its structure: the reference is refusing the kept item (its
    // audience, history or chain), and the author's own retention is exactly D-453.
    if op.payload.get("purged").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    if let Some(mid) = chorus_core::op::message_subject(op) {
        match w.messages.get(mid) {
            Some(m) if !valid_message_visibility(m.visibility.as_ref()) => return false,
            Some(_) => {}
            // D-463: an op naming a purged message syncs to whoever could read what the purge kept;
            // an own tombstone still reaches its author, a difference D-453 owns
            None => return w.erased.contains_key(mid),
        }
    }
    let subj = Subject::owner(acct, w.accounts.get(acct).is_some_and(|a| a.is_admin));
    let ans = can(w, &subj, Action::Receive, &subject_object(w, op), now);
    !ans.is_allowed() && ans.decided_by >= Gate::G2Reach
}

/// What the world says about each message an op names, for a failure message.
fn target_facts(w: &World, s: &Subject, op: &Op, now: i64) -> String {
    let mut ids = reference_ids(op);
    ids.extend(chorus_core::op::message_subject(op));
    ids.iter()
        .map(|id| {
            let obj = Object::Message((*id).to_string());
            let m = w.messages.get(*id).map(|m| {
                format!(
                    "author={:?} deleted={} poll={} ch={:?} vis={:?}",
                    m.account_id,
                    m.deleted,
                    m.poll.is_some(),
                    m.channel_id,
                    m.visibility
                )
            });
            format!(
                "{id}: {m:?} erased={} floor_hides={} exist={} fetch={}",
                w.erased.contains_key(*id),
                history_floor_hides(w, &s.account, id),
                can(w, s, Action::Exist, &obj, now).is_allowed(),
                can(w, s, Action::Fetch, &obj, now).is_allowed()
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The server's sync answer for `acct` and `op` (scope access, then `op_visible_to`), as the
/// planted regression would have answered it.
fn server_receives(c: &rusqlite::Connection, w: &World, acct: &str, op: &Op) -> bool {
    if !ingest::can_access(c, acct, &op.scope).unwrap() {
        return false;
    }
    if plant() == Plant::SyncErasedToAll && subject_id(op).is_some_and(|id| w.erased.contains_key(&id)) {
        return true;
    }
    chorus_server::access::read::op_visible_to(c, acct, op).unwrap()
}

/// D-454 (Q49/Q54): the earliest applicable history floor (guest let-in, or member join) hides
/// this message from `acct`. Only such differences may be drift; anything else is a leak.
fn history_floor_hides(w: &World, acct: &str, mid: &str) -> bool {
    let Some(m) = w.messages.get(mid) else { return false };
    if m.account_id.as_deref() == Some(acct) {
        return false; // the author bypasses the history window (§2.7 item 3)
    }
    let Some(ch) = m.channel_id.as_deref().and_then(|c| w.channels.get(c)) else { return false };
    let Some(sp) = ch.space_id.as_deref().and_then(|s| w.spaces.get(s)) else { return false };
    let at = m.received_at.unwrap_or(m.occurred_at);
    if let Some(g) = ch.guest_grants.get(acct)
        && !g.history
        && g.let_in_at.is_some_and(|t| at < t)
    {
        return true;
    }
    sp.members.get(acct).is_some_and(|mem| mem.joined_at.is_some_and(|j| at < j))
}

/// Attribute a read-matrix difference to a documented pre-1c product change, or leave it
/// unclassified so the build fails (`ACCESS.md` §6.3: a leak is never listed, it is fixed). Each
/// entry re-asks the reference with only its legacy rule put back and requires the server's answer
/// to equal that (1a review r3): a private aside from before the reader joined is still hidden by
/// its audience, so it is never D-454's.
fn classify_read_drift(
    w: &World,
    acct: &str,
    mid: &str,
    srv_ok: bool,
    ref_ok: bool,
    is_find: bool,
    now: i64,
) -> &'static str {
    if srv_ok == ref_ok {
        return "unclassified_read_drift";
    }
    // D-453 (Q48, until slice 1c): today's REST reads let an author read its own live message
    // whatever its `view`; search never had that shortcut.
    if srv_ok && !is_find && legacy_own_row_readable(w, acct, mid) {
        return "d453_own_message_visible";
    }
    let subj = Subject::owner(acct, w.accounts.get(acct).is_some_and(|a| a.is_admin));
    let action = if is_find { Action::Find } else { Action::Fetch };
    if can(&with_legacy_history_floor(w, acct), &subj, action, &Object::Message(mid.to_string()), now).is_allowed()
        == srv_ok
    {
        return "d454_guest_or_history_drift";
    }
    "unclassified_read_drift"
}

#[test]
fn equal_clock_space_roles_match_the_projector_and_send_access() {
    for (small_role, large_role) in [("member", "read_only"), ("read_only", "member")] {
        for small_first in [true, false] {
            let mut h = WorldHarness::new(&InitConfig {
                seed: ACCESS_SEED,
                d_is_admin: false,
                has_guest_c: false,
                follow_b_to_a: false,
                open_restore_early: false,
                build_deep_thread: false,
                identity_level: false,
            });
            let (channel, scope) = h.channels[2].clone();
            let space = h.sp_shared.clone();
            let owner = h.accounts[0].id.clone();
            let owner_device = h.accounts[0].devices[0].0.clone();
            let account = h.accounts[2].id.clone();
            let device = h.accounts[2].devices[0].0.clone();
            let author = h.accounts[2].members[0].clone();
            let context = format!("smaller id assigns {small_role}, smaller first: {small_first}");

            let other_member = h.accounts[1].id.clone();
            assert_eq!(h.world_snapshot().spaces[&space].members[&other_member].role.as_deref(), Some("member"));
            let mut assignment = |role: &str| {
                h.next_op(0, 0, "space.set_role", &scope, Some(&space), json!({"account_id": account, "role": role}))
            };
            let small = assignment(small_role);
            let mut large = assignment(large_role);
            large.hlc = small.hlc;
            assert!(small.id < large.id);
            let assignments = if small_first { [small, large] } else { [large, small] };

            for op in assignments {
                let accepted = db_op(&h.env, |conn| {
                    let session = make_session(&owner, &owner_device, h.now, 0);
                    let (ack, accepted) = ingest::accept(conn, &session, op, h.now, false).unwrap();
                    assert!(ack.error.is_none(), "{context}: pre-join assignment: {:?}", ack.error);
                    accepted.unwrap()
                });
                h.record_accepted(&accepted);
            }
            let sql_member = |h: &WorldHarness| {
                db_op(&h.env, |conn| {
                    conn.query_row(
                        "SELECT is_present, role, joined_at FROM space_member WHERE space_id = ?1 AND account_id = ?2",
                        (&space, &account),
                        |r| Ok((r.get::<_, bool>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<i64>>(2)?)),
                    )
                    .unwrap()
                })
            };
            let (present, role, floor) = sql_member(&h);
            assert_eq!((present, role.as_str(), floor), (false, small_role, None), "{context}: SQL before join");
            let w = h.world_snapshot();
            let reference = &w.spaces[&space].members[&account];
            assert_eq!(
                (reference.is_present, reference.role.as_deref(), reference.joined_at),
                (false, Some(small_role), None),
                "{context}: reference before join"
            );

            h.apply_seed_op(0, "space.join", &scope, Some(&space), json!({"account_id": account}));
            let (present, role, floor) = sql_member(&h);
            assert_eq!((present, role.as_str(), floor), (true, small_role, Some(h.now)), "{context}: SQL after join");
            let w = h.world_snapshot();
            let reference = &w.spaces[&space].members[&account];
            assert_eq!(
                (reference.is_present, reference.role.as_deref(), reference.joined_at),
                (true, Some(small_role), floor),
                "{context}: reference after join"
            );

            let message = h.next_id(42);
            let mut send = h.next_op(
                2,
                0,
                "message.send",
                &scope,
                Some(&message),
                json!({"channel_id": channel, "authors": [author], "text": "role tie", "entities": [], "attachments": []}),
            );
            send.account_id = Some(account.clone());
            send.device_id = Some(device.clone());
            let reference = judge_write(&w, &h.device_subject(2, 0), &send, Mode::Live, h.now);
            let (ack, accepted) = db_op(&h.env, |conn| {
                let session = make_session(&account, &device, h.now, 0);
                ingest::accept(conn, &session, send, h.now, false).unwrap()
            });
            let allow = small_role == "member";
            assert_eq!(accepted.is_some(), allow, "{context}: ingest: {:?}", ack.error);
            assert_eq!(matches!(&reference.decision, Decision::Allow), allow, "{context}: reference send");
            assert_eq!(ack_sig(&ack), ref_sig(&reference), "{context}: send result");
        }
    }
}

fn run_case(spec: &TestCaseSpec, case_counter: &AtomicU64, step_counter: &AtomicU64) -> Result<(), TestCaseError> {
    let cid = case_counter.fetch_add(1, Ordering::Relaxed) + 1;
    let trace = std::env::var_os("ACCESS_TRACE").is_some();
    if trace {
        eprintln!(
            "[access_differential] start case #{cid} deep={} steps={}",
            spec.init.build_deep_thread,
            spec.steps.len()
        );
    }
    let mut h = WorldHarness::new(&spec.init);
    for (idx, step) in spec.steps.iter().enumerate() {
        step_counter.fetch_add(1, Ordering::Relaxed);
        h.run_step(step, idx)?;
    }
    h.finish_tier_b()?;
    if trace {
        eprintln!("[access_differential] done case #{cid}");
    }
    Ok(())
}

/// Deterministic baseline spec exercising multi-step known drift paths (D-453, D-454,
/// pre-1b reply hold/deny, excluded search) through the real harness so random small case counts
/// (`DEFAULT_DEBUG_CASES`) never flake on rare combinations while still verifying every drift entry
/// genuinely fires until fixed.
fn baseline_drift_spec() -> TestCaseSpec {
    TestCaseSpec {
        init: InitConfig {
            seed: 0x000A_CCE5_51A0_0001,
            d_is_admin: false,
            has_guest_c: true,
            follow_b_to_a: false,
            open_restore_early: false,
            build_deep_thread: false,
            identity_level: false,
        },
        steps: vec![
            // 0: Alpha posts a poll in #mods (ch=3); hidden from Bravo and Charlie.
            GenStep::SendMessage {
                actor: 0,
                dev: 0,
                ch: 3,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: true,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            // 1: Bravo posts in #open (ch=2).
            GenStep::SendMessage {
                actor: 1,
                dev: 0,
                ch: 2,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            // 2: Bravo replies in #open referencing hidden #mods poll -> pre1b_reply_or_forward_hidden_denied_not_held.
            GenStep::SendMessage {
                actor: 1,
                dev: 0,
                ch: 2,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: false,
                reply_to: Some(1),
                forward_of: None,
                mention_member: false,
            },
            // 3 (full_scan): Alpha revokes view on #open for Bravo -> d453_own_message_visible.
            GenStep::SetPermission { actor: 0, on_channel: Some(2), target_role_or_acc: 2, perm_bit: 0, allow: false },
            // 4 (oracle step): Bravo votes on hidden poll -> pre1b_hold_vs_deny + hidden vs unknown oracle.
            GenStep::PollAction { actor: 1, msg: 0, action: PollOpKind::Vote },
            // 5: Alpha grants guest Charlie view on #mods after step 0 msg -> d454_guest_or_history_drift.
            GenStep::SetPermission { actor: 0, on_channel: Some(3), target_role_or_acc: 3, perm_bit: 0, allow: true },
            // 6 (full_scan): Alpha fronts `AlphaSub` (index 1), the member inside `InnerSub`.
            GenStep::FrontSwitch { actor: 0, member_sel: 1, clear: false },
            // 7: Alpha excludes all his own members from #open. Reference Find (G7 `chat().visible`,
            //    which folds `chat_exclude:`) denies the chat, and so must search: since 1a review
            //    r3 `CurrentView` asks stage 4 where an exclusion lies on the chain (no drift entry).
            GenStep::SetPrefOrExclusion { actor: 0, kind: 0, ch: 2, sp: 0, on: true },
            // 8: Bravo posts in #open, so the touched read matrix (and the step-9 full scan) asks
            //    Alpha's Find of a live, Fetchable message in the excluded chat.
            GenStep::SendMessage {
                actor: 1,
                dev: 0,
                ch: 2,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            // 9 (full_scan): Charlie sends unheld blob into unwritable DM -> pre1b_scope_before_unproven_blob.
            GenStep::SendMessage {
                actor: 2,
                dev: 0,
                ch: 4,
                vis: MsgVis::All,
                with_blob: true,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            // 10: Out-of-order reply before parent -> pre1b_reply_or_forward_unknown_parent.
            GenStep::OutOfOrderChildFirst { actor: 0, ch: 2 },
            // 11: Purge seed message -> purged_tombstone_retained_for_author in finish_tier_b.
            GenStep::PurgeMessage { msg: 0 },
        ],
    }
}

/// A small fixed case that meets each planted leak: Alpha posts in #mods (hidden from Bravo) and
/// in #open, Bravo replies in #open naming the #mods message, the #mods message is purged, and
/// Bravo reacts to it.
fn planted_leak_spec() -> TestCaseSpec {
    let send = |actor: u8, ch: u8, reply_to: Option<u8>| GenStep::SendMessage {
        actor,
        dev: 0,
        ch,
        vis: MsgVis::All,
        with_blob: false,
        with_poll: false,
        reply_to,
        forward_of: None,
        mention_member: false,
    };
    TestCaseSpec {
        init: InitConfig {
            seed: 0x000A_CCE5_51A0_0002,
            d_is_admin: false,
            has_guest_c: true,
            follow_b_to_a: false,
            open_restore_early: false,
            build_deep_thread: false,
            identity_level: false,
        },
        steps: vec![
            // message indices: 0 is the seed message, 1 the seeded #mods message (round 7), so the
            // #mods message this case sends is 2
            send(0, 3, None),
            send(1, 2, None),
            send(1, 2, Some(2)),
            GenStep::PurgeMessage { msg: 2 },
            GenStep::ReactMessage { actor: 1, msg: 2, add: true },
        ],
    }
}

/// Review r4 high 7: a public message and another account's aside in one channel, then enough
/// cheap steps that reader family 2 (channels and the message page) runs for Bravo, who may fetch
/// the public one and not the aside: the two page plants then have something to inject and omit.
fn page_spec() -> TestCaseSpec {
    let send = |vis: MsgVis| GenStep::SendMessage {
        actor: 0,
        dev: 0,
        ch: 2,
        vis,
        with_blob: false,
        with_poll: false,
        reply_to: None,
        forward_of: None,
        mention_member: false,
    };
    let mut steps = vec![send(MsgVis::All), send(MsgVis::SystemOnly)];
    steps.extend((0..7).map(|_| GenStep::DeliverAndAdvance { dt_ms: 1_000, deliver: false }));
    TestCaseSpec {
        init: InitConfig {
            seed: 0x000A_CCE5_51A0_0007,
            d_is_admin: false,
            has_guest_c: true,
            follow_b_to_a: false,
            open_restore_early: false,
            build_deep_thread: false,
            identity_level: false,
        },
        steps,
    }
}

/// Review r4 high 5: a world with messages queued while every account's wants are forced, then a
/// delivery, so a ping cancelled between the two can be planted and must be caught.
fn notification_spec() -> TestCaseSpec {
    let send = |actor: u8, ch: u8| GenStep::SendMessage {
        actor,
        dev: 0,
        ch,
        vis: MsgVis::All,
        with_blob: false,
        with_poll: false,
        reply_to: None,
        forward_of: None,
        mention_member: true,
    };
    TestCaseSpec {
        init: InitConfig {
            seed: 0x000A_CCE5_51A0_0004,
            d_is_admin: false,
            has_guest_c: false,
            follow_b_to_a: false,
            open_restore_early: false,
            build_deep_thread: false,
            identity_level: false,
        },
        steps: vec![send(0, 2), send(1, 2), GenStep::DeliverAndAdvance { dt_ms: 1_000, deliver: true }],
    }
}
/// Another account's private aside (not `mode: all`) from before `acct` joined or was let in.
fn planted_pre_join_aside(w: &World, acct: &str, mid: &str) -> bool {
    w.messages.get(mid).is_some_and(|m| {
        m.account_id.as_deref() != Some(acct)
            && m.visibility
                .as_ref()
                .and_then(|v| v.get("mode"))
                .and_then(Value::as_str)
                .is_some_and(|mode| mode != "all")
            && history_floor_hides(w, acct, mid)
    })
}

/// A live message at or before `acct`'s clear-chat cutoff in its channel.
fn planted_cleared(w: &World, acct: &str, mid: &str) -> bool {
    w.messages.get(mid).is_some_and(|m| {
        !m.deleted && m.channel_id.as_deref().and_then(|c| w.clear_cutoff(acct, c)).is_some_and(|t| m.occurred_at <= t)
    })
}

/// Review r3 high 4: a world with a private aside posted before an account joins, and a chat its
/// owner cleared after a public message, for the two negative controls.
fn negative_control_spec() -> TestCaseSpec {
    let send = |actor: u8, vis: MsgVis| GenStep::SendMessage {
        actor,
        dev: 0,
        ch: 2,
        vis,
        with_blob: false,
        with_poll: false,
        reply_to: None,
        forward_of: None,
        mention_member: false,
    };
    TestCaseSpec {
        init: InitConfig {
            seed: 0x000A_CCE5_51A0_0003,
            d_is_admin: false,
            has_guest_c: true,
            follow_b_to_a: false,
            open_restore_early: false,
            build_deep_thread: false,
            identity_level: false,
        },
        steps: vec![
            send(0, MsgVis::SystemOnly),
            send(1, MsgVis::All),
            GenStep::SetPrefOrExclusion { actor: 0, kind: 1, ch: 2, sp: 0, on: true },
            GenStep::MembershipChurn { actor: 0, target: 3, join: true },
            send(1, MsgVis::All),
            send(0, MsgVis::All),
        ],
    }
}

/// Review r2 finding 2: the checks catch each leak the review names. Each plant rewrites the real
/// server's answers the way a regressed server would (`planted_ack`, `server_receives`); the same
/// case passes with no plant, and fails with each one, at the check meant to catch it.
#[test]
fn access_differential_catches_planted_leaks() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            PLANT.with(|p| p.set(Plant::None));
            LOCAL_DRIFT.with(|cell| *cell.borrow_mut() = None);
        }
    }
    let _reset = Reset;
    let run = |plant: Plant| -> Result<(), TestCaseError> {
        LOCAL_DRIFT.with(|cell| {
            *cell.borrow_mut() = Some(Arc::new(DriftTracker::load().expect("load fixtures/access/known_drift.json")))
        });
        PLANT.with(|p| p.set(plant));
        let out = run_case(&planted_leak_spec(), &AtomicU64::new(0), &AtomicU64::new(0));
        PLANT.with(|p| p.set(Plant::None));
        out
    };
    if let Err(e) = run(Plant::None) {
        panic!("the planted-leak case must pass with no plant: {e}");
    }
    for (plant, signature) in [
        // a reply into a channel the sender cannot view is accepted: code+text compare, guarded entry
        (Plant::ReplyIntoHidden, "srv=(\"ok\""),
        // another account is told its target was erased: text compare and hidden == unknown
        (Plant::ErasedTextForAll, "that message was erased"),
        // an op naming an erased message syncs to an account that could not read it: no D-463 entry
        (Plant::SyncErasedToAll, "op_visible_to_drift"),
        // a hold that comes back after 1 s instead of §2.3's 30 s: the duration is compared
        (Plant::ShortHold, "Some(1000)"),
    ] {
        match run(plant) {
            Ok(()) => panic!("planted leak {plant:?} was not caught"),
            Err(e) => {
                let msg = e.to_string();
                assert!(msg.contains(signature), "planted leak {plant:?} failed for another reason: {msg}");
            }
        }
    }
    // Review r3 high 4, negative controls: a planted private pre-join aside on REST and a planted
    // cleared result in search are differences no entry may explain. Before the exact
    // classifiers, the first was filed under D-454 and the second under the current-front entry.
    let run_nc = |plant: Plant| -> Result<(), TestCaseError> {
        LOCAL_DRIFT.with(|cell| {
            *cell.borrow_mut() = Some(Arc::new(DriftTracker::load().expect("load fixtures/access/known_drift.json")))
        });
        PLANT.with(|p| p.set(plant));
        let out = run_case(&negative_control_spec(), &AtomicU64::new(0), &AtomicU64::new(0));
        PLANT.with(|p| p.set(Plant::None));
        out
    };
    if let Err(e) = run_nc(Plant::None) {
        panic!("the negative-control case must pass with no plant: {e}");
    }
    // Review r7 medium 1: a hidden/unknown split planted on both implementations at once — the
    // reference agrees with the server, so no reference comparison can see it — must fail A.4's own
    // pair rule. Before, the pair check was skipped whenever both sides split.
    match run_nc(Plant::SharedSplit) {
        Ok(()) => panic!("negative control SharedSplit was not caught"),
        Err(e) => {
            let msg = e.to_string();
            assert!(msg.contains("ORACLE LEAK"), "SharedSplit caught for another reason: {msg}");
        }
    }
    // Review r8 medium 1: the same shared split on `post.react.target_id`/`post.unreact.target_id`
    // — a G2-G4 target, not the author's own reaction row. The pair must run (it was skipped
    // before round 9) and only A.4's own rule can see it, so it fails with `ORACLE LEAK`.
    match run_nc(Plant::SharedSplitPostTarget) {
        Ok(()) => panic!("negative control SharedSplitPostTarget was not caught: the post target pair never ran"),
        Err(e) => {
            let msg = e.to_string();
            assert!(
                msg.contains("ORACLE LEAK") && (msg.contains("kind=post.react") || msg.contains("kind=post.unreact")),
                "SharedSplitPostTarget caught for another reason: {msg}"
            );
        }
    }
    for plant in [Plant::PreJoinAsideShown, Plant::ClearedSearchShown] {
        match run_nc(plant) {
            Ok(()) => panic!("negative control {plant:?} was explained by a listed entry"),
            Err(e) => {
                let msg = e.to_string();
                assert!(
                    msg.contains("unclassified_read_drift"),
                    "negative control {plant:?} failed for another reason: {msg}"
                );
            }
        }
    }
    // Review r4 high 5: a queued ping cancelled before its delivery, planted between two steps,
    // must be caught by the row tracking (a `Deliver` used to see only rows still pending).
    let run_notif = |plant: Plant| -> Result<(), TestCaseError> {
        LOCAL_DRIFT.with(|cell| {
            *cell.borrow_mut() = Some(Arc::new(DriftTracker::load().expect("load fixtures/access/known_drift.json")))
        });
        PLANT.with(|p| p.set(plant));
        let out = run_case(&notification_spec(), &AtomicU64::new(0), &AtomicU64::new(0));
        PLANT.with(|p| p.set(Plant::None));
        out
    };
    if let Err(e) = run_notif(Plant::None) {
        panic!("the notification case must pass with no plant: {e}");
    }
    match run_notif(Plant::PrematureCancel) {
        Ok(()) => panic!("negative control PrematureCancel was not caught"),
        Err(e) => {
            let msg = e.to_string();
            assert!(msg.contains("notify_delivery_set_mismatch"), "PrematureCancel caught for another reason: {msg}");
        }
    }
    // Review r4 high 7: the channel page is compared both ways. A page that shows a private
    // message, or omits a visible one, must be caught: before, the page was only compared against
    // itself across a rebuild, so an always-empty or consistently-leaking page passed.
    let run_page = |plant: Plant| -> Result<(), TestCaseError> {
        LOCAL_DRIFT.with(|cell| {
            *cell.borrow_mut() = Some(Arc::new(DriftTracker::load().expect("load fixtures/access/known_drift.json")))
        });
        PLANT.with(|p| p.set(plant));
        let out = run_case(&page_spec(), &AtomicU64::new(0), &AtomicU64::new(0));
        PLANT.with(|p| p.set(Plant::None));
        out
    };
    if let Err(e) = run_page(Plant::None) {
        panic!("the page case must pass with no plant: {e}");
    }
    for (plant, signature) in
        [(Plant::PageShowsPrivate, "messages::list returned"), (Plant::PageOmitsVisible, "messages::list omitted")]
    {
        match run_page(plant) {
            Ok(()) => panic!("page plant {plant:?} was not caught"),
            Err(e) => {
                let msg = e.to_string();
                assert!(msg.contains(signature), "page plant {plant:?} failed for another reason: {msg}");
            }
        }
    }
    // Review r4 high 4, negative control 1, asked of the classifier itself (1a review r4 Opus low
    // 2): a level-1 device whose account needs identity level 2 is refused `upgrade_required` by
    // the reference, and an acceptance of it is nobody's listed entry. The acceptance is
    // synthesized, not today's ingest, which refuses it too since I3u (asked below).
    {
        let mut h = WorldHarness::new(&InitConfig {
            seed: 0x000A_CCE5_51A0_0006,
            d_is_admin: false,
            has_guest_c: false,
            follow_b_to_a: false,
            open_restore_early: false,
            build_deep_thread: false,
            identity_level: true,
        });
        let (channel, scope) = h.channels[2].clone();
        let now = h.now;
        let alpha = h.accounts[0].id.clone();
        let member = h.accounts[0].members[0].clone();
        let device = h.accounts[0].devices[0].0.clone();
        let fresh = h.next_id(90);
        let mut send = make_op(
            h.next_id(91),
            "message.send",
            &scope,
            Some(&fresh),
            now,
            5,
            1,
            json!({"channel_id": channel, "authors": [member], "text": "below the level", "entities": [],
                   "attachments": []}),
        );
        send.account_id = Some(alpha);
        send.device_id = Some(device);
        let w = h.world_snapshot();
        let device_subject = h.device_subject(0, 0);
        let rf = ref_sig(&judge_write(&w, &device_subject, &send, Mode::Live, now));
        assert_eq!(rf.0, "upgrade_required", "the reference refuses the device below its level: {rf:?}");
        let below = h.below_level_answers(&w, &device_subject, &send, Mode::Live);
        assert_eq!(ack_sig(&below[0].below), rf, "the server refuses it in the same words");
        assert_eq!(below[0].at_level.error, None, "and takes it from a device at the level");
        let accepted: Sig = ("ok".into(), String::new(), false, None);
        assert_eq!(
            classify_answer_drift(&w, &device_subject, &send, &accepted, &rf, now, Mode::Live),
            None,
            "an acceptance below the identity level is nobody's listed entry"
        );
        assert_eq!(
            classify_answer_drift(&w, &h.owner_subject(0), &send, &accepted, &rf, now, Mode::Live),
            Some("d454_guest_or_history_drift"),
            "the owner-subject judgement is what the old classifier filed"
        );
    }
    // Review r4 high 4, negative control 2: a restore replay judged live. This op is preserved in
    // an open window, so its replay is admitted while its live answer holds it. A classifier that
    // always judged live hands the live answer to D-454's legacy-floor world; judged with the mode
    // the op came in with, no entry explains it.
    {
        let mut h = WorldHarness::new(&InitConfig {
            seed: 0x000A_CCE5_51A0_0005,
            d_is_admin: false,
            has_guest_c: false,
            follow_b_to_a: false,
            open_restore_early: true,
            build_deep_thread: false,
            identity_level: false,
        });
        let (channel, scope) = h.channels[2].clone();
        let now = h.now;
        let bravo = h.accounts[1].id.clone();
        let member = h.accounts[1].members[0].clone();
        let device = h.accounts[1].devices[0].0.clone();
        let fresh = h.next_id(90);
        let mut reply = make_op(
            h.next_id(91),
            "message.send",
            &scope,
            Some(&fresh),
            now,
            5,
            1,
            json!({"channel_id": channel, "authors": [member], "text": "offline reply", "entities": [],
                   "attachments": [], "reply_to": h.next_id(92).as_str()}),
        );
        reply.account_id = Some(bravo.clone());
        reply.device_id = Some(device);
        reply.occurred_at = Some(now - 10);
        let w = h.world_snapshot();
        let subj = h.device_subject(1, 0);
        let live = judge_write(&w, &subj, &reply, Mode::Live, now);
        let replay = judge_write(&w, &subj, &reply, Mode::Replay, now);
        assert!(replay.is_allowed() && !live.is_allowed(), "live={live} replay={replay}");
        let (srv, rf) = (ref_sig(&live), ref_sig(&replay));
        assert_eq!(
            classify_answer_drift(&w, &subj, &reply, &srv, &rf, now, Mode::Live),
            Some("d454_guest_or_history_drift"),
            "the live-only judgement is what the old classifier filed"
        );
        assert_eq!(
            classify_answer_drift(&w, &subj, &reply, &srv, &rf, now, Mode::Replay),
            None,
            "a replay judged live is nobody's listed entry"
        );
    }
}

#[test]
fn access_differential_matches_reference() {
    let cases = configured_cases();
    let seed = seed_override().unwrap_or(ACCESS_SEED);
    eprintln!("access_differential: ACCESS_SEED={seed} (0x{seed:X}) ACCESS_CASES={cases}");
    // ACCESS.md §6.1: fixed seed, bounded shrinking (verdict is fixed before shrinking starts), and
    // failure persistence into the regression file holding the pre-shrink seed.
    let cfg = PropConfig {
        cases,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(seed),
        max_shrink_iters: 100,
        max_shrink_time: 60_000,
        failure_persistence: Some(Box::new(FileFailurePersistence::WithSource("proptest-regressions"))),
        source_file: Some("crates/chorus-server/tests/access_differential.rs"),
        ..PropConfig::default()
    };
    let case_num = AtomicU64::new(0);
    let steps = AtomicU64::new(0);
    let started = Instant::now();
    run_case(&baseline_drift_spec(), &case_num, &steps).expect("baseline_drift_spec failed");
    let collected = std::cell::RefCell::new(Vec::with_capacity(cases as usize + 8));
    let mut gen_runner = TestRunner::new(cfg.clone());
    gen_runner
        .run(&spec_strategy(), |spec| {
            collected.borrow_mut().push(spec);
            Ok(())
        })
        .expect("generate access_differential specs");
    let collected = collected.into_inner();
    let workers = std::thread::available_parallelism().map(usize::from).unwrap_or(4).clamp(1, 6);
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    let first_err = std::sync::Mutex::new(None::<TestCaseError>);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    if first_err.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= collected.len() {
                        break;
                    }
                    if let Err(err) = run_case(&collected[idx], &case_num, &steps) {
                        let mut guard = first_err.lock().unwrap_or_else(|e| e.into_inner());
                        if guard.is_none() {
                            *guard = Some(err);
                        }
                        break;
                    }
                }
            });
        }
    });
    let res = if first_err.into_inner().unwrap_or_else(|e| e.into_inner()).is_some() {
        TestRunner::new(cfg).run(&spec_strategy(), |spec| run_case(&spec, &case_num, &steps))
    } else {
        Ok(())
    };
    let elapsed = started.elapsed();
    let total_steps = steps.load(Ordering::Relaxed).max(1);
    let us_per_step = elapsed.as_secs_f64() * 1_000_000.0 / (total_steps as f64);
    eprintln!(
        "access_differential: seed={seed} cases={cases} steps={total_steps} elapsed_ms={} us_per_step={us_per_step:.1} hits={:?}",
        elapsed.as_millis(),
        drift().snapshot_hits()
    );
    if let Err(e) = res {
        panic!("access_differential failed (ACCESS_SEED={seed}): {e}");
    }
    let probes = LEVEL_PROBES.each_ref().map(|n| n.load(Ordering::Relaxed));
    eprintln!("access_differential: level probes passed={} refused={}", probes[0], probes[1]);
    assert!(probes.iter().all(|n| *n > 0), "the level gate was asked of both kinds of op: {probes:?}");
    // The stale-entry check is the default seed's contract (the gate and `--quick` runs); another
    // seed (the nightly's) samples other worlds and need not meet every listed difference.
    if seed_override().is_none()
        && let Err(msg) = drift().assert_no_stale("differential")
    {
        panic!("{msg}");
    }
}

/// Deterministic differential regression for I3f: exercises `replaced`, `shared`, `ended`, bounded
/// remaps, and `remap.reverse` directly through `WorldHarness` across writes, reads, search, and
/// notifications, verifying zero unlisted drift against `World::from_log`.
#[test]
fn reg_i3f_remaps_in_differential_agree_with_reference() {
    let spec = TestCaseSpec {
        init: InitConfig {
            seed: 0x13f_0001,
            d_is_admin: false,
            has_guest_c: true,
            follow_b_to_a: true,
            open_restore_early: false,
            build_deep_thread: false,
            identity_level: false,
        },
        steps: vec![
            // Switch alpha to m1, remap m0 -> m1 (replaced, active unbounded), write & read in DM
            GenStep::FrontSwitch { actor: 0, member_sel: 1, clear: false },
            GenStep::Remap { actor: 0, mode: 0, from_idx: 0, to_idx: 1, temporal: 0 },
            GenStep::SendMessage {
                actor: 0,
                dev: 0,
                ch: 3,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: true,
            },
            GenStep::SendMessage {
                actor: 1,
                dev: 0,
                ch: 3,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            GenStep::SendMessage {
                actor: 0,
                dev: 0,
                ch: 0,
                vis: MsgVis::MembersGroupOrFirst,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            GenStep::DeliverAndAdvance { dt_ms: 5_000, deliver: true },
            // Reverse the remap, write & deliver again
            GenStep::RemapReverse { actor: 0, which: 0, reversed: true },
            GenStep::SendMessage {
                actor: 0,
                dev: 0,
                ch: 3,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            // Bounded active shared remap + expired bounded remap + ended remap
            GenStep::Remap { actor: 0, mode: 2, from_idx: 0, to_idx: 1, temporal: 1 },
            GenStep::Remap { actor: 2, mode: 0, from_idx: 0, to_idx: 1, temporal: 2 },
            GenStep::Remap { actor: 0, mode: 5, from_idx: 0, to_idx: 1, temporal: 0 },
            GenStep::SendMessage {
                actor: 1,
                dev: 0,
                ch: 3,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            GenStep::DeliverAndAdvance { dt_ms: 5_000, deliver: true },
        ],
    };
    let case_num = AtomicU64::new(0);
    let steps = AtomicU64::new(0);
    run_case(&spec, &case_num, &steps).expect("I3f remap differential regression failed");
}

/// I3f r2 (F9): a differential run across a remap's `until_at`. Alpha fronts m0 and writes a
/// message whose audience is m1; then m1 → m0 (`replaced`) holds for 2.5 s of the run's clock. The
/// server and the reference are compared on both sides of the bound by the time-exact readers
/// (`CurrentView::new_at` for every account and message, the write probes, the notification
/// checks, delivery at the run's clock). The REST reads of the ordinary read matrix judge at the
/// wall clock, which is past the bound from the start, so they are not run once the bounded remap
/// exists; the generator keeps its windows on one side of both clocks for that reason. The run
/// checks that the bound changes the reference's answer, so the crossing is not vacuous.
#[test]
fn reg_i3f_a_run_across_until_at_agrees_with_reference_on_both_sides() {
    let init = InitConfig {
        seed: 0x13f_0002,
        d_is_admin: false,
        has_guest_c: true,
        follow_b_to_a: true,
        open_restore_early: false,
        build_deep_thread: false,
        identity_level: false,
    };
    let run = || -> Result<(), TestCaseError> {
        let mut h = WorldHarness::new(&init);
        let steps = [
            GenStep::FrontSwitch { actor: 0, member_sel: 0, clear: false },
            GenStep::SendMessage {
                actor: 0,
                dev: 0,
                ch: 0,
                vis: MsgVis::MembersGroupOrFirst,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            GenStep::SendMessage {
                actor: 1,
                dev: 0,
                ch: 3,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: true,
            },
        ];
        let mut audience_msg = None;
        for (idx, step) in steps.iter().enumerate() {
            let before = h.messages.len();
            h.run_step(step, idx)?;
            if idx == 1 {
                audience_msg = h.messages.get(before).map(|m| m.id.clone());
            }
        }
        let audience_msg = audience_msg.expect("alpha's message to m1 is accepted");
        let (m0, m1) = (h.accounts[0].members[0].clone(), h.accounts[0].members[1].clone());
        let rid = h.next_id(88);
        let scope = format!("account:{}", h.accounts[0].id);
        let until = h.now + 2_500;
        let payload = json!({
            "effective_at": h.now - 10_000,
            "until_at": until,
            "scope": "partial",
            "entries": [{
                "id": "e1", "from": [m1], "to": [m0], "mode": "replaced",
                "past": "keep", "counts": "split", "handles": "keep",
            }],
        });
        let op = h.next_op(0, 0, "remap.create", &scope, Some(&rid), payload);
        let step_idx = steps.len();
        assert!(h.submit_op_and_compare(0, 0, op, false, step_idx)?, "the bounded remap is accepted");
        h.remaps.push((0, rid));
        let alpha = h.owner_subject(0);
        let mut seen = Vec::new();
        for (side, step_idx) in [("before until_at", step_idx + 1), ("after until_at", step_idx + 2)] {
            if side == "after until_at" {
                h.now = until + 1_000;
            }
            assert_eq!(side == "before until_at", h.now < until);
            let w = h.world_snapshot();
            seen.push(can(&w, &alpha, Action::Find, &Object::Message(audience_msg.clone()), h.now).is_allowed());
            h.check_time_exact_reads(step_idx)?;
            let all: BTreeSet<String> = h.messages.iter().map(|m| m.id.clone()).collect();
            let chs: BTreeSet<String> = h.channels.iter().map(|(c, _)| c.clone()).collect();
            h.check_write_probes(&chs, &all, step_idx)?;
            let now = h.now;
            db_op(&h.env, |conn| chorus_server::activity::process_due(conn, now).unwrap());
            h.check_notifications(step_idx, false)?;
        }
        assert_eq!(seen, [true, false], "m1's audience reaches alpha's front (m0) only while m1 → m0 holds");
        Ok(())
    };
    run().expect("I3f crossing-until_at differential failed");
}

/// R2c: chat exclusions agree with the reference across a partial duplicated list, `null` and
/// `[]` resets, a thread inheriting its parent channel, and an Equivalent `inseparable` class.
#[test]
fn reg_r2c_chat_exclusions_match_reference() {
    let spec = TestCaseSpec {
        init: InitConfig {
            seed: 0x2c_0001,
            d_is_admin: false,
            has_guest_c: true,
            follow_b_to_a: false,
            open_restore_early: false,
            build_deep_thread: false,
            identity_level: false,
        },
        steps: vec![
            // A known foreign member anywhere in the list refuses the entire pref.
            GenStep::ChatExclusion { actor: 0, ch: 2, mode: 4 },
            // Alpha fronts m_a1.
            GenStep::FrontSwitch { actor: 0, member_sel: 0, clear: false },
            // Equivalent m_a1 <-> m_a2: exclusions close over it (the second step writes the row).
            GenStep::Relation { actor: 0, template: 2, from_idx: 0, to_idx: 1, effect: 0 },
            GenStep::Relation { actor: 0, template: 2, from_idx: 0, to_idx: 1, effect: 0 },
            // A partial, duplicated exclusion on shared #open (ch index 2).
            GenStep::ChatExclusion { actor: 0, ch: 2, mode: 1 },
            GenStep::SendMessage {
                actor: 1,
                dev: 0,
                ch: 2,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            // A thread under the seeded message inherits #open's exclusion; its own adds the same.
            GenStep::CreateThread { actor: 0, msg: 0 },
            GenStep::ChatExclusion { actor: 0, ch: 5, mode: 1 },
            GenStep::SendMessage {
                actor: 1,
                dev: 0,
                ch: 5,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            // null clears #open only; the thread's own exclusion keeps it hidden until [] clears it.
            GenStep::ChatExclusion { actor: 0, ch: 2, mode: 2 },
            GenStep::SendMessage {
                actor: 1,
                dev: 0,
                ch: 2,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            GenStep::SendMessage {
                actor: 1,
                dev: 0,
                ch: 5,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            GenStep::ChatExclusion { actor: 0, ch: 5, mode: 3 },
            GenStep::SendMessage {
                actor: 1,
                dev: 0,
                ch: 5,
                vis: MsgVis::All,
                with_blob: false,
                with_poll: false,
                reply_to: None,
                forward_of: None,
                mention_member: false,
            },
            GenStep::DeliverAndAdvance { dt_ms: 5_000, deliver: true },
        ],
    };
    let case_num = AtomicU64::new(0);
    let steps = AtomicU64::new(0);
    run_case(&spec, &case_num, &steps).expect("R2c chat exclusion differential regression failed");
}

impl WorldHarness {
    /// The read matrix's time-exact half at the run's clock: every account's `CurrentView`
    /// (`new_at(self.now)`) on every message against the reference's `Find`, classified as the
    /// matrix classifies it.
    fn check_time_exact_reads(&mut self, step_idx: usize) -> Result<(), TestCaseError> {
        let w = self.world_snapshot();
        let msgs: Vec<String> = self.messages.iter().map(|m| m.id.clone()).collect();
        db_op(&self.env, |conn| -> Result<(), TestCaseError> {
            for a_idx in 0..self.accounts.len() {
                let acct = &self.accounts[a_idx].id;
                let subj = self.owner_subject(a_idx);
                let p = ServerPrincipal::owner(acct);
                for mid in &msgs {
                    let ref_find = can(&w, &subj, Action::Find, &Object::Message(mid.clone()), self.now);
                    let srv = CurrentView::new_at(conn, &p, self.now).unwrap().message(mid).unwrap();
                    if srv != ref_find.is_allowed() {
                        handle_drift(
                            classify_read_drift(&w, acct, mid, srv, ref_find.is_allowed(), true, self.now),
                            "differential",
                            &format!("CurrentView::message at {} acct={acct} msg={mid} srv={srv}", self.now),
                            None,
                            Some(&ref_find),
                            self.seed,
                            step_idx,
                        )?;
                    }
                }
            }
            Ok(())
        })
    }
}

/// Proptest differential check with `Remap` and `RemapReverse` steps mixed into generated logs
/// (I3f, D-443): verifies `World::from_log` and the server agree across random remap sequences.
#[test]
fn access_differential_with_remaps_matches_reference() {
    let cases = configured_cases().min(12);
    let seed: u64 = 0x13f_acce_5501;
    let cfg = PropConfig {
        cases,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(seed),
        max_shrink_iters: 30,
        max_shrink_time: 15_000,
        failure_persistence: None,
        ..PropConfig::default()
    };
    let remap_spec = (
        (any::<u64>(), any::<bool>(), any::<bool>(), any::<bool>(), Just(false), Just(false)),
        prop::collection::vec(step_strategy_with_remaps(), 12..=20),
    )
        .prop_map(
            |((seed, d_is_admin, has_guest_c, follow_b_to_a, open_restore_early, build_deep_thread), steps)| {
                TestCaseSpec {
                    init: InitConfig {
                        seed,
                        d_is_admin,
                        has_guest_c,
                        follow_b_to_a,
                        open_restore_early,
                        build_deep_thread,
                        identity_level: false,
                    },
                    steps,
                }
            },
        );
    let case_num = AtomicU64::new(0);
    let steps = AtomicU64::new(0);
    let mut runner = TestRunner::new(cfg);
    if let Err(e) = runner.run(&remap_spec, |spec| run_case(&spec, &case_num, &steps)) {
        panic!("access_differential_with_remaps failed: {e}");
    }
}

/// The templates a generated [`GenStep::Relation`] writes (R2a2, D-540).
const RELATION_TEMPLATES: [&str; 3] = ["dual", "overseer", "equivalent"];

/// R2a2: with `ident4` on, the server (its loader of types, rows and ends, the positive fast path,
/// the purpose pools) and the reference evaluator (the same rows through `device_config`) agree on
/// every gate over generated worlds holding Dual, Overseer and Equivalent rows with `see`, `act`,
/// `see_messages` and `present` overrides, deletes, foreign writes and remaps beside them.
#[test]
fn access_differential_with_relations_matches_reference() {
    let cases = configured_cases().min(12);
    let seed: u64 = 0x2a2_acce_5502;
    let cfg = PropConfig {
        cases,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(seed),
        max_shrink_iters: 30,
        max_shrink_time: 15_000,
        failure_persistence: None,
        ..PropConfig::default()
    };
    let spec = (
        (any::<u64>(), any::<bool>(), any::<bool>(), any::<bool>()),
        prop::collection::vec(step_strategy_with_relations(), 12..=20),
    )
        .prop_map(|((seed, d_is_admin, has_guest_c, follow_b_to_a), steps)| TestCaseSpec {
            init: InitConfig {
                seed,
                d_is_admin,
                has_guest_c,
                follow_b_to_a,
                open_restore_early: false,
                build_deep_thread: false,
                identity_level: false,
            },
            steps,
        });
    let case_num = AtomicU64::new(0);
    let steps = AtomicU64::new(0);
    let mut runner = TestRunner::new(cfg);
    if let Err(e) = runner.run(&spec, |spec| run_case(&spec, &case_num, &steps)) {
        panic!("access_differential_with_relations failed: {e}");
    }
}

/// R2b: every explicit condition-id kind follows the same ownership rule on
/// server ingest and the independent access evaluator, including under `not`.
#[test]
fn access_differential_condition_ids_and_time_rules() {
    let init = InitConfig {
        seed: 0x0012_b200,
        d_is_admin: false,
        has_guest_c: true,
        follow_b_to_a: false,
        open_restore_early: false,
        build_deep_thread: false,
        identity_level: false,
    };
    let mut h = WorldHarness::new(&init);
    let a = h.accounts[0].id.clone();
    let c = h.accounts[2].id.clone();
    let member = h.accounts[0].members[0].clone();
    let other = h.accounts[2].members[0].clone();
    let group = h.accounts[0].sub_group.clone().unwrap();
    let layer = h.next_id(89);
    h.apply_seed_op(
        2,
        "front.layer",
        &format!("account:{c}"),
        Some(&c),
        json!({"layer_id":layer,"name":"Quiet","level":4}),
    );
    let cases = [
        (0, json!({"present":{"who":{"member":other}}}), false),
        (2, json!({"not":{"present":{"who":{"group":group}}}}), false),
        (0, json!({"present":{"who":"anyone","front":c}}), false),
        (0, json!({"present":{"who":"anyone","layers":[layer]}}), false),
        (0, json!({"present":{"who":{"member":member}}}), true),
        (0, json!({"present":{"who":"anyone","front":a,"layers":["front"]}}), true),
        (0, json!({"present":{"who":{"member":det_id(89,9999)}}}), true),
    ];
    for (i, (actor, condition, expected)) in cases.into_iter().enumerate() {
        let account = h.accounts[actor].id.clone();
        let row = h.next_id(89);
        let mut op = h.next_op(
            actor,
            0,
            "relationship.set",
            &format!("account:{account}"),
            Some(&row),
            json!({"condition":condition}),
        );
        op.v = 2;
        let world = h.world_snapshot();
        let subject = h.device_subject(actor, 0);
        let reference = judge_write(&world, &subject, &op, Mode::Live, h.now);
        let session = h.session(&account, &h.accounts[actor].devices[0].0, h.now);
        let (ack, accepted) = db_op(&h.env, |conn| ingest::accept(conn, &session, op, h.now, false).unwrap());
        assert_eq!(reference.is_allowed(), expected, "reference case {i}: {reference:?}");
        assert_eq!(ack.error.is_none(), expected, "server case {i}: {ack:?}");
        if let Some(accepted) = accepted {
            h.record_accepted(&accepted);
        }
    }
    // F4: A defines its own named front whose id equals C's account id; the reference and server
    // both allow the condition naming it (own front wins over another account's Body), while a
    // front only C owns stays refused.
    h.apply_seed_op(0, "front.define", &format!("account:{a}"), Some(&c), json!({"name":"Borrowed front"}));
    let own_front = h.next_id(89);
    h.apply_seed_op(2, "front.define", &format!("account:{c}"), Some(&own_front), json!({"name":"C own"}));
    for (i, (condition, expected)) in [
        (json!({"present":{"who":"anyone","front":c}}), true),
        (json!({"present":{"who":"anyone","front":own_front}}), false),
    ]
    .into_iter()
    .enumerate()
    {
        let row = h.next_id(89);
        let mut op =
            h.next_op(0, 0, "relationship.set", &format!("account:{a}"), Some(&row), json!({"condition":condition}));
        op.v = 2;
        let world = h.world_snapshot();
        let reference = judge_write(&world, &h.owner_subject(0), &op, Mode::Live, h.now);
        let session = h.session(&a, &h.accounts[0].devices[0].0, h.now);
        let (ack, accepted) = db_op(&h.env, |conn| ingest::accept(conn, &session, op, h.now, false).unwrap());
        assert_eq!(reference.is_allowed(), expected, "collision reference case {i}: {reference:?}");
        assert_eq!(ack.error.is_none(), expected, "collision server case {i}: {ack:?}");
        if let Some(accepted) = accepted {
            h.record_accepted(&accepted);
        }
    }
    let scope = format!("account:{a}");
    // A separate v1 timezone patch and v2 structural schedule follow the frozen
    // payload catalogue; persisted clocks and offsets must match the reference.
    for (v, payload) in [
        (1, json!({"timezone":"Etc/UTC"})),
        (
            2,
            json!({"time_rules":{"version":1,"tz":"Etc/UTC","transitions":[[0,0]],"covered_until":h.now+40_000_000_000_i64}}),
        ),
    ] {
        let mut op = h.next_op(0, 0, "system.set", &scope, Some(&a), payload);
        op.v = v;
        let world = h.world_snapshot();
        let reference = judge_write(&world, &h.owner_subject(0), &op, Mode::Live, h.now);
        let session = h.session(&a, &h.accounts[0].devices[0].0, h.now);
        let (ack, accepted) = db_op(&h.env, |conn| ingest::accept(conn, &session, op, h.now, false).unwrap());
        assert!(reference.is_allowed(), "{reference:?}");
        assert!(ack.error.is_none(), "{ack:?}");
        h.record_accepted(&accepted.unwrap());
    }
    let world = h.world_snapshot();
    let expected = &world.identity_configs[&a].time_rules;
    db_op(&h.env, |conn| {
        let loaded = chorus_server::access::identity::load(conn, &a, h.now).unwrap();
        assert_eq!(&loaded.config.time_rules, expected);
        assert_eq!(expected.tz, "Etc/UTC");
    });
}

/// I2a2a (D-544): differential test using `World::from_log_with_evidence` — server and reference
/// agree on held remaps (not granting access while held), applied resolutions (granting heir
/// access once applied), and cross-account isolation.
#[test]
fn access_differential_held_evidence_matches_reference() {
    let _g = chorus_server::held::enable_ident3_for_test();
    let init = InitConfig {
        seed: 0x0012_a2a0,
        d_is_admin: false,
        has_guest_c: false,
        follow_b_to_a: false,
        open_restore_early: false,
        build_deep_thread: false,
        identity_level: true,
    };
    let mut h = WorldHarness::new(&init);
    let a = h.accounts[0].id.clone();
    let b = h.accounts[1].id.clone();
    let scope_a = format!("account:{a}");
    let kit = h.accounts[0].members[0].clone();
    let heir = h.accounts[0].members[1].clone();

    let mut on = h.next_op(
        0,
        0,
        "pref.set",
        &scope_a,
        None,
        json!({"device": "", "key": chorus_core::identity::held::HOLDS_ON, "value": true}),
    );
    on.v = 1;
    let mut s0 = h.session(&a, &h.accounts[0].devices[0].0, h.now);
    for c in [chorus_core::sync::CAP_IDENT2, chorus_core::sync::CAP_IDENT3, chorus_core::sync::CAP_IDENT4] {
        if !s0.caps.iter().any(|x| x == c) {
            s0.caps.push(c.to_string());
        }
    }
    let (ack, acc) = db_op(&h.env, |conn| ingest::accept(conn, &s0, on, h.now, false).unwrap());
    assert!(ack.error.is_none(), "{ack:?}");
    h.record_accepted(&acc.unwrap());

    let sw = h.next_op(
        0,
        0,
        "front.switch",
        &scope_a,
        Some(&a),
        json!({"entries": [{"subject_type": "member", "subject_id": kit, "level": "front"}]}),
    );
    let (ack, acc) = db_op(&h.env, |conn| ingest::accept(conn, &s0, sw, h.now, false).unwrap());
    assert!(ack.error.is_none(), "{ack:?}");
    h.record_accepted(&acc.unwrap());

    // Device 1 pushes a late offline remap Kit -> heir (seen_seq = 0 -> held `late`!).
    let rm_id = h.next_id(91);
    let mut rm = h.next_op(
        0,
        1,
        "remap.create",
        &scope_a,
        Some(&rm_id),
        json!({
            "effective_at": h.now - 10_000,
            "scope": "partial",
            "entries": [{"id": "e1", "from": [kit], "to": [heir], "mode": "replaced", "past": "heirs"}]
        }),
    );
    rm.seen_seq = 0;
    let mut s1 = h.session(&a, &h.accounts[0].devices[1].0, h.now);
    for c in [chorus_core::sync::CAP_IDENT2, chorus_core::sync::CAP_IDENT3, chorus_core::sync::CAP_IDENT4] {
        if !s1.caps.iter().any(|x| x == c) {
            s1.caps.push(c.to_string());
        }
    }
    let (ack, acc) = db_op(&h.env, |conn| ingest::accept(conn, &s1, rm, h.now, false).unwrap());
    assert!(ack.error.is_none(), "{ack:?}");
    let rm_acc = acc.unwrap();
    h.record_accepted(&rm_acc);

    let check_agree = |h: &WorldHarness, label: &str, expect_mapped: bool| {
        let srv_lineage = db_op(&h.env, |conn| chorus_server::remap::load(conn, &a).unwrap());
        let held_in = chorus_core::access::reference::HeldInputs { ident3_enabled: true, ..Default::default() };
        let world =
            chorus_core::access::reference::World::from_log_with_evidence(&h.reflog.ops, &h.reflog.facts(), &held_in);
        let ref_lineage = &world.identity_configs[&a].lineage;
        let srv_heirs = chorus_core::identity::lineage::resolve(
            &srv_lineage,
            &kit,
            h.now,
            h.now,
            chorus_core::identity::lineage::Reading::Current,
        )
        .ids;
        let ref_heirs = chorus_core::identity::lineage::resolve(
            ref_lineage,
            &kit,
            h.now,
            h.now,
            chorus_core::identity::lineage::Reading::Current,
        )
        .ids;
        assert_eq!(srv_heirs, ref_heirs, "{label}: server vs reference lineage mismatch");
        if expect_mapped {
            assert_eq!(srv_heirs, vec![heir.clone()], "{label}: heir should resolve once applied");
        } else {
            assert_eq!(srv_heirs, vec![kit.clone()], "{label}: held remap must not map Kit -> heir");
        }
        let srv_b = db_op(&h.env, |conn| chorus_server::remap::load(conn, &b).unwrap());
        let ref_b = &world.identity_configs[&b].lineage;
        assert_eq!(srv_b.remaps.len(), ref_b.remaps.len(), "{label}: unrelated account B unaffected");
    };

    check_agree(&h, "while held", false);

    let mut apply = h.next_op(
        0,
        0,
        "front.review_resolve",
        &scope_a,
        None,
        json!({
            "review_id": chorus_core::identity::held::item_id(&rm_acc.op.id, &chorus_core::identity::held::Part::Whole),
            "resolution": "apply"
        }),
    );
    apply.v = 2;
    let (ack, acc) = db_op(&h.env, |conn| ingest::accept(conn, &s0, apply, h.now, false).unwrap());
    assert!(ack.error.is_none(), "{ack:?}");
    h.record_accepted(&acc.unwrap());
    check_agree(&h, "after apply", true);
}
