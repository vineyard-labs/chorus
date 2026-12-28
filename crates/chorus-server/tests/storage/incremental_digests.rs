//! Cache equality through out-of-order messages, history/permission churn and lifecycle work.
//!
//! Every comparison here is a *warm row against the reference*, never two refolds of the same log:
//! [`check`] first proves that the row it is about to compare exists and is current, so a miss
//! cannot pass as a comparison. An ordinary append on a warm cache must leave rows behind (the
//! tests assert that), and an invalidating op is followed by a rebuild, one ordinary append and
//! only then a comparison, so the incremental update of a freshly rebuilt row is covered too.
//! Every rule `digests::before_project` deletes rows on has a regression that fails when the rule
//! is removed; the rule-deletion table lives in `docs/NOTES.md` under "Rule-deletion check (G3b)".
use crate::common;

use chorus_core::{hlc::Hlc, id::new_id, op::Op, time::TimeSource};
use chorus_server::{db, digests, oplog, project};
use proptest::prelude::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

const ACCOUNTS: [u8; 3] = [1, 2, 3];
/// An account in no space, for the guest paths (account overrides are a guest's only door).
const GUEST: u8 = 4;
/// Several shared spaces, and all three accounts present in every one: a drop that is too narrow
/// has to be caught in a scope, or for an account, other than the op's own.
const SPACES: [u8; 3] = [10, 11, 12];
/// A DM (C2: `can_sql`'s `kind = 'dm'` branch, where every participant may do everything) and an
/// internal space (the owner's own, with a special channel only its owner may read). Account 2 is a
/// participant of the DM; the internal space has no other member.
const DM: u8 = 13;
const INTERNAL: u8 = 14;
/// Fixed, repeated window cutoffs: because the same cutoff comes back on the next step, its row
/// is warm when the test compares it instead of being refolded on the spot.
const CUTOFFS: [i64; 3] = [2, 9, 40];

/// Every space the tests keep warm: the shared ones first, then the DM and the internal one.
fn spaces() -> impl Iterator<Item = u8> {
    SPACES.into_iter().chain([DM, INTERNAL])
}

/// Every account whose rows are warmed and compared: the three members and the guest. A guest's
/// rows are where an account-targeted drop that is too wide (or too narrow) shows up.
fn warmed() -> impl Iterator<Item = u8> {
    ACCOUNTS.into_iter().chain([GUEST])
}

fn id(n: u8) -> String {
    new_id(1, [n; 10])
}
fn scope(n: u8) -> String {
    format!("space:{}", id(n))
}
/// An id nothing else in the test names, for entities that must stay unique per op.
fn fresh(n: u64) -> String {
    new_id(n + 100_000, [9; 10])
}

fn apply_in(conn: &Connection, author: u8, at: &str, kind: &str, entity: &str, payload: Value, clock: u64) {
    apply_at(conn, author, at, kind, entity, payload, clock, 0)
}

/// The generated sequence's path: `step` is the op's position in that sequence — the same in every
/// arrival order — so the id derived from it is stable across orders yet unique per occurrence.
#[allow(clippy::too_many_arguments)]
fn apply_step(
    conn: &Connection,
    author: u8,
    space: u8,
    kind: &str,
    entity: &str,
    payload: Value,
    clock: u64,
    step: u64,
) {
    apply_at(conn, author, &scope(space), kind, entity, payload, clock, step)
}

#[allow(clippy::too_many_arguments)]
fn apply_in_step(
    conn: &Connection,
    author: u8,
    at: &str,
    kind: &str,
    entity: &str,
    payload: Value,
    clock: u64,
    step: u64,
) {
    apply_at(conn, author, at, kind, entity, payload, clock, step)
}

#[allow(clippy::too_many_arguments)]
fn apply_at(conn: &Connection, author: u8, at: &str, kind: &str, entity: &str, payload: Value, clock: u64, step: u64) {
    let next: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM op", [], |r| r.get(0)).unwrap();
    let mut op = Op {
        id: digest_id(author, at, kind, entity, &payload, clock, step),
        kind: kind.into(),
        v: 1,
        scope: at.into(),
        entity_id: Some(entity.to_string()),
        hlc: Hlc::new(clock, 0, 1),
        device_at: clock as i64,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: Some(id(author)),
        device_id: Some(id(200)),
        occurred_at: Some(clock as i64),
        received_at: Some(next),
        unit: Vec::new(),
    };
    assert!(chorus_core::op::validate(&op).is_ok(), "{kind} must really be projectable");
    conn.execute_batch("SAVEPOINT cache_test_op").unwrap();
    op.seq = Some(oplog::insert(conn, &op, false, false).unwrap());
    project::after_insert(conn, &op).unwrap();
    conn.execute_batch("RELEASE cache_test_op").unwrap();
}

fn apply(conn: &Connection, author: u8, space: u8, kind: &str, entity: &str, payload: Value, clock: u64) {
    apply_step(conn, author, space, kind, entity, payload, clock, 0);
}

/// A deterministic op id: a hash of what the op is *and its position in the generated sequence*,
/// never of when it arrived. The core's tie-break at an equal clock orders by id, so an id that
/// grew with `seq` would make the same ops behave differently in two arrival orders; the step keeps
/// two otherwise identical steps in one run from colliding on one id.
fn digest_id(author: u8, at: &str, kind: &str, entity: &str, payload: &Value, clock: u64, step: u64) -> String {
    let text = format!("{author}|{at}|{kind}|{entity}|{clock}|{step}|{payload}");
    let mut a: u64 = 0xcbf2_9ce4_8422_2325;
    let mut b: u64 = 0x8422_2325_cbf2_9ce4;
    for byte in text.bytes() {
        a ^= u64::from(byte);
        a = a.wrapping_mul(1_099_511_628_211);
        b = b.rotate_left(9) ^ u64::from(byte);
        b = b.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    let mut random = [0u8; 10];
    random[..8].copy_from_slice(&a.to_be_bytes());
    random[8..].copy_from_slice(&b.to_be_bytes()[..2]);
    new_id(1, random)
}

/// An op of a kind this build does not know, in a space: inserted and projected without validation
/// (there is no catalogue entry to validate against), which is the shape a newer client's op has on
/// an older server.
fn apply_unknown(conn: &Connection, author: u8, space: u8, clock: u64, n: u64) {
    let next: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM op", [], |r| r.get(0)).unwrap();
    let op = Op {
        id: new_id(clock, [n as u8; 10]),
        kind: "poll.cast".into(),
        v: 1,
        scope: scope(space),
        entity_id: Some(fresh(600 + n)),
        hlc: Hlc::new(clock, 0, 1),
        device_at: clock as i64,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"poll_id": fresh(700 + n)}),
        seq: None,
        account_id: Some(id(author)),
        device_id: Some(id(200)),
        occurred_at: Some(clock as i64),
        received_at: Some(next),
        unit: Vec::new(),
    };
    conn.execute_batch("SAVEPOINT unknown_kind").unwrap();
    let op = Op { seq: Some(oplog::insert(conn, &op, false, false).unwrap()), ..op };
    project::after_insert(conn, &op).unwrap();
    conn.execute_batch("RELEASE unknown_kind").unwrap();
}

fn setup(conn: &Connection) {
    for a in warmed() {
        conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [id(a)]).unwrap();
    }
    for s in SPACES {
        apply(conn, 1, s, "space.create", &id(s), json!({"name":"room","kind":"shared"}), 1);
        apply(conn, 1, s, "space.join", &id(s), json!({"account_id":id(2)}), 2);
        apply(conn, 1, s, "space.join", &id(s), json!({"account_id":id(3)}), 3);
        apply(conn, 1, s, "channel.create", &id(s + 10), json!({"space_id":id(s),"name":"chat","kind":"text"}), 4);
    }
    // A DM with account 2 in it, and the owner's internal space with a special channel (D-132)
    // and one message in it: `can_sql` answers the two kinds differently from a shared space, and
    // only the owner may read a special channel.
    apply(conn, 1, DM, "space.create", &id(DM), json!({"name":"dm","kind":"dm"}), 1);
    apply(conn, 1, DM, "channel.create", &id(DM + 10), json!({"space_id":id(DM),"name":"chat","kind":"text"}), 2);
    apply(conn, 1, DM, "space.join", &id(DM), json!({"account_id":id(2)}), 3);
    apply(conn, 1, INTERNAL, "space.create", &id(INTERNAL), json!({"name":"mine","kind":"internal"}), 1);
    apply(
        conn,
        1,
        INTERNAL,
        "channel.create",
        &id(INTERNAL + 10),
        json!({"space_id":id(INTERNAL),"name":"general","kind":"text"}),
        2,
    );
    apply(
        conn,
        1,
        INTERNAL,
        "channel.create",
        &id(INTERNAL + 11),
        json!({"space_id":id(INTERNAL),"kind":"text","special":"notes","name":"notes"}),
        3,
    );
    apply(
        conn,
        1,
        INTERNAL,
        "message.send",
        &id(26),
        json!({"channel_id":id(INTERNAL + 11),"text":"only the owner reads this"}),
        4,
    );
}

