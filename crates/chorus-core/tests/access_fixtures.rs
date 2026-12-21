//! Conformance fixtures for `chorus_core::access::reference` (`docs/ACCESS.md` §6.4).
//!
//! Each JSON file in `fixtures/access/` (other than `known_drift.json`) holds
//! `{"description", "world": {"ops", "facts"}, "queries": [...], "answers": [...]}`.
//!
//! Normal test runs load every JSON file from disk and assert exact agreement with
//! `chorus_core::access::reference`. To regenerate the canonical boundary fixtures after an
//! intentional `D-xxx` spec update, run:
//!
//! ```text
//! cargo test -p chorus-core --test access_fixtures bless_access_fixtures -- --ignored --nocapture
//! ```

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chorus_core::access::reference::{
    AccountRecord, Action, BlobFact, Decision, Effects, ExportSet, Facts, FollowerFrontViewFact, Gate, Mode,
    NotifyPayload, Object, Principal, Subject, World, can, can_read_blob, effects, export_set, gone, judge_write,
    notify_payload, receives,
};
use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::TimeSource;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct WorldSpec {
    #[serde(default)]
    ops: Vec<Op>,
    #[serde(default)]
    facts: Facts,
}

fn live_mode() -> Mode {
    Mode::Live
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "query", rename_all = "snake_case")]
enum Query {
    Can {
        subject: Subject,
        action: Action,
        object: Object,
        now: i64,
    },
    JudgeWrite {
        subject: Subject,
        op: Op,
        #[serde(default = "live_mode")]
        mode: Mode,
        now: i64,
    },
    Receives {
        account: String,
        op: Op,
        now: i64,
    },
    NotifyPayload {
        recipient: String,
        source: Op,
        now: i64,
    },
    ExportSet {
        account: String,
    },
    CanReadBlob {
        subject: Subject,
        hash: String,
        now: i64,
    },
    Effects {
        op: Op,
    },
    Gone {
        after: WorldSpec,
        account: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum QueryAnswer {
    Decision { decision: Decision, decided_by: Gate },
    Bool { value: bool },
    NotifyPayload { payload: Option<NotifyPayload> },
    ExportSet { export: ExportSet },
    Effects { effects: Effects },
    Gone { gone: Vec<(String, i64)> },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AccessFixture {
    description: String,
    world: WorldSpec,
    queries: Vec<Query>,
    answers: Vec<QueryAnswer>,
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/access")
}

fn collect_fixture_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if !dir.exists() {
        return;
    }
    let mut entries: Vec<_> =
        std::fs::read_dir(dir).expect("read fixtures/access").map(|e| e.unwrap().path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_fixture_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "json")
            && path.file_name().and_then(|n| n.to_str()) != Some("known_drift.json")
        {
            out.push(path);
        }
    }
}

fn eval_query(w: &World, q: &Query) -> (QueryAnswer, String) {
    match q {
        Query::Can { subject, action, object, now } => {
            let ans = can(w, subject, *action, object, *now);
            let trace = ans.to_string();
            (QueryAnswer::Decision { decision: ans.decision, decided_by: ans.decided_by }, trace)
        }
        Query::JudgeWrite { subject, op, mode, now } => {
            let ans = judge_write(w, subject, op, *mode, *now);
            let trace = ans.to_string();
            (QueryAnswer::Decision { decision: ans.decision, decided_by: ans.decided_by }, trace)
        }
        Query::Receives { account, op, now } => {
            let value = receives(w, account, op, *now);
            (QueryAnswer::Bool { value }, format!("receives({account}, {}) = {value}", op.id))
        }
        Query::NotifyPayload { recipient, source, now } => {
            let payload = notify_payload(w, recipient, source, *now);
            let trace = format!("notify_payload({recipient}, {}) = {payload:?}", source.id);
            (QueryAnswer::NotifyPayload { payload }, trace)
        }
        Query::ExportSet { account } => {
            let export = export_set(w, account);
            let trace = format!("export_set({account}) = {export:?}");
            (QueryAnswer::ExportSet { export }, trace)
        }
        Query::CanReadBlob { subject, hash, now } => {
            let ans = can_read_blob(w, subject, hash, *now);
            let trace = ans.to_string();
            (QueryAnswer::Decision { decision: ans.decision, decided_by: ans.decided_by }, trace)
        }
        Query::Effects { op } => {
            let eff = effects(w, op);
            let trace = format!("effects({}) = {eff:?}", op.id);
            (QueryAnswer::Effects { effects: eff }, trace)
        }
        Query::Gone { after, account } => {
            let w_after = World::from_log(&after.ops, &after.facts);
            let notices = gone(w, &w_after, account);
            let trace = format!("gone({account}) = {notices:?}");
            (QueryAnswer::Gone { gone: notices }, trace)
        }
    }
}

#[test]
fn access_fixtures_pass() {
    let dir = fixtures_dir();
    let mut files = Vec::new();
    collect_fixture_files(&dir, &mut files);
    assert!(!files.is_empty(), "expected conformance fixtures in {}", dir.display());

    let required = [
        "g0_shape_and_subject.json",
        "g1_standing_tokens_and_replay.json",
        "g2_reach_and_roles.json",
        "g3_g4_chain_and_item.json",
        "g5_g6_g7_g8_writes_and_holds.json",
        "notify_export_gone_blob.json",
        "erased_target_texts.json",
    ];
    for name in required {
        assert!(files.iter().any(|p| p.file_name().and_then(|n| n.to_str()) == Some(name)), "missing {name}");
    }

    let mut total_queries = 0usize;
    for path in files {
        let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let fix: AccessFixture = serde_json::from_str(&raw).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()));
        assert_eq!(fix.queries.len(), fix.answers.len(), "{}: queries/answers length mismatch", path.display());
        let w = World::from_log(&fix.world.ops, &fix.world.facts);
        for (idx, (q, expected)) in fix.queries.iter().zip(fix.answers.iter()).enumerate() {
            let (actual, trace) = eval_query(&w, q);
            assert_eq!(
                &actual,
                expected,
                "{} query #{idx} ({}) mismatch\ntrace:\n{trace}",
                path.display(),
                fix.description
            );
            total_queries += 1;
        }
    }
    assert!(total_queries >= 40, "expected broad boundary coverage, ran {total_queries}");
}

// ─── deterministic fixture builders & semantic assertions ───────────────────

const T0: i64 = 1_790_000_000_000;

fn uid(tag: u64, fill: u8) -> String {
    new_id(T0 as u64 + tag, [fill; 10])
}

fn account_rec(id: &str, kind: &str, handle: &str, is_admin: bool) -> AccountRecord {
    AccountRecord {
        id: id.to_string(),
        kind: kind.to_string(),
        handle: Some(handle.to_string()),
        display_name: Some(handle.to_uppercase()),
        avatar_blob: None,
        is_admin,
        suspended: false,
        needs: Vec::new(),
        exists: true,
    }
}

struct Builder {
    facts: Facts,
    ops: Vec<Op>,
    seq: i64,
}

impl Builder {
    fn new() -> Self {
        Self { facts: Facts::default(), ops: Vec::new(), seq: 0 }
    }

    fn acct(&mut self, tag: u64, fill: u8, kind: &str, handle: &str, is_admin: bool) -> String {
        let aid = uid(tag, fill);
        self.facts.accounts.insert(aid.clone(), account_rec(&aid, kind, handle, is_admin));
        aid
    }

    fn op(&mut self, at: i64, author: &str, scope: &str, kind: &str, entity: Option<&str>, payload: Value) -> Op {
        self.seq += 1;
        let seq = self.seq;
        Op {
            id: uid(seq as u64 + 10_000, (seq as u8).wrapping_add(1)),
            kind: kind.into(),
            v: 1,
            scope: scope.into(),
            entity_id: entity.map(str::to_string),
            hlc: Hlc::new(at as u64, seq as u16, 1),
            device_at: at,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: seq,
            member_id: None,
            payload,
            seq: Some(seq),
            account_id: Some(author.to_string()),
            device_id: Some("dev1".into()),
            occurred_at: Some(at),
            received_at: Some(at),
            unit: Vec::new(),
        }
    }

    fn push(&mut self, at: i64, author: &str, scope: &str, kind: &str, entity: Option<&str>, payload: Value) -> Op {
        let o = self.op(at, author, scope, kind, entity, payload);
        self.ops.push(o.clone());
        o
    }

