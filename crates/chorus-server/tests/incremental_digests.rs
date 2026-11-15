//! Cache equality through out-of-order messages, history/permission churn and lifecycle work.
//!
//! Every comparison here is a *warm row against the reference*, never two refolds of the same log:
//! [`check`] first proves that the row it is about to compare exists and is current, so a miss
//! cannot pass as a comparison. An ordinary append on a warm cache must leave rows behind (the
//! tests assert that), and an invalidating op is followed by a rebuild, one ordinary append and
//! only then a comparison, so the incremental update of a freshly rebuilt row is covered too.
//! Every rule `digests::before_project` deletes rows on has a regression that fails when the rule
//! is removed; the rule-deletion table lives in `docs/NOTES.md` under "Rule-deletion check (G3b)".
mod common;

use chorus_core::{hlc::Hlc, id::new_id, op::Op, time::TimeSource};
use chorus_server::{db, digests, oplog, project, visibility};
use proptest::prelude::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

const ACCOUNTS: [u8; 3] = [1, 2, 3];
const SPACES: [u8; 2] = [10, 11];
/// Fixed, repeated window cutoffs: because the same cutoff comes back on the next step, its row
/// is warm when the test compares it instead of being refolded on the spot.
const CUTOFFS: [i64; 3] = [2, 9, 40];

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
    let next: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM op", [], |r| r.get(0)).unwrap();
    let mut op = Op {
        id: new_id(next as u64 + 1000, [240; 10]),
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
    };
    assert!(chorus_core::op::validate(&op).is_ok(), "{kind} must really be projectable");
    conn.execute_batch("SAVEPOINT cache_test_op").unwrap();
    op.seq = Some(oplog::insert(conn, &op, false, false).unwrap());
    project::after_insert(conn, &op).unwrap();
    conn.execute_batch("RELEASE cache_test_op").unwrap();
}

fn apply(conn: &Connection, author: u8, space: u8, kind: &str, entity: &str, payload: Value, clock: u64) {
    apply_in(conn, author, &scope(space), kind, entity, payload, clock);
}

fn setup(conn: &Connection) {
    for a in ACCOUNTS {
        conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [id(a)]).unwrap();
    }
    for s in SPACES {
        apply(conn, 1, s, "space.create", &id(s), json!({"name":"room","kind":"shared"}), 1);
        apply(conn, 1, s, "space.join", &id(s), json!({"account_id":id(2)}), 2);
        apply(conn, 1, s, "channel.create", &id(s + 10), json!({"space_id":id(s),"name":"chat","kind":"text"}), 3);
    }
}