/// Ask for every pair's digests, like a connecting device would, without calling `verify`.
fn warm_only(conn: &Connection, windows: &[Option<i64>]) -> usize {
    for a in warmed() {
        for s in spaces() {
            for w in windows {
                digests::digest_in(conn, &id(a), &scope(s), *w).unwrap();
            }
        }
    }
    conn.query_row("SELECT count(*) FROM scope_digest", [], |r| r.get::<_, i64>(0)).unwrap() as usize
}

/// Ask for every pair's digests, like a connecting device would; returns the rows this leaves.
fn warm(conn: &Connection, windows: &[Option<i64>]) -> usize {
    let _ = warm_only(conn, windows);
    digests::verify(conn).unwrap()
}

/// Whether a usable cached row exists for this pair and cutoff right now (`cached_in`'s query).
fn stored(conn: &Connection, account: &str, scope: &str, window: Option<i64>) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM scope_digest WHERE scope=?1 AND account_id=?2 AND window_at=?3
             AND at_seq = (SELECT coalesce(max(seq), 0) FROM op WHERE scope = ?1))",
        params![scope, account, window.unwrap_or(i64::MIN)],
        |r| r.get(0),
    )
    .unwrap()
}

/// Compare stored rows for `windows` with the reference without re-running `digests::verify`.
fn check_warm(conn: &Connection, windows: &[Option<i64>]) {
    for a in warmed() {
        for s in spaces() {
            for w in windows {
                assert!(
                    stored(conn, &id(a), &scope(s), *w),
                    "no warm row to compare for account {a}, space {s}, window {w:?}"
                );
                let actual = digests::digest_in(conn, &id(a), &scope(s), *w).unwrap();
                let full = chorus_server::access::read::visible_digest_in(conn, &id(a), &scope(s), *w).unwrap();
                assert_eq!(actual, full, "account {a}, scope {s}, window {w:?}");
            }
        }
    }
}

/// Compare stored rows with the reference. Each row is proven to be there before it is asked for,
/// so this can only ever compare a cached digest with an independent refold.
fn check(conn: &Connection, windows: &[Option<i64>]) {
    digests::verify(conn).unwrap();
    check_warm(conn, windows);
    digests::verify(conn).unwrap();
}

/// An op that may invalidate: whatever rows it left behind must still equal a full refold (a drop
/// that is too narrow leaves a stale row, and this is checked *before* any refill can mask it);
/// then the cache is warmed, one ordinary append applied, and every (scope, account, cutoff)
/// compared with the reference, so the incremental update of a fresh row is covered too.
fn after_change(conn: &Connection, cutoff: Option<i64>, clock: u64) {
    digests::verify(conn).expect("a surviving digest row must still equal a full refold");
    assert!(warm(conn, &[None, cutoff]) > 0);
    apply(conn, 1, 10, "message.send", &fresh(clock), json!({"channel_id":id(20),"text":"ordinary append"}), clock);
    assert!(digests::verify(conn).unwrap() > 0, "an ordinary append keeps the warm rows");
    check(conn, &[None, cutoff]);
}

