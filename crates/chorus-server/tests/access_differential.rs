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
    http_blob_head, make_op, make_session, seed_account, with_savepoint,
};
use chorus_core::access::reference::{
    AccountRecord, Action, Answer, BlobFact, Decision, ErasedKind, Mode, Object, Principal, PurgeFact, Subject, World,
    can, can_read_blob, export_set, judge_write, notify_payload, receives,
};
use chorus_core::op::Op;
use chorus_server::{
    api_data::{self, Principal as ServerPrincipal},
    app, exports, follows, ingest, messages, oplog, project, purge, receipts, reconcile,
    search::{self, MessageQuery},
    search_view::CurrentView,
    spaces, visibility,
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
const DEFAULT_GATE_CASES: u32 = 88;
const DEFAULT_DEBUG_CASES: u32 = 12;

fn configured_cases() -> u32 {
    if let Ok(raw) = std::env::var("ACCESS_CASES")
        && let Ok(n) = raw.trim().parse::<u32>()
    {
        return n.max(1);
    }
    if cfg!(debug_assertions) { DEFAULT_DEBUG_CASES } else { DEFAULT_GATE_CASES }
}

static DRIFT: OnceLock<Arc<DriftTracker>> = OnceLock::new();

fn drift() -> &'static Arc<DriftTracker> {
    DRIFT.get_or_init(|| Arc::new(DriftTracker::load().expect("load fixtures/access/known_drift.json")))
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

#[derive(Clone, Debug)]
struct InitConfig {
    seed: u64,
    d_is_admin: bool,
    has_guest_c: bool,
    follow_b_to_a: bool,
    open_restore_early: bool,
    build_deep_thread: bool,
}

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
        2 => (any::<u8>(), any::<u8>(), prop_oneof![Just(PollOpKind::Vote), Just(PollOpKind::Close), Just(PollOpKind::Nudge)])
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
        1 => (any::<u8>(), any::<u8>(), 0u8..=2).prop_map(|(actor, ch, mode)| GenStep::Lifecycle { actor, ch, mode }),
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

struct WorldHarness {
    env: ServerEnv,
    reflog: RefLog,
    cached_world: Option<World>,
    accounts: Vec<AcctState>,
    sp_internal: String,
    sp_shared: String,
    sp_dm: String,
    channels: Vec<(String, String)>, // (channel_id, scope)
    messages: Vec<MsgMeta>,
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

        let mut reflog = RefLog::default();
        for (id, kind, is_admin) in [
            (&a_id, "system", true),
            (&b_id, "person", false),
            (&c_id, "system", false),
            (&d_id, "person", init.d_is_admin),
        ] {
            reflog.accounts.insert(
                id.clone(),
                AccountRecord {
                    id: id.clone(),
                    exists: true,
                    kind: (*kind).into(),
                    is_admin,
                    suspended: false,
                    needs_ident_level: 0,
                    avatar_blob: None,
                    display_name: None,
                    handle: None,
                },
            );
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
            messages: Vec::new(),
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
        let accepted = db_op(&self.env, |conn| {
            let s = make_session(&acct, &dev, now, 0);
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
                ingest::grant(conn, id, &format!("account:{id}")).unwrap();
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
        self.apply_seed_op(0, "member.create", &a_scope, Some(&m_a1), json!({"name": "AlphaOne"}));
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
        self.accounts[1].members = vec![m_b];

        let m_c1 = self.next_id(20);
        let m_c2 = self.next_id(20);
        self.apply_seed_op(2, "member.create", &c_scope, Some(&m_c1), json!({"name": "CharlieOne"}));
        self.apply_seed_op(2, "member.create", &c_scope, Some(&m_c2), json!({"name": "CharlieTwo"}));
        self.accounts[2].members = vec![m_c1, m_c2];

        let m_d = self.next_id(20);
        self.apply_seed_op(3, "member.create", &d_scope, Some(&m_d), json!({"name": "DeltaSelf"}));
        self.accounts[3].members = vec![m_d];

        // Internal space for Alpha
        let sp_int = self.next_id(30);
        let sc_int = format!("space:{sp_int}");
        db_op(&self.env, |c| ingest::grant(c, &a_id, &sc_int).unwrap());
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
        self.channels.push((ch_int, sc_int.clone()));
        self.channels.push((ch_handover, sc_int));

        // Shared space owned by Alpha; Bravo joins as member; optional Charlie as guest
        let sp_shared = self.next_id(30);
        let sc_shared = format!("space:{sp_shared}");
        db_op(&self.env, |c| {
            ingest::grant(c, &a_id, &sc_shared).unwrap();
            ingest::grant(c, &b_id, &sc_shared).unwrap();
            if init.has_guest_c {
                ingest::grant(c, &c_id, &sc_shared).unwrap();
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
        self.sp_shared = sp_shared;
        self.channels.push((ch_open.clone(), sc_shared.clone()));
        self.channels.push((ch_secret, sc_shared.clone()));

        // DM space Alpha <-> Bravo
        let sp_dm = self.next_id(30);
        let sc_dm = format!("space:{sp_dm}");
        db_op(&self.env, |c| {
            ingest::grant(c, &a_id, &sc_dm).unwrap();
            ingest::grant(c, &b_id, &sc_dm).unwrap();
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

    fn device_subject(&self, idx: usize, dev_idx: usize) -> Subject {
        Subject {
            account: self.accounts[idx].id.clone(),
            principal: Principal::Device { device_id: self.accounts[idx].devices[dev_idx].0.clone(), ident_level: 1 },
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
                            && let Ok(exp_v) = serde_json::to_value(&expected_payload)
                        {
                            // Compare access-bearing payload fields (`text`, kept `reply_as`).
                            if actual_v.get("text") != exp_v.get("text")
                                || (actual_v.get("reply_as").is_some()
                                    && actual_v.get("reply_as") != exp_v.get("reply_as"))
                            {
                                handle_drift(
                                    "notify_payload_mismatch",
                                    "differential",
                                    &format!("payload mismatch for {recipient}: server={actual_v} vs ref={exp_v}"),
                                    Some(src_op),
                                    None,
                                    self.seed,
                                    step_idx,
                                )?;
                            }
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

        // Tier A.4 Hidden == Unknown (§2.3 Oracle Check, every 4th step)
        if step_idx.is_multiple_of(4) {
            self.check_hidden_unknown_oracle(step_idx)?;
        }

        // Tier A.5 Universal notification sanity on active queued/delivered rows
        self.check_notifications(step_idx)?;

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
                let polls: Vec<&MsgMeta> = self.messages.iter().filter(|m| m.has_poll).collect();
                let target = if !polls.is_empty() {
                    polls[(*msg as usize) % polls.len()]
                } else if !self.messages.is_empty() {
                    &self.messages[(*msg as usize) % self.messages.len()]
                } else {
                    return None;
                };
                let a = (*actor as usize) % self.accounts.len();
                let acct_scope = format!("account:{}", self.accounts[a].id);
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
                let op = match mode % 3 {
                    0 => self.next_op(a, 0, "channel.archive", &scope, Some(&ch_id), json!({})),
                    1 => self.next_op(a, 0, "channel.delete", &scope, Some(&ch_id), json!({})),
                    _ => {
                        let dm_id = self.sp_dm.clone();
                        self.next_op(a, 0, "space.delete", &format!("space:{dm_id}"), Some(&dm_id), json!({}))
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
            let (ack, accepted) = db_op(&self.env, |conn| {
                let s = make_session(&acct, &dev_id, now, 0);
                ingest::accept(conn, &s, op.clone(), now, restore_flag).unwrap()
            });
            if accepted.is_some() {
                return Err(TestCaseError::fail(format!(
                    "REPLAYED OP APPLIED AGAIN seed={} step={step_idx}: id={} kind={} replayed kind={}",
                    self.seed, op.id, prior.kind, op.kind
                )));
            }
            if ack.error.is_some() || ack.seq != prior.seq || ack.received_at != prior.received_at {
                return Err(TestCaseError::fail(format!(
                    "REPLAYED OP ACK MISMATCH seed={} step={step_idx}: id={} ack={ack:?} prior={prior:?}",
                    self.seed, op.id
                )));
            }
            return Ok(false);
        }
        let w = self.world_snapshot();
        let subj = self.device_subject(actor, dev);
        let mode = if restore_flag { Mode::Replay } else { Mode::Live };
        let ref_ans = judge_write(&w, &subj, &op, mode, now);

        let (ack, accepted) = db_op(&self.env, |conn| {
            let s = make_session(&acct, &dev_id, now, 0);
            ingest::accept(conn, &s, op.clone(), now, restore_flag).unwrap()
        });

        let srv_ok = ack.error.is_none();
        let ref_ok = ref_ans.is_allowed();
        let ref_pending = matches!(ref_ans.decision, Decision::Pending { .. });
        let srv_retry = ack.error.as_ref().is_some_and(|e| e.retry);
        let srv_code = ack.error.as_ref().map(|e| e.code.as_str()).unwrap_or("ok");

        // Compare server decision vs reference decision carefully
        if srv_ok != ref_ok {
            let drift_tag = classify_write_drift(&op, srv_ok, srv_code, srv_retry, &ref_ans, ref_pending);
            if let Some(id) = drift_tag {
                handle_drift(
                    id,
                    "differential",
                    &format!(
                        "write mismatch for {} `{}` scope={} srv=(ok={srv_ok}, code={srv_code}, retry={srv_retry}, msg={:?}) ref={:?}",
                        acct,
                        op.kind,
                        op.scope,
                        ack.error.as_ref().map(|e| &e.message),
                        ref_ans.decision
                    ),
                    Some(&op),
                    Some(&ref_ans),
                    self.seed,
                    step_idx,
                )?;
            } else {
                return Err(TestCaseError::fail(format!(
                    "UNLISTED WRITE MISMATCH seed={} step={step_idx}: actor={acct} kind={} scope={} entity={:?} srv_ack={ack:?} ref={ref_ans:#?}",
                    self.seed, op.kind, op.scope, op.entity_id
                )));
            }
        } else if !srv_ok && (srv_retry != ref_pending) {
            let drift_tag = classify_hold_drift(&op, srv_code, srv_retry, &ref_ans);
            if let Some(id) = drift_tag {
                handle_drift(
                    id,
                    "differential",
                    &format!(
                        "hold vs deny mismatch kind={} srv=({srv_code}, retry={srv_retry}) ref={:?}",
                        op.kind, ref_ans.decision
                    ),
                    Some(&op),
                    Some(&ref_ans),
                    self.seed,
                    step_idx,
                )?;
            } else {
                return Err(TestCaseError::fail(format!(
                    "UNLISTED HOLD MISMATCH seed={} step={step_idx}: kind={} srv_ack={ack:?} ref={ref_ans:#?}",
                    self.seed, op.kind,
                )));
            }
        }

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
        let msg_list: Vec<String> = if full {
            self.messages.iter().map(|m| m.id.clone()).collect()
        } else {
            touched_msgs.iter().cloned().collect()
        };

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

                    let srv_one = messages::one(conn, &owner_p, mid).unwrap().is_some();
                    let srv_tok_one = messages::one(conn, &tok_p, mid).unwrap().is_some();
                    let mut cv = CurrentView::new(conn, &owner_p).unwrap();
                    let srv_cv = cv.message(mid).unwrap();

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
                                "CurrentView::message mismatch acct={acct} msg={mid} srv={srv_cv} ref_find={}",
                                ref_find.is_allowed()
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

        for a_idx in [1usize, 2, 3] {
            let subj = self.device_subject(a_idx, 0);
            let acct = self.accounts[a_idx].id.clone();
            let dev = self.accounts[a_idx].devices[0].0.clone();

            for mid in &probe_msgs {
                let Some(meta) = self.messages.iter().find(|m| &m.id == mid) else { continue };
                for kind in ["message.edit", "message.delete", "reaction.add"] {
                    counter += 1;
                    let op_id = det_id(120, (step_idx as u64) * 10_000 + counter);
                    let payload = match kind {
                        "message.edit" => json!({"text": "probe", "entities": []}),
                        "message.delete" => json!({}),
                        _ => {
                            json!({"target_type": "message", "target_id": mid, "emoji": "👍", "member_id": self.accounts[a_idx].members[0]})
                        }
                    };
                    let entity = if kind == "reaction.add" { None } else { Some(mid.as_str()) };
                    let probe = make_op(op_id, kind, &meta.scope, entity, now, (counter % 60_000) as u16, 77, payload);
                    let ref_ans = judge_write(&w, &subj, &probe, Mode::Live, now);
                    let srv_ack = db_op(&self.env, |conn| {
                        with_savepoint(conn, "probe_sp", || {
                            let s = make_session(&acct, &dev, now, 0);
                            ingest::accept(conn, &s, probe.clone(), now, false).unwrap().0
                        })
                    });
                    if srv_ack.error.is_none() != ref_ans.is_allowed() {
                        let tag = classify_write_drift(
                            &probe,
                            srv_ack.error.is_none(),
                            srv_ack.error.as_ref().map(|e| e.code.as_str()).unwrap_or("ok"),
                            srv_ack.error.as_ref().is_some_and(|e| e.retry),
                            &ref_ans,
                            matches!(ref_ans.decision, Decision::Pending { .. }),
                        );
                        if let Some(id) = tag {
                            handle_drift(
                                id,
                                "differential",
                                &format!(
                                    "probe mismatch acct={acct} kind={kind} msg={mid} srv={srv_ack:?} ref={:?}",
                                    ref_ans.decision
                                ),
                                Some(&probe),
                                Some(&ref_ans),
                                self.seed,
                                step_idx,
                            )?;
                        } else {
                            return Err(TestCaseError::fail(format!(
                                "UNLISTED PROBE MISMATCH seed={} step={step_idx}: acct={acct} kind={kind} msg={mid} srv={srv_ack:?} ref={ref_ans:#?}",
                                self.seed
                            )));
                        }
                    }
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
                let srv_ack = db_op(&self.env, |conn| {
                    with_savepoint(conn, "probe_send_sp", || {
                        let s = make_session(&acct, &dev, now, 0);
                        ingest::accept(conn, &s, probe.clone(), now, false).unwrap().0
                    })
                });
                if srv_ack.error.is_none() != ref_ans.is_allowed() {
                    let tag = classify_write_drift(
                        &probe,
                        srv_ack.error.is_none(),
                        srv_ack.error.as_ref().map(|e| e.code.as_str()).unwrap_or("ok"),
                        srv_ack.error.as_ref().is_some_and(|e| e.retry),
                        &ref_ans,
                        matches!(ref_ans.decision, Decision::Pending { .. }),
                    );
                    if let Some(id) = tag {
                        handle_drift(
                            id,
                            "differential",
                            "probe channel send mismatch",
                            Some(&probe),
                            Some(&ref_ans),
                            self.seed,
                            step_idx,
                        )?;
                    } else {
                        return Err(TestCaseError::fail(format!(
                            "UNLISTED SEND PROBE MISMATCH seed={} step={step_idx}: acct={acct} ch={cid} srv={srv_ack:?} ref={ref_ans:#?}",
                            self.seed
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    /// Tier A.4: Hidden == Unknown (§2.3 Oracle Check), rotating write kinds every 4 steps
    /// (excluding the 3 documented §2.3 oracle checks where in-space pending applies vs unknown).
    fn check_hidden_unknown_oracle(&mut self, step_idx: usize) -> Result<(), TestCaseError> {
        let w = self.world_snapshot();
        let now = self.now;
        let actor_idx = 2; // Charlie (guest or outsider)
        let acct = &self.accounts[actor_idx].id;
        let dev = &self.accounts[actor_idx].devices[0].0;
        let mem = &self.accounts[actor_idx].members[0];
        let subj = self.owner_subject(actor_idx);

        // Find any message authored by someone else that Charlie cannot `Exist`-see (truly hidden
        // by view/aside/history/ancestry, not merely soft-deleted in an open channel).
        let hidden_msg = self.messages.iter().find(|m| {
            m.author != *acct && !can(&w, &subj, Action::Exist, &Object::Message(m.id.clone()), now).is_allowed()
        });
        let Some(hm) = hidden_msg else { return Ok(()) };

        let unknown_id = det_id(200, (step_idx as u64) * 97 + 1);
        let shared_scope = format!("space:{}", self.sp_shared);
        let open_ch = self.channels.iter().find(|(_, sc)| sc == &shared_scope).map(|(c, _)| c.as_str()).unwrap_or("");

        // Rotate across §2.3 write kinds: message.edit, message.delete, reaction.add, message.pin,
        // message.restore, message.poll_close, message.send (reply_to / forward_of_id).
        let rot = (step_idx / 4) % 6;
        let (kind, scope_h, ent_h, pay_h, scope_u, ent_u, pay_u) = match rot {
            0 => (
                "message.edit",
                hm.scope.clone(),
                Some(hm.id.clone()),
                json!({"text": "oracle", "entities": []}),
                hm.scope.clone(),
                Some(unknown_id.clone()),
                json!({"text": "oracle", "entities": []}),
            ),
            1 => (
                "message.delete",
                hm.scope.clone(),
                Some(hm.id.clone()),
                json!({}),
                hm.scope.clone(),
                Some(unknown_id.clone()),
                json!({}),
            ),
            2 => (
                "reaction.add",
                hm.scope.clone(),
                None,
                json!({"target_type": "message", "target_id": hm.id, "emoji": "🔥", "member_id": mem}),
                hm.scope.clone(),
                None,
                json!({"target_type": "message", "target_id": unknown_id, "emoji": "🔥", "member_id": mem}),
            ),
            3 => (
                "message.pin",
                hm.scope.clone(),
                Some(hm.id.clone()),
                json!({}),
                hm.scope.clone(),
                Some(unknown_id.clone()),
                json!({}),
            ),
            4 => (
                "message.send",
                shared_scope.clone(),
                Some(det_id(201, step_idx as u64)),
                json!({"channel_id": open_ch, "authors": [mem], "text": "rep", "entities": [], "reply_to": hm.id}),
                shared_scope.clone(),
                Some(det_id(202, step_idx as u64)),
                json!({"channel_id": open_ch, "authors": [mem], "text": "rep", "entities": [], "reply_to": unknown_id}),
            ),
            _ => (
                "message.poll_close",
                hm.scope.clone(),
                Some(hm.id.clone()),
                json!({"channel_id": hm.channel_id}),
                hm.scope.clone(),
                Some(unknown_id.clone()),
                json!({"channel_id": open_ch}),
            ),
        };

        let op_h = make_op(det_id(210, step_idx as u64), kind, &scope_h, ent_h.as_deref(), now, 1, 9, pay_h);
        let op_u = make_op(det_id(211, step_idx as u64), kind, &scope_u, ent_u.as_deref(), now, 2, 9, pay_u);
        let (ack_h, ack_u) = db_op(&self.env, |conn| {
            let s = make_session(acct, dev, now, 0);
            let h = with_savepoint(conn, "oracle_h", || ingest::accept(conn, &s, op_h.clone(), now, false).unwrap().0);
            let u = with_savepoint(conn, "oracle_u", || ingest::accept(conn, &s, op_u.clone(), now, false).unwrap().0);
            (h, u)
        });
        let sig =
            |a: &chorus_core::sync::AckResult| a.error.as_ref().map(|e| (e.code.clone(), e.retry, e.message.clone()));
        if sig(&ack_h) != sig(&ack_u) {
            let h_msg = ack_h.error.as_ref().map(|e| e.message.as_str()).unwrap_or("");
            if h_msg.contains("author")
                || h_msg.contains("another account")
                || h_msg.contains("channel cannot be changed")
                || h_msg.contains("already exists")
            {
                return Err(TestCaseError::fail(format!(
                    "ORACLE AUTHOR/EXISTENCE LEAK hidden != unknown! seed={} step={step_idx} kind={kind}: hidden={:?} unknown={:?}",
                    self.seed,
                    sig(&ack_h),
                    sig(&ack_u)
                )));
            }
            let tag = match kind {
                "message.edit" | "message.delete" | "message.pin" | "message.poll_close" | "reaction.add"
                | "message.send" => Some("pre1b_oracle_hidden_view_vs_unknown"),
                _ => None,
            };
            if let Some(id) = tag {
                handle_drift(
                    id,
                    "differential",
                    &format!("oracle hidden!=unknown for {kind}: hidden={:?} unknown={:?}", sig(&ack_h), sig(&ack_u)),
                    Some(&op_h),
                    None,
                    self.seed,
                    step_idx,
                )?;
            } else {
                return Err(TestCaseError::fail(format!(
                    "ORACLE LEAK hidden != unknown! seed={} step={step_idx} kind={kind}: hidden={:?} unknown={:?}",
                    self.seed,
                    sig(&ack_h),
                    sig(&ack_u)
                )));
            }
        }
        Ok(())
    }

    fn check_notifications(&mut self, step_idx: usize) -> Result<(), TestCaseError> {
        let w = self.world_snapshot();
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
            if !self.checked_notifs.insert(nid) {
                continue;
            }
            let Some(oid) = src else { continue };
            let Some(op) = self.reflog.ops.iter().find(|o| o.id == oid) else { continue };
            let eval_at = due_at.max(self.now);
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
                    if let Ok(authors_val) = spaces::authors(c, acct, &self.sp_shared) {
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
                // messages::channels vs reference Space/Channel visibility
                db_op(&self.env, |c| -> Result<(), TestCaseError> {
                    for sp in [&self.sp_shared, &self.sp_dm] {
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
                            for ch in chs {
                                let cid = ch.get("id").and_then(Value::as_str).unwrap_or("");
                                if !can(&w, &subj, Action::Fetch, &Object::Channel(cid.into()), self.now).is_allowed() {
                                    return Err(TestCaseError::fail(format!(
                                        "LEAK messages::channels exposed channel {cid} to {acct} seed={}",
                                        self.seed
                                    )));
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
                // visibility::op_visible_to + scope_access vs reference receives() for sample ops
                db_op(&self.env, |c| -> Result<(), TestCaseError> {
                    for op in self.reflog.ops.iter().rev().take(6) {
                        let Ok(Some(srv_op)) = oplog::by_id(c, &op.id) else { continue };
                        let ref_vis = receives(&w, acct, &srv_op, self.now);
                        let srv_vis = ingest::can_access(c, acct, &srv_op.scope).unwrap()
                            && visibility::op_visible_to(c, acct, &srv_op).unwrap();
                        if srv_vis != ref_vis {
                            let is_own = srv_op.account_id.as_deref() == Some(acct);
                            let is_purged = srv_op.payload.get("purged").and_then(Value::as_bool) == Some(true);
                            let target_erased = srv_op.entity_id.as_deref().is_some_and(|e| w.erased.contains_key(e));
                            let drift_id = if srv_vis && !ref_vis && is_own && is_purged {
                                "purged_tombstone_retained_for_author"
                            } else if srv_vis && !ref_vis && target_erased {
                                // D-463: an op naming a purged message (no content of its own) syncs
                                // to an account that could read the kept structure; the reference's
                                // `receives` still treats an erased target as invisible.
                                "d463_erased_target_op_sync"
                            } else if srv_vis && !ref_vis && is_own {
                                // Pre-1c D-453 (`visibility.rs:339`): sender retains own ops even after
                                // losing `view` or when an ancestor in the chain was erased.
                                "d453_own_message_visible"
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
                    let _ = visibility::visible_digest_in(c, acct, &sc_shared, None).unwrap();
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
                    let only_own_purged_tombstones = missing.is_empty()
                        && extra.iter().all(|eid| {
                            self.reflog.ops.iter().any(|o| {
                                &o.id == *eid
                                    && o.account_id.as_deref() == Some(acct)
                                    && o.payload.get("purged").and_then(Value::as_bool) == Some(true)
                            })
                        });
                    handle_drift(
                        if only_own_purged_tombstones {
                            "purged_tombstone_retained_for_author"
                        } else {
                            "export_set_drift"
                        },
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

        // 2. Snapshot all reader families -> project::rebuild -> assert exact equality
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
                out.push(spaces::authors(c, &a.id, &self.sp_shared).unwrap_or(Value::Null));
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
                    let mut cv = CurrentView::new(c, &p).unwrap();
                    out.push(json!(cv.message(&m.id).unwrap()));
                }
                let q = MessageQuery { q: "msg".into(), ..Default::default() };
                out.push(search::messages(c, &p, &q).unwrap());
            }
        });
        out
    }
}

fn classify_write_drift(
    op: &Op,
    srv_ok: bool,
    srv_code: &str,
    _srv_retry: bool,
    ref_ans: &Answer,
    ref_pending: bool,
) -> Option<&'static str> {
    // D-453 own-message edits after losing `view` still admitted pre-1c
    if srv_ok
        && !ref_ans.is_allowed()
        && matches!(op.kind.as_str(), "message.edit" | "message.delete" | "message.restore")
    {
        return Some("d453_own_message_write");
    }
    // 1b: reply_to/forward_of hidden/missing passes `related_write_allowed` before 1b §2.3
    if srv_ok
        && ref_pending
        && op.kind == "message.send"
        && (op.payload.get("reply_to").is_some()
            || op.payload.get("reply_to_id").is_some()
            || op.payload.get("forward_of_id").is_some())
    {
        return Some("pre1b_reply_or_forward_unknown_parent");
    }
    // 1b: poll.vote/close/nudge on hidden target returns forbidden instead of pending/unknown_parent
    if !srv_ok && ref_pending && matches!(op.kind.as_str(), "poll.vote" | "poll.nudge") {
        return Some("pre1b_poll_hidden_forbidden");
    }
    if srv_code == "bad_request" && !ref_ans.is_allowed() {
        return None;
    }
    None
}

fn classify_hold_drift(op: &Op, srv_code: &str, srv_retry: bool, ref_ans: &Answer) -> Option<&'static str> {
    let ref_pending = matches!(ref_ans.decision, Decision::Pending { .. });
    if !srv_retry
        && ref_pending
        && srv_code == "forbidden"
        && matches!(&ref_ans.decision, Decision::Pending { code, .. } if code == "blob_pending")
    {
        return Some("pre1b_scope_before_unproven_blob");
    }
    if !srv_retry
        && ref_pending
        && op.kind == "message.send"
        && (op.payload.get("reply_to").is_some()
            || op.payload.get("reply_to_id").is_some()
            || op.payload.get("forward_of_id").is_some())
    {
        return Some("pre1b_reply_or_forward_hidden_denied_not_held");
    }
    if !srv_retry
        && ref_pending
        && matches!(
            op.kind.as_str(),
            "poll.vote"
                | "poll.nudge"
                | "channel.create"
                | "message.delete"
                | "message.pin"
                | "message.unpin"
                | "message.restore"
                | "reaction.add"
                | "reaction.remove"
                | "message.edit"
                | "message.poll_close"
        )
    {
        return Some("pre1b_hold_vs_deny");
    }
    if srv_retry && !ref_pending && op.kind.starts_with("reaction.") {
        return Some("pre1b_owner_reaction_held");
    }
    None
}

/// Message visibility that every reader in the chat may fetch (`mode: all` or unset).
fn visibility_is_public(vis: Option<&Value>) -> bool {
    match vis {
        None => true,
        Some(v) if v.is_null() => true,
        Some(v) => v.get("mode").and_then(Value::as_str) == Some("all"),
    }
}

/// D-453 (Q48/Q51): the author still reads their own message after `view` was revoked, until 1c
/// access notices replace author-wide self-read. Not a leak: the author's own export keeps their
/// words (`ACCESS.md` §0).
fn is_own_message(w: &World, acct: &str, mid: &str) -> bool {
    w.messages.get(mid).and_then(|m| m.account_id.as_deref()) == Some(acct)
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
/// unclassified so the build fails (`ACCESS.md` §6.3: a leak is never listed, it is fixed).
fn classify_read_drift(
    w: &World,
    acct: &str,
    mid: &str,
    srv_ok: bool,
    ref_ok: bool,
    is_find: bool,
    now: i64,
) -> &'static str {
    if srv_ok && !ref_ok {
        // Only a live, public message the account can still Fetch may be blamed on
        // `CurrentView`'s pre-Row-4 front source (`chat_exclude:` / audience / clear cutoff): the
        // difference must be Find-specific. A hidden, deleted, or unfetchable message returned by
        // search would be a real leak.
        if is_find
            && let Some(m) = w.messages.get(mid)
            && visibility_is_public(m.visibility.as_ref())
            && !m.deleted
        {
            let subj = Subject::owner(acct, w.accounts.get(acct).is_some_and(|a| a.is_admin));
            if can(w, &subj, Action::Fetch, &Object::Message(mid.to_string()), now).is_allowed() {
                return "pre1b_current_front_search_drift";
            }
        }
        if is_own_message(w, acct, mid) {
            return "d453_own_message_visible";
        }
        if history_floor_hides(w, acct, mid) {
            return "d454_guest_or_history_drift";
        }
        return "unclassified_read_drift";
    }
    if !srv_ok && ref_ok {
        if history_floor_hides(w, acct, mid) {
            return "d454_guest_or_history_drift";
        }
        return "unclassified_read_drift";
    }
    "unclassified_read_drift"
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
            //    which folds `chat_exclude:`) denies the chat; pre-Row-4 `CurrentView::message`
            //    reads `api_data::current_front` and does not -> pre1b_current_front_search_drift.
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

#[test]
fn access_differential_matches_reference() {
    let cases = configured_cases();
    // ACCESS.md §6.1: fixed seed, bounded shrinking (verdict is fixed before shrinking starts), and
    // failure persistence into the regression file holding the pre-shrink seed.
    let cfg = PropConfig {
        cases,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(ACCESS_SEED),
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
    let mut runner = TestRunner::new(cfg);
    let res = runner.run(&spec_strategy(), |spec| run_case(&spec, &case_num, &steps));
    let elapsed = started.elapsed();
    let total_steps = steps.load(Ordering::Relaxed).max(1);
    let us_per_step = elapsed.as_secs_f64() * 1_000_000.0 / (total_steps as f64);
    eprintln!(
        "access_differential: seed={ACCESS_SEED} cases={cases} steps={total_steps} elapsed_ms={} us_per_step={us_per_step:.1} hits={:?}",
        elapsed.as_millis(),
        drift().snapshot_hits()
    );
    if let Err(e) = res {
        panic!("access_differential failed: {e}");
    }
    if let Err(msg) = drift().assert_no_stale("differential") {
        panic!("{msg}");
    }
}