/// Ask for every pair's digests, like a connecting device would; returns the rows this leaves.
fn warm(conn: &Connection, windows: &[Option<i64>]) -> usize {
    for a in ACCOUNTS {
        for s in SPACES {
            for w in windows {
                digests::digest_in(conn, &id(a), &scope(s), *w).unwrap();
            }
        }
    }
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

/// Compare stored rows with the reference. Each row is proven to be there before it is asked for,
/// so this can only ever compare a cached digest with an independent refold.
fn check(conn: &Connection, windows: &[Option<i64>]) {
    digests::verify(conn).unwrap();
    for a in ACCOUNTS {
        for s in SPACES {
            for w in windows {
                assert!(
                    stored(conn, &id(a), &scope(s), *w),
                    "no warm row to compare for account {a}, space {s}, window {w:?}"
                );
                let actual = digests::digest_in(conn, &id(a), &scope(s), *w).unwrap();
                let full = visibility::visible_digest_in(conn, &id(a), &scope(s), *w).unwrap();
                assert_eq!(actual, full, "account {a}, scope {s}, window {w:?}");
            }
        }
    }
    digests::verify(conn).unwrap();
}

/// An op that must invalidate: prove every space row went, rebuild the cache, apply one ordinary
/// append, then compare — so the incremental update of a freshly rebuilt row is what is checked.
fn after_invalidating(conn: &Connection, cutoff: Option<i64>, clock: u64) {
    assert_eq!(digests::verify(conn).unwrap(), 0, "an invalidating op drops every space row");
    assert!(warm(conn, &[None, cutoff]) > 0);
    apply(conn, 1, 10, "message.send", &fresh(clock), json!({"channel_id":id(20),"text":"ordinary append"}), clock);
    assert!(digests::verify(conn).unwrap() > 0, "an ordinary append keeps the warm rows");
    check(conn, &[None, cutoff]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn random_visibility_changes_always_equal_full_refolds(steps in prop::collection::vec((any::<u8>(), any::<u8>(), any::<bool>()), 1..48)) {
        let mut conn = db::open_memory().unwrap();
        db::migrate(&mut conn).unwrap();
        setup(&conn);
        prop_assert_eq!(warm(&conn, &[None, Some(CUTOFFS[0])]), 12);
        check(&conn, &[None, Some(CUTOFFS[0])]);
        for (i, (kind, value, flag)) in steps.into_iter().enumerate() {
            let s = if flag {10} else {11};
            let m = 40+value%4;
            let a = if value%3 == 0 {2} else {1};
            let clock = 10+(value as u64); // HLC order differs from arrival order.
            let cutoff = CUTOFFS[(i / 2) % CUTOFFS.len()];
            // The device asks for this cutoff before the op arrives, so the window row the op has
            // to update is warm — and the cutoff repeats on the next step, so it was asked for
            // again rather than filled at comparison time.
            prop_assert!(warm(&conn, &[None, Some(cutoff)]) > 0);
            let (k, e, p): (&str, String, Value) = match kind%22 {
                0 => ("message.edit",id(m),json!({"message_id":id(m),"text":"edit before send"})),
                1 | 2 => ("message.send",id(m),json!({"channel_id":id(s+10),"text":"hi","visibility":{"mode":if flag {"all"} else {"system_only"}}})),
                3 => ("message.forward",id(m),json!({"channel_id":id(s+10),"text":"forward","attachments":[id(60+value%2)]})),
                4 => ("message.edit",id(m),json!({"visibility":{"mode":if flag {"all"} else {"system_only"}},"attachments":[id(60+value%2)]})),
                5 => (if flag {"message.delete"} else {"message.restore"},id(m),json!({})),
                6 => ("channel.create",id(30),json!({"space_id":id(s),"kind":"thread","parent_message_id":id(m)})),
                7 => ("channel.set_permission",id(s+10),json!({"target_type":"account","target_id":if value%2==0 {id(2)} else {id(3)},"allow":if flag {json!(["view"])} else {json!([])},"deny":if flag {json!([])} else {json!(["view"])}})),
                8 => ("space.set_permission",id(s),json!({"target_type":"role","target_id":"everyone","allow":if flag {json!(["history"])} else {json!([])},"deny":if flag {json!([])} else {json!(["history"])}})),
                9 => (if flag {"space.join"} else {"space.leave"},id(s),json!({"account_id":id(2)})),
                10 => ("space.set_role",id(s),json!({"account_id":id(2),"role":"custom"})),
                11 => ("space.set_roles",id(s),json!({"roles":[{"id":"custom","name":"Custom","perms":if flag {json!(["view","history"])} else {json!([])}}]})),
                12 => ("attachment.create",id(60+value%2),json!({"blob_hash":"a".repeat(64),"name":"file"})),
                13 => ("reaction.add",id(m),json!({"target_type":"message","target_id":id(m),"member_id":id(80),"emoji":"x"})),
                14 => ("message.send",id(m),json!({"channel_id":id(30),"text":"thread child"})),
                15 => (if flag {"channel.delete"} else {"channel.restore"},id(s+10),json!({})),
                16 => ("channel.set",id(s+10),json!({"name":"renamed"})),
                17 => (if flag {"space.create"} else {"space.set"},id(s),if flag {json!({"name":"renamed","kind":"shared"})} else {json!({"name":"renamed"})}),
                18 => ("space.set_sharing",id(s),json!({"member_names":flag})),
                19 => ("channel.create",id(31+value%3),json!({"space_id":id(s),"kind":"text","name":"late channel"})),
                // names a message only through payload.message_id: its entity is another id
                20 => ("message.edit",fresh(300+i as u64),json!({"message_id":id(m),"text":"payload-keyed edit"})),
                // D-132: an ack or tick names its handover message in the entity and the payload
                _ => (if flag {"handover.ack"} else {"checklist.set"},id(m),if flag {json!({"message_id":id(m),"member_id":id(80)})} else {json!({"message_id":id(m),"member_id":id(80),"item_id":"a","done":true})}),
            };
            apply(&conn,a,s,k,&e,p,clock);
            if digests::verify(&conn).unwrap() == 0 {
                // This op dropped the cache: rebuild it, then one ordinary append, so the
                // comparison below runs against an incrementally updated fresh row.
                prop_assert!(warm(&conn, &[None, Some(cutoff)]) > 0);
                apply(&conn,1,s,"message.send",&fresh(5000+i as u64),json!({"channel_id":id(s+10),"text":"ordinary"}),9000+i as u64);
                prop_assert!(digests::verify(&conn).unwrap() > 0);
            }
            check(&conn, &[None, Some(cutoff)]);
        }
    }
}

#[test]
fn new_message_storm_preserves_warmed_rows_and_rollback_preserves_digests() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    apply(&conn, 1, 10, "message.send", &id(100), json!({"channel_id":id(20),"text":"a message to react to"}), 20);
    assert_eq!(warm(&conn, &[None]), 6);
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
    assert_eq!(digests::verify(&conn).unwrap(), 0);
    conn.execute_batch("ROLLBACK TO rolled_back_batch; RELEASE rolled_back_batch").unwrap();
    assert_eq!(digests::verify(&conn).unwrap(), count);
    check(&conn, &[None]);
    project::rebuild(&mut conn).unwrap();
    assert_eq!(digests::verify(&conn).unwrap(), 0);
    assert_eq!(warm(&conn, &[None]), 6);
    apply(&conn, 1, 10, "message.send", &fresh(7), json!({"channel_id":id(20),"text":"after the rebuild"}), 1000);
    check(&conn, &[None]);
}

#[test]
fn upgrade_restore_and_purge_start_correct_or_empty() {
    let root = common::http_test_dir("digest-lifecycle");
    let mut cfg = chorus_server::config::Config::default();
    cfg.server.data_dir = root.join("data");
    let mut conn = db::open(&cfg.db_path()).unwrap();
    let previous = db::MIGRATIONS.len() - 1;
    for (_, sql) in &db::MIGRATIONS[..previous] {
        conn.execute_batch(sql).unwrap();
    }
    db::set_meta(&conn, "schema_version", &previous.to_string()).unwrap();
    assert_eq!(db::migrate(&mut conn).unwrap(), 1);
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
    assert_eq!(warm(&conn, &[None]), 6);
    apply(&conn, 1, 10, "message.send", &fresh(1), json!({"channel_id":id(20),"text":"after the upgrade"}), 101);
    check(&conn, &[None]);
    let snapshot = chorus_server::backup::create(&cfg, Some(&root.join("snapshot"))).unwrap();
    chorus_server::backup::restore(&snapshot, &root.join("restored")).unwrap();
    let restored = db::open(&root.join("restored/chorus.db")).unwrap();
    assert_eq!(digests::verify(&restored).unwrap(), 0, "restore keeps the disposable cache empty");
    assert_eq!(warm(&restored, &[None]), 6);
    apply(&restored, 1, 10, "message.send", &fresh(2), json!({"channel_id":id(20),"text":"after the restore"}), 201);
    check(&restored, &[None]);
    chorus_server::purge::run(&cfg, &mut conn, &chorus_server::purge::Target::Message(id(40)), "test").unwrap();
    assert_eq!(digests::verify(&conn).unwrap(), 0, "purge clears every row");
    assert_eq!(warm(&conn, &[None]), 6);
    apply(&conn, 1, 10, "message.send", &fresh(3), json!({"channel_id":id(20),"text":"after the purge"}), 301);
    check(&conn, &[None]);
    drop(restored);
    drop(conn);
    project::rebuild_swap(&cfg.db_path()).unwrap();
    let rebuilt = db::open(&cfg.db_path()).unwrap();
    assert_eq!(digests::verify(&rebuilt).unwrap(), 0, "a swapped rebuild ends with no rows");
    assert_eq!(warm(&rebuilt, &[None]), 6);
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
        let full = visibility::visible_digest(&reader, &id(2), &scope(10)).unwrap();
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
        visibility::visible_digest_in(&reader, &id(2), &scope(10), None).unwrap()
    );
}