    fn world_spec(&self) -> WorldSpec {
        WorldSpec { ops: self.ops.clone(), facts: self.facts.clone() }
    }
}

#[allow(clippy::too_many_arguments)]
fn candidate_op(
    id_tag: u64,
    at: i64,
    hlc_ms: u64,
    node: u32,
    author: &str,
    scope: &str,
    kind: &str,
    entity: Option<&str>,
    payload: Value,
) -> Op {
    Op {
        id: uid(id_tag, (id_tag & 0xff) as u8),
        kind: kind.into(),
        v: 1,
        scope: scope.into(),
        entity_id: entity.map(str::to_string),
        hlc: Hlc::new(hlc_ms, 0, node),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: Some(author.to_string()),
        device_id: Some(format!("dev{node}")),
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    }
}

fn pin(world: WorldSpec, description: impl Into<String>, queries: Vec<Query>) -> AccessFixture {
    let w = World::from_log(&world.ops, &world.facts);
    let answers = queries.iter().map(|q| eval_query(&w, q).0).collect();
    AccessFixture { description: description.into(), world, queries, answers }
}

fn build_g0_fixture() -> AccessFixture {
    let mut b = Builder::new();
    let alice = b.acct(1, 1, "system", "alice", false);
    let bob = b.acct(2, 2, "system", "bob", false);
    let sp = uid(10, 10);
    let sc = format!("space:{sp}");
    let ch = uid(11, 11);
    let m_alice = uid(12, 12);
    let m_bob = uid(13, 13);
    let msg_a = uid(14, 14);
    let att_a = uid(15, 15);
    let blob_missing = "a".repeat(64);
    let blob_ok = "b".repeat(64);
    // Stored by Bob with no readable attachment/post/avatar link: Alice naming it is unproven -> blob_pending.
    b.facts.blobs.insert(
        blob_missing.clone(),
        BlobFact { hash: blob_missing.clone(), uploader: bob.clone(), complete: true, holders: BTreeSet::new() },
    );
    b.facts.blobs.insert(
        blob_ok.clone(),
        BlobFact { hash: blob_ok.clone(), uploader: alice.clone(), complete: true, holders: BTreeSet::new() },
    );
    b.facts.restore_windows.push((T0, T0 + 100));
    b.push(T0 + 1, &alice, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Town"}));
    b.push(T0 + 2, &alice, &sc, "space.join", Some(&sp), json!({"account_id": alice}));
    b.push(T0 + 3, &alice, &sc, "space.join", Some(&sp), json!({"account_id": bob}));
    b.push(
        T0 + 4,
        &alice,
        &sc,
        "channel.create",
        Some(&ch),
        json!({"space_id": sp, "kind": "text", "name": "general"}),
    );
    b.push(T0 + 5, &alice, &format!("account:{alice}"), "member.create", Some(&m_alice), json!({"name": "Kai"}));
    b.push(T0 + 6, &bob, &format!("account:{bob}"), "member.create", Some(&m_bob), json!({"name": "BobMem"}));
    b.push(
        T0 + 7,
        &alice,
        &sc,
        "message.send",
        Some(&msg_a),
        json!({"channel_id": ch, "text": "hello", "entities": [], "authors": [m_alice]}),
    );

    let s_alice = Subject::owner(&alice, false);
    let s_bob = Subject::owner(&bob, false);
    let other_msg = uid(16, 16);
    let bad_edit = candidate_op(
        201,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &alice,
        &sc,
        "message.edit",
        Some(&msg_a),
        json!({"message_id": other_msg, "text": "x", "entities": []}),
    );
    let impersonate = candidate_op(
        202,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &alice,
        &sc,
        "message.send",
        Some(&uid(203, 23)),
        json!({"channel_id": ch, "text": "x", "entities": [], "authors": [m_bob]}),
    );
    let foreign_acct_ent = candidate_op(
        204,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &bob,
        &format!("account:{bob}"),
        "member.set",
        Some(&m_alice),
        json!({"name": "Hijack"}),
    );
    let pending_blob = candidate_op(
        205,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &alice,
        &sc,
        "attachment.create",
        Some(&att_a),
        json!({"blob_hash": blob_missing, "filename": "a.png", "mime": "image/png", "size": 10}),
    );
    let ok_blob = candidate_op(
        206,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &alice,
        &sc,
        "attachment.create",
        Some(&att_a),
        json!({"blob_hash": blob_ok, "filename": "a.png", "mime": "image/png", "size": 10}),
    );
    let front_foreign_add = candidate_op(
        207,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &alice,
        &format!("account:{alice}"),
        "front.switch",
        Some(&alice),
        json!({"entries": [{"subject_type": "member", "subject_id": m_bob, "level": "front", "is_primary": true}]}),
    );
    let front_foreign_remove = candidate_op(
        208,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &alice,
        &format!("account:{alice}"),
        "front.remove",
        None,
        json!({"subject_type": "member", "subject_id": m_bob}),
    );
    let mut replay_mismatch = bad_edit.clone();
    replay_mismatch.occurred_at = Some(T0 + 20);

    let fix = pin(
        b.world_spec(),
        "G0 shape, subject_mismatch, foreign scope, blob_pending, and front ownership",
        vec![
            Query::JudgeWrite { subject: s_alice.clone(), op: bad_edit, mode: Mode::Live, now: T0 + 25 },
            Query::JudgeWrite { subject: s_alice.clone(), op: replay_mismatch, mode: Mode::Replay, now: T0 + 25 },
            Query::JudgeWrite { subject: s_alice.clone(), op: impersonate, mode: Mode::Live, now: T0 + 25 },
            Query::JudgeWrite { subject: s_bob, op: foreign_acct_ent, mode: Mode::Live, now: T0 + 25 },
            Query::JudgeWrite { subject: s_alice.clone(), op: pending_blob, mode: Mode::Live, now: T0 + 25 },
            Query::JudgeWrite { subject: s_alice.clone(), op: ok_blob, mode: Mode::Live, now: T0 + 25 },
            Query::JudgeWrite { subject: s_alice.clone(), op: front_foreign_add, mode: Mode::Live, now: T0 + 25 },
            Query::JudgeWrite { subject: s_alice, op: front_foreign_remove, mode: Mode::Live, now: T0 + 25 },
        ],
    );
    assert_eq!(
        fix.answers[0],
        QueryAnswer::Decision {
            decision: Decision::Deny {
                code: "bad_request".into(),
                text: "invalid payload: message_id must be the op's entity, the message it changes".into(),
                unknown: false
            },
            decided_by: Gate::G0Shape
        }
    );
    assert!(
        matches!(fix.answers[1], QueryAnswer::Decision { decision: Decision::Allow, .. }),
        "answers[1]: {:#?}",
        fix.answers[1]
    );
    assert!(
        matches!(fix.answers[2], QueryAnswer::Decision { decision: Decision::Deny { .. }, decided_by: Gate::G0Shape }),
        "answers[2]: {:#?}",
        fix.answers[2]
    );
    assert!(
        matches!(fix.answers[3], QueryAnswer::Decision { decision: Decision::Deny { .. }, decided_by: Gate::G0Shape }),
        "answers[3]: {:#?}",
        fix.answers[3]
    );
    assert!(
        matches!(
            fix.answers[4],
            QueryAnswer::Decision { decision: Decision::Pending { ref code, .. }, decided_by: Gate::G0Shape } if code == "blob_pending"
        ),
        "answers[4]: {:#?}",
        fix.answers[4]
    );
    assert!(
        matches!(fix.answers[5], QueryAnswer::Decision { decision: Decision::Allow, .. }),
        "answers[5]: {:#?}",
        fix.answers[5]
    );
    assert!(
        matches!(fix.answers[6], QueryAnswer::Decision { decision: Decision::Deny { .. }, decided_by: Gate::G0Shape }),
        "answers[6]: {:#?}",
        fix.answers[6]
    );
    fix
}

fn build_g1_fixture() -> AccessFixture {
    let mut b = Builder::new();
    let alice = b.acct(1, 1, "system", "alice", false);
    let bob = b.acct(2, 2, "system", "bob", false);
    b.facts.accounts.get_mut(&alice).unwrap().needs = vec![chorus_core::sync::CAP_IDENT4.to_string()];
    let susp = b.acct(3, 3, "system", "susp", false);
    b.facts.accounts.get_mut(&susp).unwrap().suspended = true;
    let admin = b.acct(4, 4, "person", "admin", true);

    let sp = uid(10, 10);
    let sc = format!("space:{sp}");
    let ch = uid(11, 11);
    let th = uid(12, 12);
    let msg_a = uid(13, 13);
    let msg_b = uid(14, 14);
    let msg_b_in_a_th = uid(15, 15);
    let m_a = uid(16, 16);
    let m_b = uid(17, 17);

    b.push(T0 + 1, &alice, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Town"}));
    b.push(T0 + 2, &alice, &sc, "space.join", Some(&sp), json!({"account_id": alice}));
    b.push(T0 + 3, &alice, &sc, "space.join", Some(&sp), json!({"account_id": bob}));
    b.push(T0 + 4, &alice, &sc, "space.join", Some(&sp), json!({"account_id": susp}));
    b.push(
        T0 + 5,
        &alice,
        &sc,
        "channel.create",
        Some(&ch),
        json!({"space_id": sp, "kind": "text", "name": "general"}),
    );
    b.push(T0 + 6, &alice, &format!("account:{alice}"), "member.create", Some(&m_a), json!({"name": "A"}));
    b.push(T0 + 7, &bob, &format!("account:{bob}"), "member.create", Some(&m_b), json!({"name": "B"}));
    b.push(
        T0 + 8,
        &alice,
        &sc,
        "message.send",
        Some(&msg_a),
        json!({"channel_id": ch, "text": "a", "entities": [], "authors": [m_a]}),
    );
    b.push(
        T0 + 9,
        &bob,
        &sc,
        "message.send",
        Some(&msg_b),
        json!({"channel_id": ch, "text": "b root", "entities": [], "authors": [m_b]}),
    );
    b.push(
        T0 + 10,
        &alice,
        &sc,
        "channel.create",
        Some(&th),
        json!({"space_id": sp, "kind": "thread", "name": "sub", "parent_message_id": msg_b}),
    );
    b.push(
        T0 + 11,
        &alice,
        &sc,
        "message.send",
        Some(&msg_b_in_a_th),
        json!({"channel_id": ch, "text": "b in a's thread?", "entities": []}),
    ); // in ch
    let msg_in_th = uid(18, 18);
    b.push(
        T0 + 12,
        &alice,
        &sc,
        "message.send",
        Some(&msg_in_th),
        json!({"channel_id": th, "text": "in thread under bob", "entities": [], "authors": [m_a]}),
    );

    let old_dev = Subject {
        account: alice.clone(),
        principal: Principal::Device { device_id: "old".into(), caps: vec![chorus_core::sync::CAP_IDENT2.into()] },
        is_admin: false,
    };
    let own_tok = Subject {
        account: alice.clone(),
        principal: Principal::Token { scopes: vec!["read:messages".into()], own_only: true },
        is_admin: false,
    };
    let send_old = candidate_op(
        201,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &alice,
        &sc,
        "message.send",
        Some(&uid(202, 22)),
        json!({"channel_id": ch, "text": "hi", "entities": []}),
    );
    let pref_old = candidate_op(
        203,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &alice,
        &format!("account:{alice}"),
        "pref.set",
        None,
        json!({"device": "old", "key": "theme", "value": "dark"}),
    );
    let other_dev_pref = candidate_op(
        204,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &alice,
        &format!("account:{alice}"),
        "pref.set",
        None,
        json!({"device": "other", "key": "theme", "value": "dark"}),
    );
    let read_old = candidate_op(
        205,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &alice,
        &sc,
        "read.mark",
        None,
        json!({"channel_id": ch, "message_id": msg_a, "message_at": T0 + 8}),
    );
    let susp_send = candidate_op(
        206,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &susp,
        &sc,
        "message.send",
        Some(&uid(207, 27)),
        json!({"channel_id": ch, "text": "hi", "entities": []}),
    );
    let client_tally = candidate_op(
        208,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &alice,
        &sc,
        "message.poll_tally",
        Some(&msg_a),
        json!({"channel_id": ch, "counts": {}, "voters": 0}),
    );
    let srv_emoji = candidate_op(
        209,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &alice,
        "server",
        "emoji.create",
        Some(&uid(210, 10)),
        json!({"name": "ok_1"}),
    );
    let admin_emoji = candidate_op(
        211,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &admin,
        "server",
        "emoji.create",
        Some(&uid(212, 12)),
        json!({"name": "ok_2"}),
    );

    let fix = pin(
        b.world_spec(),
        "G1 standing: suspended, upgrade_required, token own_only across ancestors, server-only kinds, and server scope",
        vec![
            Query::JudgeWrite { subject: old_dev.clone(), op: send_old, mode: Mode::Live, now: T0 + 25 },
            Query::JudgeWrite { subject: old_dev.clone(), op: pref_old, mode: Mode::Live, now: T0 + 25 },
            Query::JudgeWrite { subject: old_dev.clone(), op: other_dev_pref, mode: Mode::Live, now: T0 + 25 },
            Query::JudgeWrite { subject: old_dev, op: read_old, mode: Mode::Live, now: T0 + 25 },
            Query::JudgeWrite { subject: Subject::owner(&susp, false), op: susp_send, mode: Mode::Live, now: T0 + 25 },
            Query::JudgeWrite {
                subject: Subject::owner(&alice, false),
                op: client_tally,
                mode: Mode::Live,
                now: T0 + 25,
            },
            Query::JudgeWrite { subject: Subject::owner(&alice, false), op: srv_emoji, mode: Mode::Live, now: T0 + 25 },
            Query::JudgeWrite {
                subject: Subject::owner(&admin, true),
                op: admin_emoji,
                mode: Mode::Live,
                now: T0 + 25,
            },
            // reg_n1_token_own_only_chain: Alice's own message inside thread whose parent belongs to Bob is hidden from own_only token
            Query::Can {
                subject: own_tok.clone(),
                action: Action::Fetch,
                object: Object::Message(msg_a),
                now: T0 + 25,
            },
            Query::Can {
                subject: own_tok.clone(),
                action: Action::Fetch,
                object: Object::Message(msg_b),
                now: T0 + 25,
            },
            Query::Can { subject: own_tok, action: Action::Fetch, object: Object::Message(msg_in_th), now: T0 + 25 },
        ],
    );
    assert!(
        matches!(fix.answers[0], QueryAnswer::Decision { decision: Decision::Deny { ref code, .. }, decided_by: Gate::G1Standing } if code == "upgrade_required")
    );
    assert!(matches!(fix.answers[1], QueryAnswer::Decision { decision: Decision::Allow, .. }));
    assert!(
        matches!(fix.answers[2], QueryAnswer::Decision { decision: Decision::Deny { ref code, .. }, decided_by: Gate::G1Standing } if code == "upgrade_required")
    );
    assert!(matches!(fix.answers[3], QueryAnswer::Decision { decision: Decision::Allow, .. }));
    assert!(
        matches!(fix.answers[4], QueryAnswer::Decision { decision: Decision::Deny { ref code, .. }, decided_by: Gate::G1Standing } if code == "suspended")
    );
    assert!(matches!(
        fix.answers[5],
        QueryAnswer::Decision { decision: Decision::Deny { .. }, decided_by: Gate::G1Standing }
    ));
    assert!(matches!(
        fix.answers[6],
        QueryAnswer::Decision { decision: Decision::Deny { .. }, decided_by: Gate::G1Standing }
    ));
    assert!(matches!(fix.answers[7], QueryAnswer::Decision { decision: Decision::Allow, .. }));
    assert!(matches!(fix.answers[8], QueryAnswer::Decision { decision: Decision::Allow, .. }));
    assert!(matches!(fix.answers[9], QueryAnswer::Decision { decision: Decision::Deny { unknown: true, .. }, .. }));
    assert!(matches!(
        fix.answers[10],
        QueryAnswer::Decision { decision: Decision::Deny { unknown: true, .. }, decided_by: Gate::G3Chain }
    ));
    fix
}

fn build_g2_fixture() -> AccessFixture {
    let mut b = Builder::new();
    let owner = b.acct(1, 1, "system", "owner", false);
    let guest = b.acct(2, 2, "system", "guest", false);
    let member = b.acct(3, 3, "system", "member", false);
    let sp = uid(10, 10);
    let sc = format!("space:{sp}");
    let internal_sp = uid(11, 11);
    let internal_sc = format!("space:{internal_sp}");
    let handover_ch = uid(12, 12);
    let ch_open = uid(13, 13);
    let ch_guest = uid(14, 14);
    let msg_member_in_guest_ch = uid(15, 15);
    let msg_guest_before = uid(16, 16);

    b.push(
        T0 + 1,
        &owner,
        &internal_sc,
        "space.create",
        Some(&internal_sp),
        json!({"kind": "internal", "name": "Own"}),
    );
    b.push(
        T0 + 2,
        &owner,
        &internal_sc,
        "channel.create",
        Some(&handover_ch),
        json!({"space_id": internal_sp, "kind": "text", "name": "Handover", "special": "handover"}),
    );
    b.push(T0 + 3, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(T0 + 4, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(T0 + 5, &owner, &sc, "space.join", Some(&sp), json!({"account_id": member}));
    b.push(
        T0 + 6,
        &owner,
        &sc,
        "channel.create",
        Some(&ch_open),
        json!({"space_id": sp, "kind": "text", "name": "open"}),
    );
    b.push(
        T0 + 7,
        &owner,
        &sc,
        "channel.create",
        Some(&ch_guest),
        json!({"space_id": sp, "kind": "text", "name": "vip"}),
    );
    // Guest gets view + send at T0 + 8, then later Member loses view on ch_guest (D-453)
    b.push(
        T0 + 8,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&ch_guest),
        json!({"target_type": "account", "target_id": guest, "allow": ["view", "send"], "deny": []}),
    );
    b.push(
        T0 + 9,
        &member,
        &sc,
        "message.send",
        Some(&msg_member_in_guest_ch),
        json!({"channel_id": ch_guest, "text": "m own msg", "entities": []}),
    );
    b.push(
        T0 + 10,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&ch_guest),
        json!({"target_type": "account", "target_id": member, "allow": [], "deny": ["view"]}),
    );
    let _ = msg_guest_before;
    // Member writes a send attempt and an edit attempt after losing view; also space.leave stays allowed
    let edit_own_lost = candidate_op(
        201,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &member,
        &sc,
        "message.edit",
        Some(&msg_member_in_guest_ch),
        json!({"text": "edited", "entities": []}),
    );
    let leave_own = candidate_op(
        202,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &member,
        &sc,
        "space.leave",
        Some(&sp),
        json!({"account_id": member}),
    );

    let fix = pin(
        b.world_spec(),
        "G2 reach: guests exist(space) vs sibling channels, D-132 handover owner-only, D-160 overrides, D-453 own messages hidden",
        vec![
            Query::Can {
                subject: Subject::owner(&guest, false),
                action: Action::Exist,
                object: Object::Space(sp.clone()),
                now: T0 + 25,
            },
            Query::Can {
                subject: Subject::owner(&guest, false),
                action: Action::Fetch,
                object: Object::Channel(ch_open),
                now: T0 + 25,
            },
            Query::Can {
                subject: Subject::owner(&guest, false),
                action: Action::Fetch,
                object: Object::Channel(ch_guest.clone()),
                now: T0 + 25,
            },
            Query::Can {
                subject: Subject::owner(&member, false),
                action: Action::Fetch,
                object: Object::Channel(handover_ch),
                now: T0 + 25,
            },
            // reg_q48_lost_view_hides_own & reg_o4_own_edit_after_lost_view_refused_now
            Query::Can {
                subject: Subject::owner(&member, false),
                action: Action::Fetch,
                object: Object::Message(msg_member_in_guest_ch.clone()),
                now: T0 + 25,
            },
            Query::Receives { account: member.clone(), op: b.ops[8].clone(), now: T0 + 25 },
            Query::JudgeWrite {
                subject: Subject::owner(&member, false),
                op: edit_own_lost,
                mode: Mode::Live,
                now: T0 + 25,
            },
            Query::Receives { account: member.clone(), op: leave_own.clone(), now: T0 + 25 },
            Query::ExportSet { account: member },
        ],
    );
    assert!(matches!(fix.answers[0], QueryAnswer::Decision { decision: Decision::Allow, .. }));
    assert!(matches!(fix.answers[1], QueryAnswer::Decision { decision: Decision::Deny { unknown: true, .. }, .. }));
    assert!(matches!(fix.answers[2], QueryAnswer::Decision { decision: Decision::Allow, .. }));
    assert!(matches!(fix.answers[3], QueryAnswer::Decision { decision: Decision::Deny { unknown: true, .. }, .. }));
    assert!(matches!(
        fix.answers[4],
        QueryAnswer::Decision { decision: Decision::Deny { unknown: true, .. }, decided_by: Gate::G2Reach }
    ));
    assert_eq!(fix.answers[5], QueryAnswer::Bool { value: false });
    assert!(matches!(
        fix.answers[6],
        QueryAnswer::Decision {
            decision: Decision::Deny { unknown: false, .. },
            decided_by: Gate::G4Item | Gate::G2Reach
        }
    ));
    fix
}

fn build_g3_g4_fixture() -> AccessFixture {
    let mut b = Builder::new();
    let owner = b.acct(1, 1, "system", "owner", false);
    let bob = b.acct(2, 2, "system", "bob", false);
    let guest = b.acct(3, 3, "system", "guest", false);
    let q54_guest = b.acct(4, 4, "system", "q54", false);

    let sp = uid(10, 10);
    let sc = format!("space:{sp}");
    let root = uid(11, 11);
    let m_own = uid(12, 12);
    let m_other = uid(13, 13);
    let guest_join_leave = b.acct(5, 5, "system", "jlt", false);

    b.push(T0 + 1, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Town"}));
    b.push(T0 + 2, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(T0 + 3, &owner, &format!("account:{owner}"), "member.create", Some(&m_own), json!({"name": "Kai"}));
    b.push(T0 + 3, &owner, &format!("account:{owner}"), "member.create", Some(&m_other), json!({"name": "Nix"}));
    b.push(
        T0 + 4,
        &owner,
        &sc,
        "channel.create",
        Some(&root),
        json!({"space_id": sp, "kind": "text", "name": "plans"}),
    );

    // Pre-join message at T0 + 10
    let msg_early = uid(20, 20);
    b.push(
        T0 + 10,
        &owner,
        &sc,
        "message.send",
        Some(&msg_early),
        json!({"channel_id": root, "text": "early", "entities": []}),
    );

    // Guest grant at T0 + 15, re-grant at T0 + 25 after removal at T0 + 20
    let msg_mid = uid(21, 21);
    b.push(
        T0 + 15,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&root),
        json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
    );
    b.push(
        T0 + 16,
        &owner,
        &sc,
        "message.send",
        Some(&msg_mid),
        json!({"channel_id": root, "text": "between grants", "entities": []}),
    );
    b.push(
        T0 + 20,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&root),
        json!({"target_type": "account", "target_id": guest, "allow": [], "deny": []}),
    );
    b.push(
        T0 + 25,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&root),
        json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
    );
    let msg_after = uid(22, 22);
    b.push(
        T0 + 26,
        &owner,
        &sc,
        "message.send",
        Some(&msg_after),
        json!({"channel_id": root, "text": "after regrant", "entities": []}),
    );

    // Q54 guest let in at T0 + 15 joins space without space history at T0 + 30 -> keeps T0 + 15 floor
    b.push(
        T0 + 15,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&root),
        json!({"target_type": "account", "target_id": q54_guest, "allow": ["view"], "deny": []}),
    );
    b.push(
        T0 + 28,
        &owner,
        &sc,
        "space.set_permission",
        Some(&sp),
        json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["history"]}),
    );
    b.push(T0 + 30, &owner, &sc, "space.join", Some(&sp), json!({"account_id": q54_guest}));

    // R3-5 (reg_q49_member_before_grant_leaves_loses_pre_grant): J=12 < G=25, leaves at T0 + 29 -> guest floor T0 + 25 hides T0 + 16
    b.push(T0 + 12, &owner, &sc, "space.join", Some(&sp), json!({"account_id": guest_join_leave}));
    b.push(
        T0 + 25,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&root),
        json!({"target_type": "account", "target_id": guest_join_leave, "allow": ["view"], "deny": []}),
    );
    b.push(T0 + 29, &owner, &sc, "space.leave", Some(&sp), json!({"account_id": guest_join_leave}));

    // Member bob joins at T0 + 30 without history; owner sends aside + thread underneath it
    b.push(T0 + 30, &owner, &sc, "space.join", Some(&sp), json!({"account_id": bob}));
    let aside_parent = uid(23, 23);
    let th_under_aside = uid(24, 24);
    let reply_under_aside = uid(25, 25);
    b.push(
        T0 + 31,
        &owner,
        &sc,
        "message.send",
        Some(&aside_parent),
        json!({"channel_id": root, "text": "aside", "entities": [], "visibility": {"mode": "system_only"}}),
    );
    b.push(
        T0 + 32,
        &owner,
        &sc,
        "channel.create",
        Some(&th_under_aside),
        json!({"space_id": sp, "kind": "thread", "name": "aside-th", "parent_message_id": aside_parent}),
    );
    b.push(
        T0 + 33,
        &owner,
        &sc,
        "message.send",
        Some(&reply_under_aside),
        json!({"channel_id": th_under_aside, "text": "public inside aside thread", "entities": []}),
    );

    // Owner sends members-audience message (Kai only, Nix not fronting) and clears chat before T0 + 35 in root for Find
    let members_msg = uid(28, 28);
    let cleared_msg = uid(29, 29);
    b.push(T0 + 33, &owner, &sc, "message.send", Some(&members_msg), json!({"channel_id": root, "text": "for nix", "entities": [], "visibility": {"mode": "members", "member_ids": [m_other]}}));
    b.push(
        T0 + 33,
        &owner,
        &sc,
        "message.send",
        Some(&cleared_msg),
        json!({"channel_id": root, "text": "old before cutoff", "entities": []}),
    );
    b.push(T0 + 36, &owner, &format!("account:{owner}"), "front.switch", Some(&owner), json!({"occurred_at": T0 + 36, "tz_offset_min": 0, "entries": [{"subject_type": "member", "subject_id": m_own, "level": "front", "is_primary": true}]}));
    b.push(
        T0 + 36,
        &bob,
        &format!("account:{bob}"),
        "pref.set",
        None,
        json!({"device": "", "key": format!("chat_hidden:{root}"), "value": T0 + 34}),
    );

    // Soft-deleted parent leaves thread open (D-273), while erased parent goes through G6
    let erased_parent = uid(26, 26);
    let th_under_erased = uid(27, 27);
    let erased_op = b.op(
        T0 + 34,
        &owner,
        &sc,
        "message.send",
        Some(&erased_parent),
        json!({"purged": true, "channel_id": root, "visibility": {"mode": "all"}}),
    );
    b.ops.push(erased_op);
    b.push(
        T0 + 35,
        &owner,
        &sc,
        "channel.create",
        Some(&th_under_erased),
        json!({"space_id": sp, "kind": "thread", "name": "erased-th", "parent_message_id": erased_parent}),
    );

    // Chain of depth 32 allowed, 33 refused thread_too_deep (D-442)
    let mut cur_ch = root.clone();
    let mut depth32_msg = uid(30, 30);
    for d in 1..=32u64 {
        let pmsg = uid(1000 + d * 2, (d as u8).wrapping_add(50));
        b.push(
            T0 + 40 + (d as i64) * 2,
            &owner,
            &sc,
            "message.send",
            Some(&pmsg),
            json!({"channel_id": cur_ch, "text": format!("d{d}"), "entities": []}),
        );
        let next_ch = uid(1001 + d * 2, (d as u8).wrapping_add(70));
        b.push(
            T0 + 41 + (d as i64) * 2,
            &owner,
            &sc,
            "channel.create",
            Some(&next_ch),
            json!({"space_id": sp, "kind": "thread", "name": format!("t{d}"), "parent_message_id": pmsg}),
        );
        cur_ch = next_ch;
        if d == 32 {
            depth32_msg = uid(2000, 99);
            b.push(
                T0 + 200,
                &owner,
                &sc,
                "message.send",
                Some(&depth32_msg),
                json!({"channel_id": &cur_ch, "text": "at 32", "entities": []}),
            );
        }
    }
    let attempt_d33 = candidate_op(
        3000,
        T0 + 250,
        T0 as u64 + 250,
        1,
        &owner,
        &sc,
        "channel.create",
        Some(&uid(3001, 1)),
        json!({"space_id": sp, "kind": "thread", "name": "t33", "parent_message_id": depth32_msg}),
    );
    let send_in_erased = candidate_op(
        3002,
        T0 + 250,
        T0 as u64 + 250,
        1,
        &bob,
        &sc,
        "message.send",
        Some(&uid(3003, 3)),
        json!({"channel_id": th_under_erased, "text": "x", "entities": []}),
    );

    let fix = pin(
        b.world_spec(),
        "G3/G4 chain and item rules: D-454 guest let_in/re-grant, Q54 earliest floor, J<G leave, aside ancestor, members audience, cutoff, erased ancestor D-271, depth 32/33",
        vec![
            Query::Can {
                subject: Subject::owner(&guest, false),
                action: Action::Fetch,
                object: Object::Message(msg_mid.clone()),
                now: T0 + 300,
            },
            Query::Can {
                subject: Subject::owner(&guest, false),
                action: Action::Fetch,
                object: Object::Message(msg_after),
                now: T0 + 300,
            },
            Query::Can {
                subject: Subject::owner(&q54_guest, false),
                action: Action::Fetch,
                object: Object::Message(msg_mid.clone()),
                now: T0 + 300,
            },
            Query::Can {
                subject: Subject::owner(&q54_guest, false),
                action: Action::Fetch,
                object: Object::Message(msg_early),
                now: T0 + 300,
            },
            Query::Can {
                subject: Subject::owner(&guest_join_leave, false),
                action: Action::Fetch,
                object: Object::Message(msg_mid),
                now: T0 + 300,
            },
            Query::Can {
                subject: Subject::owner(&bob, false),
                action: Action::Fetch,
                object: Object::Message(reply_under_aside),
                now: T0 + 300,
            },
            Query::Can {
                subject: Subject::owner(&owner, false),
                action: Action::Find,
                object: Object::Message(members_msg),
                now: T0 + 300,
            },
            Query::Can {
                subject: Subject::owner(&bob, false),
                action: Action::Find,
                object: Object::Message(cleared_msg),
                now: T0 + 300,
            },
            Query::Can {
                subject: Subject::owner(&owner, false),
                action: Action::Fetch,
                object: Object::Message(depth32_msg),
                now: T0 + 300,
            },
            Query::JudgeWrite {
                subject: Subject::owner(&owner, false),
                op: attempt_d33,
                mode: Mode::Live,
                now: T0 + 300,
            },
            Query::JudgeWrite {
                subject: Subject::owner(&bob, false),
                op: send_in_erased,
                mode: Mode::Live,
                now: T0 + 300,
            },
        ],
    );
    assert!(matches!(
        fix.answers[0],
        QueryAnswer::Decision { decision: Decision::Deny { unknown: true, .. }, decided_by: Gate::G4Item }
    ));
    assert!(matches!(fix.answers[1], QueryAnswer::Decision { decision: Decision::Allow, .. }));
    assert!(matches!(fix.answers[2], QueryAnswer::Decision { decision: Decision::Allow, .. }));
    assert!(matches!(
        fix.answers[3],
        QueryAnswer::Decision { decision: Decision::Deny { unknown: true, .. }, decided_by: Gate::G4Item }
    ));
    assert!(matches!(
        fix.answers[4],
        QueryAnswer::Decision { decision: Decision::Deny { unknown: true, .. }, decided_by: Gate::G4Item }
    ));
    assert!(matches!(
        fix.answers[5],
        QueryAnswer::Decision { decision: Decision::Deny { unknown: true, .. }, decided_by: Gate::G3Chain }
    ));
    assert!(matches!(
        fix.answers[6],
        QueryAnswer::Decision { decision: Decision::Deny { unknown: true, .. }, decided_by: Gate::G4Item }
    ));
    assert!(matches!(
        fix.answers[7],
        QueryAnswer::Decision { decision: Decision::Deny { unknown: true, .. }, decided_by: Gate::G4Item }
    ));
    assert!(matches!(fix.answers[8], QueryAnswer::Decision { decision: Decision::Allow, .. }));
    assert!(
        matches!(fix.answers[9], QueryAnswer::Decision { decision: Decision::Deny { ref code, .. }, decided_by: Gate::G8Right } if code == "thread_too_deep")
    );
    assert!(
        matches!(fix.answers[10], QueryAnswer::Decision { decision: Decision::Deny { ref code, .. }, decided_by: Gate::G6State } if code == "chat_read_only")
    );
    fix
}