fn check_random_visibility_steps(steps: Vec<(u8, u8, bool)>) -> Result<(), proptest::test_runner::TestCaseError> {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    prop_assert_eq!(warm(&conn, &[None, Some(CUTOFFS[0])]), 40);
    check(&conn, &[None, Some(CUTOFFS[0])]);
    let places: Vec<u8> = spaces().collect();
    for (i, (kind, value, flag)) in steps.into_iter().enumerate() {
        // Astra's two generator fixes: the space, the account and the clock are chosen
        // independently of `flag` (so two opposing role definitions can land in one space),
        // and the HLC is scrambled against the arrival order (an offline device syncing old
        // clocks after new ones), with occasional ties.
        let s = places[value as usize % places.len()];
        let m = 40 + value % 4;
        let a = ACCOUNTS[value as usize % ACCOUNTS.len()];
        let clock = 10 + ((value as u64) * 37) % 53;
        let cutoff = CUTOFFS[(i / 2) % CUTOFFS.len()];
        // The device asks for this cutoff before the op arrives, so the window row the op has
        // to update is warm — and the cutoff repeats on the next step, so it was asked for
        // again rather than filled at comparison time.
        prop_assert!(warm_only(&conn, &[None, Some(cutoff)]) > 0);
        // Whole steps no single (kind, entity, payload) tuple can make: a rejoin of one
        // account, an op in an `account:` or `server` scope, and a kind an older server does
        // not know. One modulus, disjoint from the tuple arms below, so no step steals a kind
        // from them (a shared modulus used to clip `attachment.set` and the new arms).
        match kind % 44 {
            40 => {
                // A leave followed by a join of the same account: the rejoin is what the
                // history rule hides earlier messages behind, and one step could never make it.
                let member = ACCOUNTS[(value as usize / 5) % ACCOUNTS.len()];
                apply_step(&conn, a, s, "space.leave", &id(s), json!({"account_id": id(member)}), clock, i as u64);
                apply_step(&conn, a, s, "space.join", &id(s), json!({"account_id": id(member)}), clock + 1, i as u64);
                digests::verify(&conn).unwrap();
                prop_assert!(warm_only(&conn, &[None, Some(cutoff)]) > 0);
                check_warm(&conn, &[None, Some(cutoff)]);
                continue;
            }
            41 => {
                // A kind this build does not know, in a space: risky by default, so the
                // witness moves and every cached row goes - and the cache must still equal a
                // refold afterwards.
                apply_unknown(&conn, a, s, clock, i as u64);
                digests::verify(&conn).unwrap();
                prop_assert!(warm_only(&conn, &[None, Some(cutoff)]) > 0);
                check_warm(&conn, &[None, Some(cutoff)]);
                continue;
            }
            42 => {
                apply_in_step(
                    &conn,
                    a,
                    &format!("account:{}", id(a)),
                    "post.create",
                    &fresh(400 + i as u64),
                    json!({"text":"a post in my own account"}),
                    clock,
                    i as u64,
                );
                digests::verify(&conn).unwrap();
                prop_assert!(warm_only(&conn, &[None, Some(cutoff)]) > 0);
                check_warm(&conn, &[None, Some(cutoff)]);
                continue;
            }
            43 => {
                apply_in_step(
                    &conn,
                    a,
                    "server",
                    "emoji.create",
                    &fresh(500 + i as u64),
                    json!({"name":format!("e{i}"),"blob_hash":"a".repeat(64)}),
                    clock,
                    i as u64,
                );
                digests::verify(&conn).unwrap();
                prop_assert!(warm_only(&conn, &[None, Some(cutoff)]) > 0);
                check_warm(&conn, &[None, Some(cutoff)]);
                continue;
            }
            _ => {}
        }
        let (k, e, p): (&str, String, Value) = match kind % 40 {
            0 => ("message.edit", id(m), json!({"message_id":id(m),"text":"edit before send"})),
            1 | 2 => (
                "message.send",
                id(m),
                json!({"channel_id":id(s+10),"text":"hi","visibility":{"mode":if flag {"all"} else {"system_only"}}}),
            ),
            3 => (
                "message.forward",
                id(m),
                json!({"channel_id":id(s+10),"text":"forward","attachments":[id(60+value%2)]}),
            ),
            4 => (
                "message.edit",
                id(m),
                json!({"visibility":{"mode":if flag {"all"} else {"system_only"}},"attachments":[id(60+value%2)]}),
            ),
            5 => (if flag { "message.delete" } else { "message.restore" }, id(m), json!({})),
            6 => ("channel.create", id(30), json!({"space_id":id(s),"kind":"thread","parent_message_id":id(m)})),
            7 => (
                "channel.set_permission",
                id(s + 10),
                json!({"target_type":"account","target_id":if value%2==0 {id(2)} else {id(3)},"allow":if flag {json!(["view"])} else {json!([])},"deny":if flag {json!([])} else {json!(["view"])}}),
            ),
            8 => (
                "space.set_permission",
                id(s),
                json!({"target_type":"role","target_id":"everyone","allow":if flag {json!(["history"])} else {json!([])},"deny":if flag {json!([])} else {json!(["history"])}}),
            ),
            9 => (
                if flag { "space.join" } else { "space.leave" },
                id(s),
                json!({"account_id":if flag {id(2)} else {id(3)}}),
            ),
            10 => ("space.set_role", id(s), json!({"account_id":id(2),"role":if flag {"custom"} else {"member"}})),
            11 => (
                "space.set_roles",
                id(s),
                json!({"roles":[{"id":"custom","name":"Custom","perms":if flag {json!(["view","history"])} else {json!([])}}]}),
            ),
            12 => ("attachment.create", id(60 + value % 2), json!({"blob_hash":"a".repeat(64),"name":"file"})),
            13 => (
                "reaction.add",
                id(m),
                json!({"target_type":"message","target_id":id(m),"member_id":id(80),"emoji":"x"}),
            ),
            14 => ("message.send", id(m), json!({"channel_id":id(30),"text":"thread child"})),
            15 => (if flag { "channel.delete" } else { "channel.restore" }, id(s + 10), json!({})),
            16 => ("channel.set", id(s + 10), json!({"name":"renamed"})),
            17 => (
                if flag { "space.create" } else { "space.set" },
                id(s),
                if flag { json!({"name":"renamed","kind":"shared"}) } else { json!({"name":"renamed"}) },
            ),
            18 => ("space.set_sharing", id(s), json!({"member_names":flag})),
            19 => ("channel.create", id(31 + value % 3), json!({"space_id":id(s),"kind":"text","name":"late channel"})),
            // names a message only through payload.message_id: its entity is another id
            20 => ("message.edit", fresh(300 + i as u64), json!({"message_id":id(m),"text":"payload-keyed edit"})),
            // D-132: an ack or tick names its handover message in the entity and the payload
            21 => (
                if flag { "handover.ack" } else { "checklist.set" },
                id(m),
                if flag {
                    json!({"message_id":id(m),"member_id":id(80)})
                } else {
                    json!({"message_id":id(m),"member_id":id(80),"item_id":"a","done":true})
                },
            ),
            // archive changes a view, not a visibility predicate: it must drop nothing
            22 => (if flag { "channel.archive" } else { "channel.unarchive" }, id(s + 10), json!({})),
            // A permission aimed at a role (or at the guest account), and one other than
            // history: the rule table reads the target level, not just `view`.
            23 => (
                "channel.set_permission",
                id(s + 10),
                json!({"target_type":"role","target_id":if flag {"everyone"} else {"custom"},"allow":if flag {json!(["view"])} else {json!(["send"])},"deny":if flag {json!([])} else {json!(["view"])}}),
            ),
            24 => (
                "space.set_permission",
                id(s),
                json!({"target_type":"account","target_id":if flag {id(2)} else {id(GUEST)},"allow":if flag {json!(["history"])} else {json!([])},"deny":if flag {json!([])} else {json!(["history"])}}),
            ),
            25 => (
                "space.set_permission",
                id(s),
                json!({"target_type":"role","target_id":"everyone","allow":if flag {json!(["invite"])} else {json!([])},"deny":if flag {json!([])} else {json!(["invite"])}}),
            ),
            // the settings/member_ids/category/topic a channel or space can carry: none is a
            // visibility input, so each must keep the warm rows
            26 => (
                "channel.set",
                id(s + 10),
                json!({"settings":{"slow_mode_s":if flag {0} else {5}},"member_ids":[id(80)],"category":"a category","topic":"a topic","name":"renamed chat"}),
            ),
            27 => (
                "space.set",
                id(s),
                json!({"settings":{"color":"x"},"description":"a description","name":"renamed room"}),
            ),
            // an edit naming a structural field: `visibility` and `channel_id` are create-only
            // (the model drops them on a revise), so these must change no visibility input
            28 => (
                "message.edit",
                id(m),
                json!({"message_id":id(m),"visibility":{"mode":"all"},"text":"an edit naming a structural field"}),
            ),
            29 => (
                "message.edit",
                id(m),
                json!({"message_id":id(m),"channel_id":id(s+11),"text":"an edit naming another channel"}),
            ),
            // an empty file list is still the field that reaches an earlier `attachment.create`
            30 => (
                "message.edit",
                id(m),
                json!({"message_id":id(m),"attachments":[],"text":"an edit with an empty file list"}),
            ),
            31 => (if flag { "space.delete" } else { "space.restore" }, id(s), json!({})),
            32 => (if flag { "message.pin" } else { "message.unpin" }, id(m), json!({})),
            33 => (
                if flag { "message.poll_close" } else { "message.poll_tally" },
                id(m),
                if flag { json!({"channel_id":id(s+10)}) } else { json!({"counts":{},"voters":0}) },
            ),
            34 => (
                "reaction.remove",
                id(m),
                json!({"target_type":"message","target_id":id(m),"member_id":id(80),"emoji":"x"}),
            ),
            35 => ("read.mark", id(m), json!({"channel_id":id(s+10),"message_id":id(m)})),
            // SET with fields: `alt_text` and `is_spoiler` are not visibility inputs
            36 => ("attachment.set", id(60 + value % 2), json!({"alt_text":"a label","is_spoiler":flag})),
            // A SET of the read state: the pull-load traffic's most common op, and neither
            // `read.mark` nor `read.set` moves a predicate input.
            37 => ("read.set", id(m), json!({"channel_id":id(s+10),"message_id":id(m)})),
            // A role for the guest, who never joins this fixture, and one other than "custom":
            // the assignment has to survive until (and past) a join.
            38 => {
                ("space.set_role", id(s), json!({"account_id":id(GUEST),"role":if flag {"member"} else {"read_only"}}))
            }
            // A guest's channel override on one of the ids a late `channel.create` may make
            // (arm 19) and its revoke: the allow can arrive before the channel exists.
            39 => (
                "channel.set_permission",
                id(31 + value % 3),
                json!({"target_type":"account","target_id":id(GUEST),"allow":if flag {json!(["view"])} else {json!([])},"deny":if flag {json!([])} else {json!(["view"])}}),
            ),
            _ => unreachable!("every arm of the generator's kind space is covered"),
        };
        apply_step(&conn, a, s, k, &e, p, clock, i as u64);
        // Every row that survived the op, in every scope and for every account and cutoff,
        // must still be a full refold: that is what a drop that is too narrow breaks.
        digests::verify(&conn).unwrap();
        // And every (scope, account) pair is compared with the reference after every op.
        prop_assert!(warm_only(&conn, &[None, Some(cutoff)]) > 0);
        check_warm(&conn, &[None, Some(cutoff)]);
    }
    Ok(())
}

#[test]
fn random_visibility_changes_always_equal_full_refolds() {
    use proptest::test_runner::{Config as PropConfig, FileFailurePersistence, TestRunner};
    let strategy = prop::collection::vec((any::<u8>(), any::<u8>(), any::<bool>()), 1..48);
    let cfg = PropConfig {
        failure_persistence: Some(Box::new(FileFailurePersistence::WithSource("proptest-regressions"))),
        source_file: Some(file!()),
        ..PropConfig::with_cases(32)
    };
    let collected = std::cell::RefCell::new(Vec::with_capacity(cfg.cases as usize + 8));
    TestRunner::new(cfg.clone())
        .run(&strategy, |steps| {
            collected.borrow_mut().push(steps);
            Ok(())
        })
        .expect("generate incremental_digests cases");
    let collected = collected.into_inner();
    let workers = crate::common::workers(6);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failed = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                while !failed.load(std::sync::atomic::Ordering::Relaxed) {
                    let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if idx >= collected.len() {
                        break;
                    }
                    if check_random_visibility_steps(collected[idx].clone()).is_err() {
                        failed.store(true, std::sync::atomic::Ordering::Relaxed);
                        break;
                    }
                }
            });
        }
    });
    if failed.load(std::sync::atomic::Ordering::Relaxed) {
        TestRunner::new(cfg).run(&strategy, check_random_visibility_steps).unwrap();
    }
}