#[test]
fn two_window_cutoffs_stay_warm_across_alternating_reads() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    // A phone at cutoff 0 and a browser at cutoff 30 of the same account: both rows and every
    // full row exist before the first append.
    assert_eq!(warm(&conn, &[None, Some(0), Some(30)]), 18);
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
        assert_eq!(digests::verify(&conn).unwrap(), 18, "both cutoffs and every full row survived");
        check(&conn, &[None, Some(0), Some(30)]);
    }
    for account in ACCOUNTS {
        for space in SPACES {
            assert!(digests::cached(&conn, &id(account), &scope(space)).unwrap().is_some());
        }
    }
}

#[test]
fn a_fifth_cutoff_evicts_the_least_recently_used_one() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    assert_eq!(warm(&conn, &[None]), 6);
    let fill = |conn: &Connection, cutoff: i64| {
        for account in ACCOUNTS {
            for space in SPACES {
                digests::digest_in(conn, &id(account), &scope(space), Some(cutoff)).unwrap();
            }
        }
    };
    for cutoff in [11, 12, 13, 14] {
        fill(&conn, cutoff);
    }
    assert_eq!(digests::verify(&conn).unwrap(), 30, "every full row plus four cutoffs for it");
    check(&conn, &[None, Some(11), Some(12), Some(13), Some(14)]);
    // 11 and 12 are used again, so 13 is now each pair's least recently used cutoff.
    check(&conn, &[Some(11)]);
    check(&conn, &[Some(12)]);
    fill(&conn, 15);
    assert_eq!(digests::verify(&conn).unwrap(), 30, "the fifth cutoff evicted exactly one row");
    check(&conn, &[None, Some(11), Some(12), Some(14), Some(15)]);
    for account in ACCOUNTS {
        for space in SPACES {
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
    assert_eq!(warm(&conn, &[None]), 6);
    for cutoff in 0..12 {
        for account in ACCOUNTS {
            for space in SPACES {
                digests::digest_in(&conn, &id(account), &scope(space), Some(cutoff)).unwrap();
            }
        }
    }
    assert_eq!(digests::verify(&conn).unwrap(), 30, "a pair never holds more than four cutoffs");
    for account in ACCOUNTS {
        for space in SPACES {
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
    assert_eq!(warm(&conn, &[None]), 6);
    check(&conn, &[None]);
    // The channel row now points at 42, but the old create still tests visibility of 41: only the
    // log's own `$.parent_message_id` reference can find it.
    apply(&conn, 2, 10, "message.send", &id(41), json!({"channel_id":id(20),"text":"late old parent"}), 223);
    after_invalidating(&conn, None, 1);
}

#[test]
fn space_role_definition_and_assignment_hide_earlier_messages() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    apply(&conn, 1, 10, "message.send", &id(50), json!({"channel_id":id(20),"text":"for the members"}), 20);
    assert_eq!(warm(&conn, &[None]), 6);
    check(&conn, &[None]);
    // A role defined by this op and then actually given to account 2: `roles` alone changes
    // nothing, the assignment is what changes what account 2 may view.
    apply(&conn, 1, 10, "space.set_roles", &id(10), json!({"roles":[{"id":"custom","name":"Custom","perms":[]}]}), 30);
    assert_eq!(digests::verify(&conn).unwrap(), 0, "a role change is conservatively invalidating");
    apply(&conn, 1, 10, "space.set_role", &id(10), json!({"account_id":id(2),"role":"custom"}), 31);
    after_invalidating(&conn, None, 2);
    let reader = visibility::visible_digest_in(&conn, &id(2), &scope(10), None).unwrap();
    let owner = visibility::visible_digest_in(&conn, &id(1), &scope(10), None).unwrap();
    assert_ne!(reader, owner, "the stripped role really did change what account 2 can see");
}

#[test]
fn space_settings_sharing_and_channel_changes_drop_warm_rows() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    assert_eq!(warm(&conn, &[None]), 6);
    check(&conn, &[None]);
    // Renames and sharing settings do not change any lookup, but they are treated exactly like
    // the settings that do: the rows go rather than risk a stale answer.
    apply(&conn, 1, 10, "space.set", &id(10), json!({"name":"renamed"}), 20);
    after_invalidating(&conn, None, 3);
    apply(&conn, 1, 10, "space.set_sharing", &id(10), json!({"member_names":false}), 21);
    after_invalidating(&conn, None, 4);
    apply(&conn, 1, 10, "channel.set", &id(20), json!({"name":"renamed"}), 22);
    after_invalidating(&conn, None, 5);
}

#[test]
fn a_late_channel_create_reveals_messages_that_named_it() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    // A public message in a channel nobody has seen yet: it stays hidden until the channel is.
    apply(&conn, 1, 10, "message.send", &id(51), json!({"channel_id":id(40),"text":"early bird"}), 20);
    assert_eq!(warm(&conn, &[None]), 6);
    check(&conn, &[None]);
    apply(&conn, 1, 10, "channel.create", &id(40), json!({"space_id":id(10),"kind":"text","name":"late"}), 21);
    after_invalidating(&conn, None, 6);
    assert_eq!(
        visibility::visible_digest_in(&conn, &id(2), &scope(10), None).unwrap(),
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
    assert_eq!(warm(&conn, &[None]), 6);
    check(&conn, &[None]);
    // The send has no earlier reference to its own id: only the file makes it risky, because the
    // attachment op becomes reachable through this message.
    apply(&conn, 1, 10, "message.send", &id(52), json!({"channel_id":id(20),"text":"","attachments":[id(60)]}), 21);
    after_invalidating(&conn, None, 7);
}

#[test]
fn a_pin_before_its_message_is_found_when_the_message_arrives() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    // The pin names the message only as its entity — no payload reference at all — and it cannot
    // be seen until the message is.
    apply(&conn, 1, 10, "message.pin", &id(53), json!({}), 20);
    assert_eq!(warm(&conn, &[None]), 6);
    check(&conn, &[None]);
    apply(&conn, 1, 10, "message.send", &id(53), json!({"channel_id":id(20),"text":"pinned later"}), 21);
    after_invalidating(&conn, None, 8);
}