fn build_g5_to_g8_fixture() -> AccessFixture {
    let mut b = Builder::new();
    let alice = b.acct(1, 1, "system", "alice", false);
    let bob = b.acct(2, 2, "system", "bob", false);
    let stranger = b.acct(3, 3, "system", "stranger", false);
    let sp = uid(10, 10);
    let sc = format!("space:{sp}");
    let secret_ch = uid(11, 11);
    let open_ch = uid(12, 12);
    let dm_sp = uid(13, 13);
    let dm_sc = format!("space:{dm_sp}");
    let dm_ch = uid(14, 14);
    let m_a1 = uid(15, 15);
    let m_a2 = uid(16, 16);
    let m_b1 = uid(17, 17);
    let hidden_msg = uid(18, 18);
    let open_msg = uid(19, 19);
    let unknown_msg = uid(20, 20);

    b.push(T0 + 1, &alice, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Town"}));
    b.push(T0 + 2, &alice, &sc, "space.join", Some(&sp), json!({"account_id": alice}));
    b.push(T0 + 3, &alice, &sc, "space.join", Some(&sp), json!({"account_id": bob}));
    b.push(T0 + 4, &alice, &format!("account:{alice}"), "member.create", Some(&m_a1), json!({"name": "Kai"}));
    b.push(T0 + 5, &alice, &format!("account:{alice}"), "member.create", Some(&m_a2), json!({"name": "Ren"}));
    b.push(T0 + 6, &bob, &format!("account:{bob}"), "member.create", Some(&m_b1), json!({"name": "Sol"}));
    b.push(
        T0 + 7,
        &alice,
        &sc,
        "channel.create",
        Some(&open_ch),
        json!({"space_id": sp, "kind": "text", "name": "open"}),
    );
    b.push(
        T0 + 8,
        &alice,
        &sc,
        "channel.create",
        Some(&secret_ch),
        json!({"space_id": sp, "kind": "text", "name": "secret"}),
    );
    b.push(
        T0 + 9,
        &alice,
        &sc,
        "channel.set_permission",
        Some(&secret_ch),
        json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["view"]}),
    );
    b.push(
        T0 + 10,
        &alice,
        &sc,
        "message.send",
        Some(&hidden_msg),
        json!({"channel_id": secret_ch, "text": "secret", "entities": [], "authors": [m_a1]}),
    );
    b.push(
        T0 + 11,
        &alice,
        &sc,
        "message.send",
        Some(&open_msg),
        json!({"channel_id": open_ch, "text": "open", "entities": [], "authors": [m_a1], "attachments": []}),
    );

    // DM kept to Ren (`m_a2`), while Kai (`m_a1`) is excluded on chat_exclude:<dm_ch> and front is Kai (present) + Ren
    b.push(T0 + 12, &alice, &dm_sc, "space.create", Some(&dm_sp), json!({"kind": "dm", "name": "DM"}));
    b.push(T0 + 13, &alice, &dm_sc, "space.join", Some(&dm_sp), json!({"account_id": alice}));
    b.push(T0 + 14, &alice, &dm_sc, "space.join", Some(&dm_sp), json!({"account_id": bob}));
    b.push(
        T0 + 15,
        &alice,
        &dm_sc,
        "channel.create",
        Some(&dm_ch),
        json!({"space_id": dm_sp, "kind": "member_dm", "name": "dm", "member_ids": [m_a2]}),
    );
    b.push(
        T0 + 16,
        &alice,
        &format!("account:{alice}"),
        "pref.set",
        None,
        json!({"device": "", "key": format!("chat_exclude:{dm_ch}"), "value": [m_a1]}),
    );
    b.push(T0 + 17, &alice, &format!("account:{alice}"), "front.switch", Some(&alice), json!({"occurred_at": T0 + 17, "tz_offset_min": 0, "entries": [{"subject_type": "member", "subject_id": m_a1, "level": "front", "is_primary": true}, {"subject_type": "member", "subject_id": m_a2, "level": "cocon", "is_primary": false}]}));

    let bob_react_hidden = candidate_op(
        201,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &bob,
        &sc,
        "reaction.add",
        Some(&hidden_msg),
        json!({"target_type": "message", "target_id": hidden_msg, "emoji": "👍", "member_id": m_b1}),
    );
    let bob_react_unknown = candidate_op(
        202,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &bob,
        &sc,
        "reaction.add",
        Some(&unknown_msg),
        json!({"target_type": "message", "target_id": unknown_msg, "emoji": "👍", "member_id": m_b1}),
    );
    let stranger_react_hidden = candidate_op(
        203,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &stranger,
        &sc,
        "reaction.add",
        Some(&hidden_msg),
        json!({"target_type": "message", "target_id": hidden_msg, "emoji": "👍"}),
    );
    let stranger_react_unknown = candidate_op(
        204,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &stranger,
        &sc,
        "reaction.add",
        Some(&unknown_msg),
        json!({"target_type": "message", "target_id": unknown_msg, "emoji": "👍"}),
    );
    let bob_edit_open = candidate_op(
        205,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &bob,
        &sc,
        "message.edit",
        Some(&open_msg),
        json!({"text": "hijack", "entities": []}),
    );
    let bob_reply_hidden = candidate_op(
        206,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &bob,
        &sc,
        "message.send",
        Some(&uid(207, 7)),
        json!({"channel_id": open_ch, "text": "reply", "entities": [], "reply_to": hidden_msg}),
    );
    let bob_reply_unknown = candidate_op(
        208,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &bob,
        &sc,
        "message.send",
        Some(&uid(209, 9)),
        json!({"channel_id": open_ch, "text": "reply", "entities": [], "reply_to": unknown_msg}),
    );
    let alice_speak_excluded = candidate_op(
        210,
        T0 + 20,
        T0 as u64 + 20,
        1,
        &alice,
        &dm_sc,
        "message.send",
        Some(&uid(211, 11)),
        json!({"channel_id": dm_ch, "text": "hi", "entities": [], "authors": [m_a1]}),
    );
    let bob_dm_space_set =
        candidate_op(212, T0 + 20, T0 as u64 + 20, 1, &bob, &dm_sc, "space.set", Some(&dm_sp), json!({"name": "New"}));
    // LWW loser edit carrying an excluded/unallowed attachment should inspect folded effects (no attach bit required when loser loses!)
    let losing_edit = candidate_op(
        213,
        T0 + 5,
        1,
        1,
        &alice,
        &sc,
        "message.edit",
        Some(&open_msg),
        json!({"text": "stale edit", "entities": [], "attachments": ["att_stale"]}),
    );

    let fix = pin(
        b.world_spec(),
        "G5 ownership/refer, G6/G7 kept/excluded/D-272/DM space ops, G8, LWW effects, and A.4 hold rule equality",
        vec![
            Query::JudgeWrite {
                subject: Subject::owner(&bob, false),
                op: bob_react_hidden,
                mode: Mode::Live,
                now: T0 + 25,
            },
            Query::JudgeWrite {
                subject: Subject::owner(&bob, false),
                op: bob_react_unknown,
                mode: Mode::Live,
                now: T0 + 25,
            },
            Query::JudgeWrite {
                subject: Subject::owner(&stranger, false),
                op: stranger_react_hidden,
                mode: Mode::Live,
                now: T0 + 25,
            },
            Query::JudgeWrite {
                subject: Subject::owner(&stranger, false),
                op: stranger_react_unknown,
                mode: Mode::Live,
                now: T0 + 25,
            },
            Query::JudgeWrite {
                subject: Subject::owner(&bob, false),
                op: bob_edit_open,
                mode: Mode::Live,
                now: T0 + 25,
            },
            Query::JudgeWrite {
                subject: Subject::owner(&bob, false),
                op: bob_reply_hidden,
                mode: Mode::Live,
                now: T0 + 25,
            },
            Query::JudgeWrite {
                subject: Subject::owner(&bob, false),
                op: bob_reply_unknown,
                mode: Mode::Live,
                now: T0 + 25,
            },
            Query::JudgeWrite {
                subject: Subject::owner(&alice, false),
                op: alice_speak_excluded,
                mode: Mode::Live,
                now: T0 + 25,
            },
            Query::JudgeWrite {
                subject: Subject::owner(&bob, false),
                op: bob_dm_space_set,
                mode: Mode::Live,
                now: T0 + 25,
            },
            Query::Effects { op: losing_edit },
        ],
    );
    assert_eq!(fix.answers[0], fix.answers[1], "hidden == unknown for space member");
    assert_eq!(fix.answers[2], fix.answers[3], "hidden == unknown for stranger");
    assert!(
        matches!(
            fix.answers[4],
            QueryAnswer::Decision { decision: Decision::Deny { .. }, decided_by: Gate::G5Ownership }
        ),
        "answers[4]: {:#?}",
        fix.answers[4]
    );
    assert_eq!(fix.answers[5], fix.answers[6], "hidden == unknown reply_to");
    assert!(
        matches!(
            fix.answers[7],
            QueryAnswer::Decision { decision: Decision::Deny { .. }, decided_by: Gate::G7Identity }
        ),
        "answers[7]: {:#?}",
        fix.answers[7]
    );
    assert!(
        matches!(fix.answers[8], QueryAnswer::Decision { decision: Decision::Deny { .. }, decided_by: Gate::G8Right }),
        "answers[8]: {:#?}",
        fix.answers[8]
    );
    if let QueryAnswer::Effects { effects } = &fix.answers[9] {
        assert!(!effects.attach, "losing HLC edit must not add attach requirement");
    } else {
        panic!("expected effects");
    }
    fix
}