#[test]
fn new_message_storm_preserves_warmed_rows_and_rollback_preserves_digests() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    apply(&conn, 1, 10, "message.send", &id(100), json!({"channel_id":id(20),"text":"a message to react to"}), 20);
    assert_eq!(warm(&conn, &[None]), 20);
    check(&conn, &[None]);
    let count = digests::verify(&conn).unwrap();
    for n in 101..120 {
        let (kind, entity, payload) = match n % 6 {
            0 => ("message.pin", id(100), json!({"message_id":id(100)})),
            1 => (
                "reaction.add",
                id(100),
                json!({"target_type":"message","target_id":id(100),"member_id":id(80),"emoji":"x"}),
            ),
            2 => ("read.mark", id(100), json!({"channel_id":id(20),"message_id":id(100)})),
            3 => ("handover.ack", id(100), json!({"message_id":id(100),"member_id":id(80)})),
            4 => ("checklist.set", id(100), json!({"message_id":id(100),"member_id":id(80),"item_id":"a","done":true})),
            _ => ("attachment.create", id(60 + (n % 2) as u8), json!({"blob_hash":"a".repeat(64),"name":"file"})),
        };
        apply(&conn, 1, 10, kind, &entity, payload, n as u64);
        assert_eq!(digests::verify(&conn).unwrap(), count, "{kind} is ordinary: it drops no warmed row");
        check(&conn, &[None]);
    }
    for n in 120..130 {
        apply(
            &conn,
            1,
            10,
            "message.send",
            &id(n),
            json!({"channel_id":id(20),"text":"ordinary new message"}),
            n as u64,
        );
        assert_eq!(digests::verify(&conn).unwrap(), count, "ordinary sends do not drop any warmed row");
        check(&conn, &[None]);
    }
    conn.execute_batch("SAVEPOINT rolled_back_batch").unwrap();
    apply(&conn, 1, 10, "space.leave", &id(10), json!({"account_id":id(2)}), 999);
    // Only the account that left: every space row of it can be stale (another scope's op may name
    // this space's items), and no other account's can.
    for account in warmed() {
        for space in spaces() {
            assert_eq!(
                stored(&conn, &id(account), &scope(space), None),
                account != 2,
                "account {account}, space {space} after a leave"
            );
        }
    }
    digests::verify(&conn).unwrap();
    conn.execute_batch("ROLLBACK TO rolled_back_batch; RELEASE rolled_back_batch").unwrap();
    assert_eq!(digests::verify(&conn).unwrap(), count);
    check(&conn, &[None]);
    project::rebuild(&mut conn).unwrap();
    assert_eq!(digests::verify(&conn).unwrap(), 0);
    assert_eq!(warm(&conn, &[None]), 20);
    apply(&conn, 1, 10, "message.send", &fresh(7), json!({"channel_id":id(20),"text":"after the rebuild"}), 1000);
    check(&conn, &[None]);
}

/// The witness decides whether a catch-up segment is published, so an ordinary space op that
/// cannot move a visibility input leaves it alone (a read mark is one op in ten at 2 M ops, D8),
/// and a space kind nobody proved must drop every cached row - the moved witness would otherwise
/// keep a stale row alive. (The 76f5518a review: reaction, read, attachment, ack and tick ops
/// were on the risky default.)
#[test]
fn ordinary_space_kinds_leave_the_witness_alone_and_an_unknown_one_drops_every_row() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    let witness = |c: &Connection| -> i64 {
        c.query_row(
            "SELECT coalesce((SELECT CAST(value AS INTEGER) FROM server_meta WHERE key='digest_visibility_version'), 0)",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let count = warm(&conn, &[None]);
    assert!(count > 0);
    check(&conn, &[None]);
    let ordinary = [
        ("reaction.add", id(100), json!({"target_type":"message","target_id":id(100),"member_id":id(80),"emoji":"x"})),
        (
            "reaction.remove",
            id(100),
            json!({"target_type":"message","target_id":id(100),"member_id":id(80),"emoji":"x"}),
        ),
        ("read.mark", id(100), json!({"channel_id":id(20),"message_id":id(100)})),
        ("read.set", id(100), json!({"channel_id":id(20),"message_id":id(100)})),
        ("attachment.create", id(61), json!({"blob_hash":"a".repeat(64),"name":"file"})),
        ("attachment.set", id(61), json!({"alt_text":"a label"})),
        ("handover.ack", id(100), json!({"message_id":id(100),"member_id":id(80)})),
        ("checklist.set", id(100), json!({"message_id":id(100),"member_id":id(80),"item_id":"a","done":true})),
    ];
    for (kind, entity, payload) in ordinary {
        let before = witness(&conn);
        apply(&conn, 1, 10, kind, &entity, payload, 60);
        assert_eq!(witness(&conn), before, "{kind} moves no witness");
        assert_eq!(digests::verify(&conn).unwrap(), count, "{kind} drops no warmed row");
        check(&conn, &[None]);
    }
    // A kind this build does not know, in a space: risky by default, so the witness moves and every
    // cached row goes.
    let before = witness(&conn);
    {
        let next: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM op", [], |r| r.get(0)).unwrap();
        let op = Op {
            id: new_id(next as u64 + 1000, [241; 10]),
            kind: "poll.cast".into(),
            v: 1,
            scope: scope(10),
            entity_id: Some(id(120)),
            hlc: Hlc::new(90, 0, 1),
            device_at: 90,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload: json!({"poll_id": id(120)}),
            seq: None,
            account_id: Some(id(1)),
            device_id: Some(id(200)),
            occurred_at: Some(90),
            received_at: Some(next),
            unit: Vec::new(),
        };
        conn.execute_batch("SAVEPOINT unknown_kind").unwrap();
        let op = Op { seq: Some(oplog::insert(&conn, &op, false, false).unwrap()), ..op };
        project::after_insert(&conn, &op).unwrap();
        conn.execute_batch("RELEASE unknown_kind").unwrap();
    }
    assert_eq!(witness(&conn), before + 1, "an unknown space kind is risky by default");
    assert_eq!(digests::verify(&conn).unwrap(), 0, "and drops every cached row");
}

#[test]
fn upgrade_restore_and_purge_start_correct_or_empty() {
    let root = common::http_test_dir("digest-lifecycle");
    let mut cfg = chorus_server::config::Config::default();
    cfg.server.data_dir = root.join("data");
    let mut conn = db::open(&cfg.db_path()).unwrap();
    // An older build's schema: everything before `0040_key_root`, with its Rust steps (`apply_bare`); the upgrade runs 0040 and every later migration.
    let previous = db::MIGRATIONS.iter().position(|(name, _)| *name == "0040_key_root").unwrap();
    for (name, sql) in &db::MIGRATIONS[..previous] {
        db::apply_bare(&conn, name, sql).unwrap();
    }
    db::set_meta(&conn, "schema_version", &previous.to_string()).unwrap();
    assert_eq!(db::migrate(&mut conn).unwrap(), db::MIGRATIONS.len() - previous);
    assert_eq!(digests::verify(&conn).unwrap(), 0, "a fresh migration starts with no rows");
    // The use-order migration replaces the disposable table, twice if it is ever replayed.
    let (_, use_order) = db::MIGRATIONS.iter().find(|(name, _)| *name == "0027_digest_use_order").unwrap();
    conn.execute_batch(use_order).unwrap();
    conn.execute_batch(use_order).unwrap();
    assert_eq!(digests::verify(&conn).unwrap(), 0, "a replayed migration leaves an empty cache");
    setup(&conn);
    apply(&conn, 1, 10, "message.send", &id(40), json!({"channel_id":id(20),"text":"purge me"}), 99);
    // A migrated database's first rows are filled, not carried; comparing after an append is what
    // proves the incremental path there.
    assert_eq!(warm(&conn, &[None]), 20);
    apply(&conn, 1, 10, "message.send", &fresh(1), json!({"channel_id":id(20),"text":"after the upgrade"}), 101);
    check(&conn, &[None]);
    let snapshot = chorus_server::backup::create(&cfg, Some(&root.join("snapshot"))).unwrap();
    chorus_server::backup::restore(&snapshot, &root.join("restored")).unwrap();
    let restored = db::open(&root.join("restored/chorus.db")).unwrap();
    assert_eq!(digests::verify(&restored).unwrap(), 0, "restore keeps the disposable cache empty");
    assert_eq!(warm(&restored, &[None]), 20);
    apply(&restored, 1, 10, "message.send", &fresh(2), json!({"channel_id":id(20),"text":"after the restore"}), 201);
    check(&restored, &[None]);
    chorus_server::purge::run(&cfg, &mut conn, &chorus_server::purge::Target::Message(id(40)), "test").unwrap();
    assert_eq!(digests::verify(&conn).unwrap(), 0, "purge clears every row");
    assert_eq!(warm(&conn, &[None]), 20);
    apply(&conn, 1, 10, "message.send", &fresh(3), json!({"channel_id":id(20),"text":"after the purge"}), 301);
    check(&conn, &[None]);
    drop(restored);
    drop(conn);
    project::rebuild_swap(&cfg.db_path()).unwrap();
    let rebuilt = db::open(&cfg.db_path()).unwrap();
    assert_eq!(digests::verify(&rebuilt).unwrap(), 0, "a swapped rebuild ends with no rows");
    assert_eq!(warm(&rebuilt, &[None]), 20);
    apply(&rebuilt, 1, 10, "message.send", &fresh(4), json!({"channel_id":id(20),"text":"after the rebuild"}), 401);
    check(&rebuilt, &[None]);
    drop(rebuilt);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn readonly_miss_does_not_fill_and_writer_fill_is_reused() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    let db = db::Db::new(conn, 2).unwrap();
    {
        let reader = db.read(chorus_server::metrics::Class::RestRead);
        let full = chorus_server::access::read::visible_digest(&reader, &id(2), &scope(10)).unwrap();
        assert_eq!(digests::digest_in(&reader, &id(2), &scope(10), None).unwrap(), full);
        assert_eq!(digests::verify(&reader).unwrap(), 0);
    }
    {
        let writer = db.write(chorus_server::metrics::Class::Catchup);
        digests::digest_in(&writer, &id(2), &scope(10), None).unwrap();
    }
    let reader = db.read(chorus_server::metrics::Class::RestRead);
    assert!(digests::cached(&reader, &id(2), &scope(10)).unwrap().is_some());
    assert_eq!(digests::verify(&reader).unwrap(), 1);
    assert_eq!(
        digests::digest_in(&reader, &id(2), &scope(10), None).unwrap(),
        chorus_server::access::read::visible_digest_in(&reader, &id(2), &scope(10), None).unwrap()
    );
}

#[test]
fn two_window_cutoffs_stay_warm_across_alternating_reads() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    // A phone at cutoff 0 and a browser at cutoff 30 of the same account: both rows and every
    // full row exist before the first append.
    assert_eq!(warm(&conn, &[None, Some(0), Some(30)]), 60);
    check(&conn, &[None, Some(0), Some(30)]);
    for n in 0..3u64 {
        // Alternating reads of the two cutoffs must not evict either one...
        check(&conn, &[Some(0)]);
        check(&conn, &[Some(30)]);
        apply(
            &conn,
            1,
            10,
            "message.send",
            &id(120 + n as u8),
            json!({"channel_id":id(20),"text":"windowed append"}),
            400 + n,
        );
        // ...and the append updated both rows, each by its own cutoff.
        assert_eq!(digests::verify(&conn).unwrap(), 60, "both cutoffs and every full row survived");
        check(&conn, &[None, Some(0), Some(30)]);
    }
    for account in warmed() {
        for space in spaces() {
            assert!(digests::cached(&conn, &id(account), &scope(space)).unwrap().is_some());
        }
    }
}