#[test]
fn a_payload_only_message_reference_is_found_when_the_message_arrives() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    // An edit whose entity is not the message: only `payload.message_id` names it.
    apply(&conn, 1, 10, "message.edit", &fresh(60), json!({"message_id":id(54),"text":"payload-keyed"}), 20);
    assert_eq!(warm(&conn, &[None]), 6);
    check(&conn, &[None]);
    apply(&conn, 1, 10, "message.send", &id(54), json!({"channel_id":id(20),"text":"now it exists"}), 21);
    after_invalidating(&conn, None, 9);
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
    assert_eq!(warm(&conn, &[None]), 6);
    check(&conn, &[None]);
    apply(&conn, 1, 10, "message.send", &id(55), json!({"channel_id":id(20),"text":"reacted to later"}), 21);
    after_invalidating(&conn, None, 10);
}

#[test]
fn a_guest_override_reveals_earlier_channel_messages() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    apply(&conn, 1, 10, "message.send", &id(56), json!({"channel_id":id(20),"text":"shared out later"}), 20);
    assert_eq!(warm(&conn, &[None]), 6);
    check(&conn, &[None]);
    // Account 3 is not in the space: an account override granting it `view` is its only door.
    let before = digests::digest_in(&conn, &id(3), &scope(10), None).unwrap();
    apply(
        &conn,
        1,
        10,
        "channel.set_permission",
        &id(20),
        json!({"target_type":"account","target_id":id(3),"allow":["view"],"deny":[]}),
        21,
    );
    assert_eq!(digests::verify(&conn).unwrap(), 0, "a guest grant is invalidating");
    assert!(warm(&conn, &[None]) > 0);
    apply(&conn, 1, 10, "message.send", &fresh(11), json!({"channel_id":id(20),"text":"ordinary"}), 22);
    check(&conn, &[None]);
    let after = digests::digest_in(&conn, &id(3), &scope(10), None).unwrap();
    assert!(after.count > before.count, "the guest sees more once it may view the channel");
}