fn build_notify_export_gone_blob_fixture() -> AccessFixture {
    let mut b = Builder::new();
    let alice = b.acct(1, 1, "system", "alice", false);
    let bob = b.acct(2, 2, "system", "bob", false);
    let sp = uid(10, 10);
    let sc = format!("space:{sp}");
    let ch_live = uid(11, 11);
    let ch_revoked = uid(12, 12);
    let ch_never = uid(19, 19);
    let ch_will_go = uid(20, 20);
    let m_a = uid(13, 13);
    let m_b = uid(14, 14);
    let msg_live = uid(15, 15);
    let msg_revoked = uid(16, 16);
    let msg_never = uid(21, 21);
    let att_live = uid(17, 17);
    let att_revoked = uid(22, 22);
    let blob_live = "c".repeat(64);
    let blob_revoked = "f".repeat(64);
    let emoji_hash = "d".repeat(64);
    let front_avatar = "e".repeat(64);

    b.facts.blobs.insert(
        blob_live.clone(),
        BlobFact { hash: blob_live.clone(), uploader: alice.clone(), complete: true, holders: BTreeSet::new() },
    );
    b.facts.blobs.insert(
        blob_revoked.clone(),
        BlobFact { hash: blob_revoked.clone(), uploader: alice.clone(), complete: true, holders: BTreeSet::new() },
    );
    b.facts.blobs.insert(
        emoji_hash.clone(),
        BlobFact { hash: emoji_hash.clone(), uploader: alice.clone(), complete: true, holders: BTreeSet::new() },
    );
    b.facts.blobs.insert(
        front_avatar.clone(),
        BlobFact { hash: front_avatar.clone(), uploader: alice.clone(), complete: true, holders: BTreeSet::new() },
    );
    b.facts.follower_front_views.push(FollowerFrontViewFact {
        target_account_id: alice.clone(),
        follower_account_id: bob.clone(),
        member_ids: [m_a.clone()].into_iter().collect(),
    });

    b.push(T0 + 1, &alice, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Guild"}));
    b.push(T0 + 2, &alice, &sc, "space.join", Some(&sp), json!({"account_id": alice}));
    b.push(T0 + 3, &alice, &sc, "space.join", Some(&sp), json!({"account_id": bob}));
    b.push(
        T0 + 4,
        &alice,
        &format!("account:{alice}"),
        "member.create",
        Some(&m_a),
        json!({"name": "Kai", "avatar_blob": front_avatar}),
    );
    b.push(T0 + 5, &bob, &format!("account:{bob}"), "member.create", Some(&m_b), json!({"name": "Sol"}));
    b.push(
        T0 + 6,
        &alice,
        &sc,
        "attachment.create",
        Some(&att_live),
        json!({"blob_hash": blob_live, "filename": "f.png", "mime": "image/png", "size": 10}),
    );
    b.push(
        T0 + 6,
        &alice,
        &sc,
        "attachment.create",
        Some(&att_revoked),
        json!({"blob_hash": blob_revoked, "filename": "g.png", "mime": "image/png", "size": 10}),
    );
    b.push(
        T0 + 7,
        &alice,
        &sc,
        "channel.create",
        Some(&ch_live),
        json!({"space_id": sp, "kind": "text", "name": "general"}),
    );
    b.push(
        T0 + 8,
        &alice,
        &sc,
        "channel.create",
        Some(&ch_revoked),
        json!({"space_id": sp, "kind": "text", "name": "revoked"}),
    );
    b.push(
        T0 + 8,
        &alice,
        &sc,
        "channel.create",
        Some(&ch_never),
        json!({"space_id": sp, "kind": "text", "name": "hidden"}),
    );
    b.push(
        T0 + 8,
        &alice,
        &sc,
        "channel.create",
        Some(&ch_will_go),
        json!({"space_id": sp, "kind": "text", "name": "going"}),
    );
    b.push(
        T0 + 9,
        &alice,
        &sc,
        "channel.set_permission",
        Some(&ch_never),
        json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["view"]}),
    );
    let send_live = b.push(T0 + 10, &alice, &sc, "message.send", Some(&msg_live), json!({
        "channel_id": ch_live, "text": "hey @Sol", "entities": [{"type": "mention", "offset": 4, "length": 4, "target_type": "member", "target_id": m_b}],
        "authors": [m_a], "attachments": [att_live]
    }));
    let send_revoked = b.push(T0 + 10, &alice, &sc, "message.send", Some(&msg_revoked), json!({
        "channel_id": ch_revoked, "text": "was revoked", "entities": [], "authors": [m_a], "attachments": [att_revoked]
    }));
    b.push(
        T0 + 11,
        &alice,
        &sc,
        "message.send",
        Some(&msg_never),
        json!({"channel_id": ch_never, "text": "never", "entities": []}),
    );
    b.push(
        T0 + 11,
        &alice,
        &sc,
        "channel.set_permission",
        Some(&ch_revoked),
        json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["view"]}),
    );
    b.push(
        T0 + 12,
        &bob,
        &format!("account:{bob}"),
        "pref.set",
        None,
        json!({"device": "", "key": "notify_chat", "value": {"reply_as_mentioned": true}}),
    );

    let before_spec = b.world_spec();
    // Alice revokes ch_will_go in after_spec (Q51 gone must list ch_will_go only, never ch_never or ch_revoked)
    b.push(
        T0 + 20,
        &alice,
        &sc,
        "channel.set_permission",
        Some(&ch_will_go),
        json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["view"]}),
    );
    let after_spec = b.world_spec();

    let fix = pin(
        before_spec,
        "receives, notify_payload live vs revoked, export_set, Q51 gone, and can_read_blob paths",
        vec![
            Query::Receives { account: bob.clone(), op: send_live.clone(), now: T0 + 15 },
            Query::Receives { account: bob.clone(), op: send_revoked.clone(), now: T0 + 15 },
            Query::NotifyPayload { recipient: bob.clone(), source: send_live, now: T0 + 15 },
            Query::NotifyPayload { recipient: bob.clone(), source: send_revoked, now: T0 + 15 },
            Query::ExportSet { account: alice },
            Query::ExportSet { account: bob.clone() },
            Query::CanReadBlob { subject: Subject::owner(&bob, false), hash: blob_live, now: T0 + 15 },
            Query::CanReadBlob { subject: Subject::owner(&bob, false), hash: blob_revoked, now: T0 + 15 },
            Query::CanReadBlob { subject: Subject::owner(&bob, false), hash: front_avatar, now: T0 + 15 },
            Query::Gone { after: after_spec, account: bob },
        ],
    );

    assert_eq!(fix.answers[0], QueryAnswer::Bool { value: true });
    assert_eq!(fix.answers[1], QueryAnswer::Bool { value: false });
    assert!(
        matches!(fix.answers[2], QueryAnswer::NotifyPayload { payload: Some(ref p) } if p.reply_as.as_deref() == Some(m_b.as_str()))
    );
    assert_eq!(fix.answers[3], QueryAnswer::NotifyPayload { payload: None });
    assert_eq!(fix.answers[6], QueryAnswer::Decision { decision: Decision::Allow, decided_by: Gate::BlobRule });
    assert!(matches!(
        fix.answers[7],
        QueryAnswer::Decision { decision: Decision::Deny { .. }, decided_by: Gate::BlobRule }
    ));
    assert_eq!(fix.answers[8], QueryAnswer::Decision { decision: Decision::Allow, decided_by: Gate::BlobRule });
    if let QueryAnswer::Gone { gone: notices } = &fix.answers[9] {
        assert_eq!(notices.iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>(), vec![ch_will_go.as_str()]);
    } else {
        panic!("expected Gone answer");
    }
    fix
}