#[test]
fn a_fifth_cutoff_evicts_the_least_recently_used_one() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    assert_eq!(warm(&conn, &[None]), 20);
    let fill = |conn: &Connection, cutoff: i64| {
        for account in warmed() {
            for space in spaces() {
                digests::digest_in(conn, &id(account), &scope(space), Some(cutoff)).unwrap();
            }
        }
    };
    for cutoff in [11, 12, 13, 14] {
        fill(&conn, cutoff);
    }
    assert_eq!(digests::verify(&conn).unwrap(), 100, "every full row plus four cutoffs for it");
    check(&conn, &[None, Some(11), Some(12), Some(13), Some(14)]);
    // 11 and 12 are used again, so 13 is now each pair's least recently used cutoff.
    check(&conn, &[Some(11)]);
    check(&conn, &[Some(12)]);
    fill(&conn, 15);
    assert_eq!(digests::verify(&conn).unwrap(), 100, "the fifth cutoff evicted exactly one row");
    check(&conn, &[None, Some(11), Some(12), Some(14), Some(15)]);
    for account in warmed() {
        for space in spaces() {
            assert!(!stored(&conn, &id(account), &scope(space), Some(13)), "the least recently used cutoff gave way");
            assert!(stored(&conn, &id(account), &scope(space), Some(15)), "the newest cutoff stayed");
        }
    }
}

#[test]
fn window_churn_never_evicts_the_full_row() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    assert_eq!(warm(&conn, &[None]), 20);
    for cutoff in 0..12 {
        for account in warmed() {
            for space in spaces() {
                digests::digest_in(&conn, &id(account), &scope(space), Some(cutoff)).unwrap();
            }
        }
    }
    assert_eq!(digests::verify(&conn).unwrap(), 100, "a pair never holds more than four cutoffs");
    for account in warmed() {
        for space in spaces() {
            assert!(
                digests::cached(&conn, &id(account), &scope(space)).unwrap().is_some(),
                "window churn never evicts the full row"
            );
            for cutoff in 8..12 {
                assert!(stored(&conn, &id(account), &scope(space), Some(cutoff)), "the four newest stay");
            }
            assert!(!stored(&conn, &id(account), &scope(space), Some(7)), "the oldest went");
        }
    }
    check(&conn, &[None, Some(8), Some(9), Some(10), Some(11)]);
}

#[test]
fn late_parent_of_a_superseded_thread_create_changes_old_visibility() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    apply(
        &conn,
        1,
        11,
        "channel.create",
        &id(30),
        json!({"space_id":id(11),"kind":"thread","parent_message_id":id(41)}),
        47,
    );
    apply(
        &conn,
        1,
        11,
        "channel.create",
        &id(30),
        json!({"space_id":id(11),"kind":"thread","parent_message_id":id(42)}),
        48,
    );
    assert_eq!(warm(&conn, &[None]), 20);
    check(&conn, &[None]);
    // The channel row now points at 42, but the old create still tests visibility of 41: only the
    // log's own `$.parent_message_id` reference can find it.
    apply(&conn, 2, 10, "message.send", &id(41), json!({"channel_id":id(20),"text":"late old parent"}), 223);
    after_change(&conn, None, 1);
}

#[test]
fn space_role_definition_and_assignment_hide_earlier_messages() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    apply(&conn, 1, 10, "message.send", &id(50), json!({"channel_id":id(20),"text":"for the members"}), 20);
    assert_eq!(warm(&conn, &[None]), 20);
    check(&conn, &[None]);
    // A role defined by this op and then actually given to account 2: `roles` alone changes
    // nothing, the assignment is what changes what account 2 may view.
    apply(&conn, 1, 10, "space.set_roles", &id(10), json!({"roles":[{"id":"custom","name":"Custom","perms":[]}]}), 30);
    // A role definition is read as every present member's base set, so *all* their space rows go
    // (another scope's ops can name this space's items, and their visibility moves with it); the
    // owner's rows are dropped with them, which is harmless and keeps the rule one query.
    for account in ACCOUNTS {
        for space in SPACES {
            assert!(!stored(&conn, &id(account), &scope(space), None), "account {account}, space {space}");
        }
    }
    digests::verify(&conn).unwrap();
    apply(&conn, 1, 10, "space.set_role", &id(10), json!({"account_id":id(2),"role":"custom"}), 31);
    after_change(&conn, None, 2);
    let reader = chorus_server::access::read::visible_digest_in(&conn, &id(2), &scope(10), None).unwrap();
    let owner = chorus_server::access::read::visible_digest_in(&conn, &id(1), &scope(10), None).unwrap();
    assert_ne!(reader, owner, "the stripped role really did change what account 2 can see");
}