#[test]
fn a_message_edit_that_links_a_file_reveals_the_earlier_attach_op() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    apply(&conn, 1, 10, "message.send", &id(57), json!({"channel_id":id(20),"text":"no files yet"}), 20);
    apply(&conn, 1, 10, "attachment.create", &id(61), json!({"blob_hash":"b".repeat(64),"name":"file"}), 21);
    assert_eq!(warm(&conn, &[None]), 6);
    check(&conn, &[None]);
    let before = digests::digest_in(&conn, &id(2), &scope(10), None).unwrap();
    // A plain edit: no file on the op itself (it is not a send), no reference to the edited id,
    // and a member who may view the channel. It is risky because the edit re-projects the
    // message's links, so the earlier attach op becomes reachable through it.
    apply(
        &conn,
        1,
        10,
        "message.edit",
        &id(57),
        json!({"message_id":id(57),"text":"with a file","attachments":[id(61)]}),
        22,
    );
    assert_eq!(digests::verify(&conn).unwrap(), 0, "a message change drops every space row");
    let after = digests::digest_in(&conn, &id(2), &scope(10), None).unwrap();
    assert!(after.count > before.count, "the linked file joined account 2's digest");
    assert!(warm(&conn, &[None]) > 0);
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
    assert_eq!(digest, visibility::visible_digest_in(&conn, &id(2), &account, None).unwrap());
    let rows = digests::verify(&conn).unwrap();
    assert_eq!(rows, 1);
    // Nothing here may touch a space row: account-scope ops are outside the risky sets.
    assert_eq!(warm(&conn, &[None]), 7, "one account row plus the six space rows");
    apply_in(&conn, 2, &account, "follow.accept", &id(90), json!({}), 20);
    apply_in(&conn, 2, &account, "bucket.assign", &id(91), json!({"follower_account_id":id(3)}), 21);
    assert_eq!(digests::verify(&conn).unwrap(), rows + 6, "no row was dropped by either op");
    digest = digests::digest_in(&conn, &id(2), &account, None).unwrap();
    assert!(digest.count >= 2, "both appends landed in the account digest");
    assert_eq!(digest, visibility::visible_digest_in(&conn, &id(2), &account, None).unwrap());
    // A window cutoff is only a space-scope idea; the account row stays the full one.
    assert_eq!(digests::digest_in(&conn, &id(2), &account, Some(5)).unwrap(), digest);
    assert_eq!(digests::verify(&conn).unwrap(), rows + 6);
    for s in SPACES {
        assert!(stored(&conn, &id(2), &scope(s), None));
    }
}