/// `ACCESS.md` §2.3's erased rows, pinned for every client that will load these fixtures (review r2
/// finding 9): only the account that wrote an erased target is told it was erased ("that message
/// was erased", or "that poll was erased" for the poll kinds); another account gets the never-seen
/// answer, which is a hold for a member of the op's space (and for anyone on the `account:`-scoped
/// poll kinds) and "no such message" for anyone else.
fn build_erased_target_texts_fixture() -> AccessFixture {
    let mut b = Builder::new();
    let alice = b.acct(1, 1, "system", "alice", false);
    let bob = b.acct(2, 2, "system", "bob", false);
    let carol = b.acct(3, 3, "system", "carol", false);
    let sp = uid(10, 10);
    let sc = format!("space:{sp}");
    let ch = uid(11, 11);
    let (m_a, m_b) = (uid(15, 15), uid(16, 16));
    let (msg_a, poll_a, msg_b) = (uid(20, 20), uid(21, 21), uid(22, 22));

    b.push(T0 + 1, &alice, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Town"}));
    b.push(T0 + 2, &alice, &sc, "space.join", Some(&sp), json!({"account_id": alice}));
    b.push(T0 + 3, &alice, &sc, "space.join", Some(&sp), json!({"account_id": bob}));
    b.push(T0 + 4, &alice, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "open"}));
    b.push(T0 + 5, &alice, &format!("account:{alice}"), "member.create", Some(&m_a), json!({"name": "Kai"}));
    b.push(T0 + 6, &bob, &format!("account:{bob}"), "member.create", Some(&m_b), json!({"name": "Sol"}));
    // carol is a guest of #open, not a member of the space
    b.push(
        T0 + 6,
        &alice,
        &sc,
        "channel.set_permission",
        Some(&ch),
        json!({"target_type": "account", "target_id": carol, "allow": ["view", "pin"], "deny": []}),
    );
    // three purged messages: each keeps only its structure (D-463)
    for (at, author, id) in [(T0 + 7, &alice, &msg_a), (T0 + 8, &alice, &poll_a), (T0 + 9, &bob, &msg_b)] {
        b.push(
            at,
            author,
            &sc,
            "message.send",
            Some(id),
            json!({"purged": true, "channel_id": ch, "visibility": {"mode": "all"}}),
        );
    }
    let s_alice = Subject::owner(&alice, false);
    let s_bob = Subject::owner(&bob, false);
    let s_carol = Subject::owner(&carol, false);
    let now = T0 + 30;
    let edit = |tag: u64, who: &str, id: &str| {
        candidate_op(tag, now, now as u64, 1, who, &sc, "message.edit", Some(id), json!({"text": "x", "entities": []}))
    };
    let pin_op = |tag: u64, who: &str, id: &str| {
        candidate_op(tag, now, now as u64, 1, who, &sc, "message.pin", Some(id), json!({}))
    };
    let vote = |tag: u64, who: &str, member: &str, id: &str| {
        let scope = format!("account:{who}");
        candidate_op(
            tag,
            now,
            now as u64,
            1,
            who,
            &scope,
            "poll.vote",
            Some(id),
            json!({"member_id": member, "choices": ["a"]}),
        )
    };
    let close = |tag: u64, who: &str, id: &str| {
        candidate_op(tag, now, now as u64, 1, who, &sc, "message.poll_close", Some(id), json!({"channel_id": ch}))
    };
    let q = |subject: &Subject, op: Op| Query::JudgeWrite { subject: subject.clone(), op, mode: Mode::Live, now };
    let fix = pin(
        b.world_spec(),
        "§2.3 erased rows: own erased message/poll told erased; another account's takes the never-seen answer",
        vec![
            q(&s_alice, edit(300, &alice, &msg_a)),
            q(&s_bob, edit(301, &bob, &msg_a)),
            q(&s_bob, pin_op(302, &bob, &msg_b)),
            q(&s_alice, pin_op(303, &alice, &msg_b)),
            q(&s_carol, pin_op(304, &carol, &msg_b)),
            q(&s_alice, vote(305, &alice, &m_a, &poll_a)),
            q(&s_bob, vote(306, &bob, &m_b, &poll_a)),
            q(&s_alice, close(307, &alice, &poll_a)),
            q(&s_bob, close(308, &bob, &poll_a)),
        ],
    );
    let sig = |a: &QueryAnswer| match a {
        QueryAnswer::Decision { decision: Decision::Deny { code, text, .. }, .. } => {
            (code.clone(), text.clone(), false)
        }
        QueryAnswer::Decision { decision: Decision::Pending { code, text, .. }, .. } => {
            (code.clone(), text.clone(), true)
        }
        other => panic!("expected a refusal or a hold, got {other:?}"),
    };
    let erased_msg = ("forbidden".to_string(), "that message was erased".to_string(), false);
    let erased_poll = ("forbidden".to_string(), "that poll was erased".to_string(), false);
    let held_msg = ("unknown_parent".to_string(), "that message isn't here yet".to_string(), true);
    let held_poll = ("unknown_parent".to_string(), "that poll isn't here yet".to_string(), true);
    let never_seen = ("forbidden".to_string(), "no such message".to_string(), false);
    let expected = [
        &erased_msg,  // own erased message
        &held_msg,    // another account's, by a member
        &erased_msg,  // own erased message (bob's)
        &held_msg,    // another account's, by the space's owner
        &never_seen,  // another account's, by a channel guest (not a member)
        &erased_poll, // own erased poll, vote
        &held_poll,   // another account's poll, vote (account-scoped)
        &erased_poll, // own erased poll, close
        &held_msg,    // another account's poll, close (space-scoped)
    ];
    for (idx, (answer, want)) in fix.answers.iter().zip(expected).enumerate() {
        assert_eq!(&sig(answer), want, "erased-target query #{idx}");
    }
    fix
}

#[test]
fn erased_target_texts_are_pinned() {
    build_erased_target_texts_fixture();
}

#[test]
#[ignore = "bless canonical fixtures/access/*.json from chorus_core::access::reference"]
fn bless_access_fixtures() {
    let dir = fixtures_dir();
    std::fs::create_dir_all(&dir).expect("create fixtures/access");
    let fixtures = [
        ("g0_shape_and_subject.json", build_g0_fixture()),
        ("g1_standing_tokens_and_replay.json", build_g1_fixture()),
        ("g2_reach_and_roles.json", build_g2_fixture()),
        ("g3_g4_chain_and_item.json", build_g3_g4_fixture()),
        ("g5_g6_g7_g8_writes_and_holds.json", build_g5_to_g8_fixture()),
        ("notify_export_gone_blob.json", build_notify_export_gone_blob_fixture()),
        ("erased_target_texts.json", build_erased_target_texts_fixture()),
    ];
    for (name, fix) in fixtures {
        let mut json = serde_json::to_string_pretty(&fix).expect("serialize fixture");
        json.push('\n');
        let path = dir.join(name);
        std::fs::write(&path, json).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
        println!("wrote {}", path.display());
    }
}