#[test]
fn a_space_history_denial_hides_messages_from_before_a_rejoin() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    apply(&conn, 1, 10, "message.send", &id(57), json!({"channel_id":id(20),"text":"before the rejoin"}), 20);
    // Account 2 leaves and rejoins, so its current stretch in the space starts after that message.
    apply(&conn, 1, 10, "space.leave", &id(10), json!({"account_id":id(2)}), 21);
    apply(&conn, 1, 10, "space.join", &id(10), json!({"account_id":id(2)}), 22);
    assert_eq!(warm(&conn, &[None]), 20);
    check(&conn, &[None]);
    let message = |conn: &Connection| {
        chorus_server::oplog::scope_after(conn, &scope(10), 0, 100)
            .unwrap()
            .into_iter()
            .find(|o| o.entity_id.as_deref() == Some(id(57).as_str()))
            .unwrap()
    };
    assert!(
        chorus_server::access::read::op_visible_to(&conn, &id(2), &message(&conn)).unwrap(),
        "history is on for members"
    );
    // Denying `history` for *everyone* (a role-level space permission) hides the message for every
    // account whose current stretch began after it — not for the author, and not for account 3,
    // which never left. A rule that dropped only the op's author would leave account 2's row stale.
    apply(
        &conn,
        1,
        10,
        "space.set_permission",
        &id(10),
        json!({"target_type":"role","target_id":"everyone","allow":[],"deny":["history"]}),
        23,
    );
    assert!(
        !chorus_server::access::read::op_visible_to(&conn, &id(2), &message(&conn)).unwrap(),
        "the history rule really did hide the earlier message for account 2"
    );
    // Nothing is compared by counts here: the denial also *adds* an op. The dropped row is what
    // `verify` checks — a stale survivor fails it — and only then may the cache be refilled.
    digests::verify(&conn).expect("every surviving row is still a full refold");
    assert!(!stored(&conn, &id(2), &scope(10), None), "account 2's row of this space went");
    after_change(&conn, None, 24);
}

#[test]
fn settings_sharing_archive_and_edits_keep_every_warm_row_and_a_rename_drops_them() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    assert_eq!(warm(&conn, &[None]), 20);
    check(&conn, &[None]);
    // None of these are read by a visibility predicate (`visibility.rs`, `perms.rs`): a space's
    // sharing policy, a channel's name/settings/archived_at/deleted_at and a message's text are
    // views, not rules. They must keep every row, and every row must still be right (a stale
    // survivor would be checked by `verify` as well).
    let count = digests::verify(&conn).unwrap();
    for (kind, entity, payload) in [
        ("space.set_sharing", id(10), json!({"member_names":false})),
        ("channel.set", id(20), json!({"name":"renamed"})),
        ("channel.archive", id(20), json!({})),
        ("channel.unarchive", id(20), json!({})),
        ("channel.delete", id(20), json!({})),
        ("channel.restore", id(20), json!({})),
    ] {
        apply(&conn, 1, 10, kind, &entity, payload, 20);
        assert_eq!(digests::verify(&conn).unwrap(), count, "{kind} drops no warmed row");
        check(&conn, &[None]);
    }
    // A rename runs the full space fold, which recomputes `roles` too: the members' rows of that
    // space go (the other accounts' and the other spaces' rows cannot be stale). This is the
    // conservative drop that hid the arrival-order role projector until Astra found it.
    apply(&conn, 1, 10, "space.set", &id(10), json!({"name":"renamed"}), 20);
    // Every space row of every account that can answer for this space's items goes: another
    // scope's op can name them, so its rows are not safe either.
    for account in ACCOUNTS {
        for space in SPACES {
            assert!(
                !stored(&conn, &id(account), &scope(space), None),
                "account {account}, space {space} after a rename"
            );
        }
    }
    assert_eq!(
        digests::verify(&conn).unwrap(),
        5,
        "the members' and owner's space rows went; the guest's five survive (a rename tells it nothing)"
    );
    assert!(warm(&conn, &[None]) > 0);
    check(&conn, &[None]);
    // The pin the cache does need to hear about: a view permission change still drops (it reaches
    // earlier ops of every scope through early references).
    apply(
        &conn,
        1,
        10,
        "channel.set_permission",
        &id(20),
        json!({"target_type":"role","target_id":"everyone","allow":[],"deny":["view"]}),
        21,
    );
    assert_eq!(
        digests::verify(&conn).unwrap(),
        5,
        "a view permission change drops every member's and the owner's row; the guest's five stay"
    );
    after_change(&conn, None, 5);
}

#[test]
fn a_late_channel_create_reveals_messages_that_named_it() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    // A public message in a channel nobody has seen yet: it stays hidden until the channel is.
    apply(&conn, 1, 10, "message.send", &id(51), json!({"channel_id":id(40),"text":"early bird"}), 20);
    assert_eq!(warm(&conn, &[None]), 20);
    check(&conn, &[None]);
    apply(&conn, 1, 10, "channel.create", &id(40), json!({"space_id":id(10),"kind":"text","name":"late"}), 21);
    after_change(&conn, None, 6);
    assert_eq!(
        chorus_server::access::read::visible_digest_in(&conn, &id(2), &scope(10), None).unwrap(),
        digests::digest_in(&conn, &id(2), &scope(10), None).unwrap(),
        "account 2 now sees the message and its own channel"
    );
}

#[test]
fn an_attachment_link_reveals_an_earlier_attach_op() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    apply(&conn, 1, 10, "attachment.create", &id(60), json!({"blob_hash":"a".repeat(64),"name":"file"}), 20);
    assert_eq!(warm(&conn, &[None]), 20);
    check(&conn, &[None]);
    // The send has no earlier reference to its own id: only the file makes it risky, because the
    // attachment op becomes reachable through this message.
    apply(&conn, 1, 10, "message.send", &id(52), json!({"channel_id":id(20),"text":"","attachments":[id(60)]}), 21);
    after_change(&conn, None, 7);
}

#[test]
fn a_pin_before_its_message_is_found_when_the_message_arrives() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    // The pin names the message only as its entity — no payload reference at all — and it cannot
    // be seen until the message is.
    apply(&conn, 1, 10, "message.pin", &id(53), json!({}), 20);
    assert_eq!(warm(&conn, &[None]), 20);
    check(&conn, &[None]);
    apply(&conn, 1, 10, "message.send", &id(53), json!({"channel_id":id(20),"text":"pinned later"}), 21);
    after_change(&conn, None, 8);
}

#[test]
fn a_payload_only_message_reference_is_found_when_the_message_arrives() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    // An edit whose entity is not the message: only `payload.message_id` names it.
    apply(&conn, 1, 10, "message.edit", &fresh(60), json!({"message_id":id(54),"text":"payload-keyed"}), 20);
    assert_eq!(warm(&conn, &[None]), 20);
    check(&conn, &[None]);
    apply(&conn, 1, 10, "message.send", &id(54), json!({"channel_id":id(20),"text":"now it exists"}), 21);
    after_change(&conn, None, 9);
}

#[test]
fn a_payload_only_reaction_target_is_found_when_the_message_arrives() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    // A reaction whose entity is not its target: only `payload.target_id` names the message.
    apply(
        &conn,
        1,
        10,
        "reaction.add",
        &fresh(61),
        json!({"target_type":"message","target_id":id(55),"member_id":id(80),"emoji":"x"}),
        20,
    );
    assert_eq!(warm(&conn, &[None]), 20);
    check(&conn, &[None]);
    apply(&conn, 1, 10, "message.send", &id(55), json!({"channel_id":id(20),"text":"reacted to later"}), 21);
    after_change(&conn, None, 10);
}

#[test]
fn a_guest_override_reveals_earlier_channel_messages() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    apply(&conn, 1, 10, "message.send", &id(56), json!({"channel_id":id(20),"text":"shared out later"}), 20);
    assert_eq!(warm(&conn, &[None]), 20);
    check(&conn, &[None]);
    // Account 4 is not in the space: an account override granting it `view` is its only door.
    let before = digests::digest_in(&conn, &id(GUEST), &scope(10), None).unwrap();
    let rows = digests::verify(&conn).unwrap();
    apply(
        &conn,
        1,
        10,
        "channel.set_permission",
        &id(20),
        json!({"target_type":"account","target_id":id(GUEST),"allow":["view"],"deny":[]}),
        21,
    );
    // Only the named account's rows can be stale: the members' and the owner's do not read an
    // account-level override on this channel. The drop is "every space scope, for that account"
    // (another scope's op can name this space's items), so all five of the guest's rows go.
    assert!(!stored(&conn, &id(GUEST), &scope(10), None), "the guest's row went");
    assert_eq!(digests::verify(&conn).unwrap(), rows - 5, "every other row is still a full refold");
    assert!(warm(&conn, &[None]) > 0);
    apply(&conn, 1, 10, "message.send", &fresh(11), json!({"channel_id":id(20),"text":"ordinary"}), 22);
    check(&conn, &[None]);
    let after = digests::digest_in(&conn, &id(GUEST), &scope(10), None).unwrap();
    assert!(after.count > before.count, "the guest sees more once it may view the channel");
    // D-454: what was said before they were let in comes with `history` there, and only to them.
    let rows = warm(&conn, &[None]);
    apply(
        &conn,
        1,
        10,
        "channel.set_permission",
        &id(20),
        json!({"target_type":"account","target_id":id(GUEST),"allow":["view","history"],"deny":[]}),
        23,
    );
    assert!(!stored(&conn, &id(GUEST), &scope(10), None), "the guest's row went");
    assert_eq!(digests::verify(&conn).unwrap(), rows - 5, "every other row is still a full refold");
    warm(&conn, &[None]);
    check(&conn, &[None]);
    let all = digests::digest_in(&conn, &id(GUEST), &scope(10), None).unwrap();
    // the permission op itself is one of the ops a guest gets
    assert!(all.count > after.count + 1, "the earlier message was hidden, and is not any more");
    // taking `history` back hides it again
    apply(
        &conn,
        1,
        10,
        "channel.set_permission",
        &id(20),
        json!({"target_type":"account","target_id":id(GUEST),"allow":["view"],"deny":[]}),
        24,
    );
    warm(&conn, &[None]);
    check(&conn, &[None]);
    let less = digests::digest_in(&conn, &id(GUEST), &scope(10), None).unwrap();
    assert!(less.count <= all.count, "hidden again");
}

#[test]
fn a_message_edit_naming_a_file_links_nothing() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    apply(&conn, 1, 10, "message.send", &id(57), json!({"channel_id":id(20),"text":"no files yet"}), 20);
    apply(&conn, 1, 10, "attachment.create", &id(61), json!({"blob_hash":"b".repeat(64),"name":"file"}), 21);
    assert_eq!(warm(&conn, &[None]), 20);
    check(&conn, &[None]);
    let before = digests::digest_in(&conn, &id(2), &scope(10), None).unwrap();
    // An edit can't change a message's attachments (D-227, ENCRYPTION §3.3: every sealed field
    // binds the creating op's list), so an edit naming a file links nothing: the earlier attach op
    // stays out of reach, and the edit keeps every warm row.
    apply(
        &conn,
        1,
        10,
        "message.edit",
        &id(57),
        json!({"message_id":id(57),"text":"with a file","attachments":[id(61)]}),
        22,
    );
    let linked: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM item_attachment WHERE owner_type='message' AND owner_id=?1",
            rusqlite::params![id(57)],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(linked, 0, "the edit's attachments are not stored");
    assert_eq!(digests::verify(&conn).unwrap(), 20, "every warm row is kept, and is still a full refold");
    let after = digests::digest_in(&conn, &id(2), &scope(10), None).unwrap();
    assert_eq!(after.count, before.count + 1, "only the edit itself joined account 2's digest");
    apply(&conn, 1, 10, "message.send", &fresh(12), json!({"channel_id":id(20),"text":"ordinary"}), 23);
    check(&conn, &[None]);
}

#[test]
fn account_scopes_keep_their_rows_across_follows_and_buckets() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    let account = format!("account:{}", id(2));
    let mut digest = digests::digest_in(&conn, &id(2), &account, None).unwrap();
    assert_eq!(digest, chorus_server::access::read::visible_digest_in(&conn, &id(2), &account, None).unwrap());
    let rows = digests::verify(&conn).unwrap();
    assert_eq!(rows, 1);
    // Nothing here may touch a space row: account-scope ops are outside the risky sets.
    assert_eq!(warm(&conn, &[None]), 21, "one account row plus the twenty space rows");
    apply_in(&conn, 2, &account, "follow.accept", &id(90), json!({}), 20);
    apply_in(&conn, 2, &account, "bucket.assign", &id(91), json!({"follower_account_id":id(3)}), 21);
    assert_eq!(digests::verify(&conn).unwrap(), rows + 20, "no row was dropped by either op");
    digest = digests::digest_in(&conn, &id(2), &account, None).unwrap();
    assert!(digest.count >= 2, "both appends landed in the account digest");
    assert_eq!(digest, chorus_server::access::read::visible_digest_in(&conn, &id(2), &account, None).unwrap());
    // A window cutoff is only a space-scope idea; the account row stays the full one.
    assert_eq!(digests::digest_in(&conn, &id(2), &account, Some(5)).unwrap(), digest);
    assert_eq!(digests::verify(&conn).unwrap(), rows + 20);
    for s in SPACES {
        assert!(stored(&conn, &id(2), &scope(s), None));
    }
}

/// D8's scale audit: a permission override that names no visibility permission (`send`, `pin`,
/// `invite`, `react`) moves no predicate input, so it drops no digest row and moves no witness.
/// The load traffic's "deny pin to everyone" every 5 s used to drop every member's rows and refold
/// their digests; it now costs nothing.
#[test]
fn a_permission_change_that_names_no_view_or_history_keeps_every_warm_row() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    assert_eq!(warm(&conn, &[None]), 20);
    check(&conn, &[None]);
    let count = digests::verify(&conn).unwrap();
    for (kind, entity, payload) in [
        (
            "channel.set_permission",
            id(20),
            json!({"target_type":"role","target_id":"everyone","allow":[],"deny":["pin","send"]}),
        ),
        (
            "channel.set_permission",
            id(20),
            json!({"target_type":"account","target_id":id(2),"allow":["react"],"deny":[]}),
        ),
        (
            "space.set_permission",
            id(10),
            json!({"target_type":"role","target_id":"everyone","allow":["invite"],"deny":[]}),
        ),
        (
            "space.set_permission",
            id(10),
            json!({"target_type":"account","target_id":id(GUEST),"allow":[],"deny":["invite"]}),
        ),
    ] {
        apply(&conn, 1, 10, kind, &entity, payload.clone(), 30);
        assert_eq!(digests::verify(&conn).unwrap(), count, "{kind} {payload} drops no warmed row");
        check(&conn, &[None]);
    }
    // A `view` override in the same position still drops, so the rule is about the permission,
    // not about the kind.
    apply(
        &conn,
        1,
        10,
        "channel.set_permission",
        &id(20),
        json!({"target_type":"role","target_id":"everyone","allow":[],"deny":["view"]}),
        31,
    );
    assert_eq!(
        digests::verify(&conn).unwrap(),
        5,
        "a view denial still drops every member's and the owner's row (the guest's five stay)"
    );
    after_change(&conn, None, 32);
}

/// A rule is replaced whole, so an override that takes the last `view` or `history` away names neither: the rule
/// before it does. The rows of whom it reaches must go, and their devices must be asked to check again.
#[test]
fn a_permission_change_that_takes_view_or_history_back_drops_the_rows_too() {
    for (kind, entity, target, perm, left) in [
        ("channel.set_permission", id(20), json!({"target_type":"role","target_id":"everyone"}), "view", json!([])),
        (
            "channel.set_permission",
            id(20),
            json!({"target_type":"account","target_id":id(GUEST)}),
            "view",
            json!(["pin"]),
        ),
        ("space.set_permission", id(10), json!({"target_type":"role","target_id":"everyone"}), "history", json!([])),
    ] {
        for (allow, deny) in [(json!([perm]), json!([])), (json!([]), json!([perm]))] {
            let mut conn = db::open_memory().unwrap();
            db::migrate(&mut conn).unwrap();
            setup(&conn);
            let rule = |allow: &Value, deny: &Value| {
                let mut p = target.clone();
                p["allow"] = allow.clone();
                p["deny"] = deny.clone();
                p
            };
            apply(&conn, 1, 10, kind, &entity, rule(&allow, &deny), 30);
            assert!(warm(&conn, &[None]) > 0);
            check(&conn, &[None]);
            let rows = digests::verify(&conn).unwrap();
            apply(&conn, 1, 10, kind, &entity, rule(&json!([]), &left), 31);
            assert!(digests::verify(&conn).unwrap() < rows, "{kind} {target}: {allow} {deny} taken back drops rows");
            after_change(&conn, None, 32);
        }
    }
}

/// Astra's sequence (HIGH): a role definition arriving *after* a newer one must not win. The role
/// projector used to overwrite `space.roles` on arrival, so an offline older definition hid what
/// the newer one had revealed; a later `space.set` then refolded the space by the core's HLC rule
/// and made it visible again, while the narrowed invalidation kept the digest that excluded it. A
/// device could end incomplete while matching. Fails on 49ebfc64.
#[test]
fn an_older_role_definition_arriving_last_cannot_undo_a_newer_one() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    // Account 2 is a member with the custom role; account 1 sends it a message.
    apply(&conn, 1, 10, "space.set_role", &id(10), json!({"account_id": id(2), "role": "custom"}), 5);
    apply(&conn, 1, 10, "message.send", &id(50), json!({"channel_id": id(20), "text": "for the custom role"}), 6);
    let visible = |conn: &Connection| {
        chorus_server::access::read::op_visible_to(
            conn,
            &id(2),
            &oplog::scope_after(conn, &scope(10), 0, 100)
                .unwrap()
                .into_iter()
                .find(|o| o.entity_id.as_deref() == Some(id(50).as_str()))
                .unwrap(),
        )
        .unwrap()
    };
    // HLC 200 grants the role `view`; HLC 100 (an offline device, syncing later) would deny it.
    apply(
        &conn,
        1,
        10,
        "space.set_roles",
        &id(10),
        json!({"roles": [{"id": "custom", "name": "Custom", "perms": ["view", "history"]}]}),
        200,
    );
    assert!(visible(&conn), "the newer definition grants view");
    apply(
        &conn,
        1,
        10,
        "space.set_roles",
        &id(10),
        json!({"roles": [{"id": "custom", "name": "Custom", "perms": []}]}),
        100,
    );
    assert!(visible(&conn), "the older definition arrived last and must not win");
    // Warm the digest, then rename the space: the refold must not surface a different role set.
    assert!(warm(&conn, &[None]) > 0);
    apply(&conn, 1, 10, "space.set", &id(10), json!({"name": "Renamed"}), 300);
    digests::verify(&conn).expect("every surviving row is still a full refold");
    assert!(warm(&conn, &[None]) > 0);
    check(&conn, &[None]);
    // And the incremental projection is what a rebuild from the log produces.
    let roles = |conn: &Connection| -> String {
        conn.query_row("SELECT roles FROM space WHERE id=?1", [id(10)], |r| r.get(0)).unwrap()
    };
    let before = roles(&conn);
    project::rebuild(&mut conn).unwrap();
    assert_eq!(roles(&conn), before, "the incremental role projection equals a rebuild");
    drop(conn);
}

/// The same for a role *assignment*: two `space.set_role` ops for one account arriving newest
/// first must leave the account with the HLC winner's role, as a rebuild does.
#[test]
fn an_older_role_assignment_arriving_last_cannot_undo_a_newer_one() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    let role = |conn: &Connection| -> Option<String> {
        conn.query_row("SELECT role FROM space_member WHERE space_id=?1 AND account_id=?2", [id(10), id(2)], |r| {
            r.get(0)
        })
        .ok()
    };
    apply(&conn, 1, 10, "space.set_role", &id(10), json!({"account_id": id(2), "role": "admin"}), 200);
    apply(&conn, 1, 10, "space.set_role", &id(10), json!({"account_id": id(2), "role": "everyone"}), 100);
    assert_eq!(role(&conn).as_deref(), Some("admin"), "the HLC winner, not the last arrival");
    let before = role(&conn);
    project::rebuild(&mut conn).unwrap();
    assert_eq!(role(&conn), before, "the incremental role assignment equals a rebuild");
    drop(conn);
}

/// E2a (ENCRYPTION §9.1): two devices of one sealed account, one at its gate and one below it,
/// interleaved with appends of plain ops and of ops holding an envelope. After every step the
/// capable reader's cached digest is a full refold, the gated reader's digest is its own filtered
/// view (no envelope), and asking for the gated one never reads, stores or touches a row (option B:
/// `digests::RULE_VERSION` did not move for it).
#[test]
fn gated_and_capable_devices_of_one_account_interleave_with_appends() {
    use chorus_server::access::read::Reader;
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    let key_root = Op {
        id: new_id(1, [200; 10]),
        kind: "key.root".into(),
        v: 1,
        scope: format!("account:{}", id(2)),
        entity_id: None,
        hlc: Hlc::new(1, 0, 1),
        device_at: 1,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"epoch": 1}),
        seq: None,
        account_id: Some(id(2)),
        device_id: Some("d1".into()),
        occurred_at: Some(1),
        received_at: Some(1),
        unit: Vec::new(),
    };
    chorus_server::accounts::mark_sealed(&conn, &id(2), &key_root).unwrap();
    let envelope = || json!({"$s": 1, "k": "AAAAAAAAAAAAAAAAAAAAAA", "n": "AAAAAAAAAAAAAAAA", "c": "AAAA"});
    let account = format!("account:{}", id(2));
    let two = id(2);
    let capable = Reader::capable(&two);
    let gated = Reader { account: &two, gated: true };
    let rows = |conn: &Connection| -> Vec<(String, String, i64, i64, Vec<u8>)> {
        let mut st = conn
            .prepare("SELECT scope, account_id, window_at, at_seq, xor FROM scope_digest ORDER BY 1, 2, 3")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let mut held = 0u64;
    for step in 0..12u64 {
        let clock = 100 + step;
        match step % 4 {
            0 => apply(
                &conn,
                1,
                10,
                "message.send",
                &fresh(900 + step),
                json!({"channel_id":id(20),"text":"plain"}),
                clock,
            ),
            1 => {
                apply(&conn, 1, 10, "channel.set", &id(20), json!({"name": envelope()}), clock);
                held += 1;
            }
            2 => apply_in(&conn, 2, &account, "member.create", &fresh(900 + step), json!({"name": "Kai"}), clock),
            _ => {
                apply_in(&conn, 2, &account, "member.create", &fresh(900 + step), json!({"name": envelope()}), clock);
                held += 1;
            }
        }
        let mut gap = 0u64;
        for sc in [scope(10), account.clone()] {
            let c = digests::digest_for(&conn, capable, &sc, None).unwrap();
            assert_eq!(
                c,
                chorus_server::access::read::visible_digest_in(&conn, &id(2), &sc, None).unwrap(),
                "step {step} {sc}: capable"
            );
            let before = rows(&conn);
            let g = digests::digest_for(&conn, gated, &sc, None).unwrap();
            assert_eq!(rows(&conn), before, "step {step} {sc}: the gated reader left the cache alone");
            assert_eq!(
                g,
                chorus_server::access::read::visible_digest_for(&conn, gated, &sc, None).unwrap(),
                "step {step} {sc}: gated"
            );
            gap += c.count - g.count;
        }
        assert_eq!(gap, held, "step {step}: the gated digests leave out exactly the ops holding an envelope");
        digests::verify(&conn).unwrap();
    }
}
