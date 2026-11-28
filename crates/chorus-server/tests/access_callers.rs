//! The caller matrix (`docs/ACCESS.md` §6.5, D-443), slice 1b stage A: every read surface that
//! moved onto `access::read` is driven by one closure over one world, for an owner, a member, a
//! guest and an outsider, and must give the answer the world's labels say — and the same answer as
//! `access::read` itself. A source scan fails when a server file starts asking `access::read`
//! without a row here (or a named reason pointing at the test that drives it).

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use chorus_server::access::read;
use chorus_server::api_data::Principal;
use chorus_server::{messages, oplog, receipts};
use common::identity::World;
use common::source_scan::collect_rs_files;
use serde_json::json;

struct Fixture {
    w: World,
    space: String,
    /// (name, id) of the channels, and whether each viewer may see it: owner, member, guest, outsider
    channels: Vec<(&'static str, String, [bool; 4])>,
    /// (name, id) of the messages, and whether each viewer may read it
    messages: Vec<(&'static str, String, [bool; 4])>,
    viewers: [String; 4],
}

/// One shared space owned by Alice. Bob is a member denied `view` on #closed; Carol is a guest let
/// into #open by an account override; Dave is an account outside the space. #open has a public
/// message with a thread under it and Alice's aside (her members only) with a thread under it.
fn fixture() -> Fixture {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("system", "bob");
    let carol = w.account("system", "carol");
    let dave = w.account("system", "dave");
    let a_member = w.member(&alice, "Ash");
    let b_member = w.member(&bob, "Birch");
    let space = w.space(&alice, "shared", "Grove");
    let scope = format!("space:{space}");
    w.join(&alice, &space, &bob);
    let open = w.channel(&alice, &space, "text", "open", json!({}));
    let closed = w.channel(&alice, &space, "text", "closed", json!({}));
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &closed,
        json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["view"]}),
    );
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &open,
        json!({"target_type": "account", "target_id": carol, "allow": ["view"], "deny": []}),
    );
    let m_open = w.say(&alice, &space, &open, &[&a_member], "hello");
    let at = w.at();
    let aside = w.say_at(
        &alice,
        &space,
        &open,
        &[&a_member],
        "just us",
        at,
        json!({"visibility": {"mode": "members", "member_ids": [a_member]}}),
    );
    let t_open = w.channel(&alice, &space, "thread", "t-open", json!({"parent_message_id": m_open}));
    let t_aside = w.channel(&alice, &space, "thread", "t-aside", json!({"parent_message_id": aside}));
    let m_t_open = w.say(&alice, &space, &t_open, &[&a_member], "in the open thread");
    let m_t_aside = w.say(&alice, &space, &t_aside, &[&a_member], "under the aside");
    let m_closed = w.say(&alice, &space, &closed, &[&a_member], "closed door");
    let m_bob = w.say(&bob, &space, &open, &[&b_member], "bob here");
    Fixture {
        w,
        space,
        channels: vec![
            ("#open", open, [true, true, true, false]),
            ("#closed", closed, [true, false, false, false]),
            ("thread under a public message", t_open, [true, true, true, false]),
            ("thread under an aside", t_aside, [true, false, false, false]),
        ],
        messages: vec![
            ("public message", m_open, [true, true, true, false]),
            ("aside", aside, [true, false, false, false]),
            ("reply in the open thread", m_t_open, [true, true, true, false]),
            ("reply under the aside", m_t_aside, [true, false, false, false]),
            ("message in #closed", m_closed, [true, false, false, false]),
            ("member's message", m_bob, [true, true, true, false]),
        ],
        viewers: [alice, bob, carol, dave],
    }
}

type ChannelRow = fn(&Fixture, &str, &str) -> bool;
type MessageRow = fn(&Fixture, &str, &str) -> bool;

/// One row per channel read surface: (caller file, surface, closure(fixture, viewer, channel)).
const CHANNEL_ROWS: &[(&str, &str, ChannelRow)] = &[
    ("access/read.rs", "read::channel_visible (the rule)", |f, v, ch| read::channel_visible(&f.w.c, v, ch).unwrap()),
    ("messages.rs", "GET /channels/{id}/messages", |f, v, ch| {
        messages::list(&f.w.c, &Principal::owner(v), ch, &messages::Page::default()).unwrap().is_some()
    }),
    ("messages.rs", "GET /spaces/{id}/channels", |f, v, ch| {
        messages::channels(&f.w.c, &Principal::owner(v), &f.space)
            .unwrap()
            .is_some_and(|l| l["items"].as_array().unwrap().iter().any(|c| c["id"] == ch))
    }),
    ("receipts.rs", "read receipts: eligible_space", |f, v, ch| receipts::eligible_space(&f.w.c, v, ch).is_some()),
    ("receipts.rs", "GET /channels/{id}/reads", |f, v, ch| {
        receipts::reads(&f.w.c, &Principal::owner(v), ch).unwrap().is_some()
    }),
    ("app/typing.rs", "live typing: read::live_channel", |f, v, ch| read::live_channel(&f.w.c, v, ch).is_some()),
];

/// One row per message read surface: (caller file, surface, closure(fixture, viewer, message)).
const MESSAGE_ROWS: &[(&str, &str, MessageRow)] = &[
    ("messages.rs", "GET /messages/{id}", |f, v, m| messages::one(&f.w.c, &Principal::owner(v), m).unwrap().is_some()),
    ("notifier.rs", "notification delivery: read::readable_by", |f, v, m| read::readable_by(&f.w.c, v, m).unwrap()),
    ("app/sync.rs", "live sync and catch-up: read::op_visible_to", |f, v, m| {
        let send = oplog::for_entity(&f.w.c, m).unwrap().into_iter().find(|o| o.kind == "message.send").unwrap();
        read::op_visible_to(&f.w.c, v, &send).unwrap()
    }),
];

/// Server files that ask `access::read` and are driven elsewhere, with the test that drives them.
const COVERED_ELSEWHERE: &[(&str, &str)] = &[
    ("app/paged.rs", "the paged catch-up reads `op_visible_to`/`digest_between`: `sync_e2e`, `incremental_digests`"),
    (
        "digests.rs",
        "stored digests over `visible_digest_in`: `visibility_digest`, `fanout_agreement`, `incremental_digests`",
    ),
    (
        "activity.rs",
        "notification fan-out over `op_recipients`: `fanout_agreement` (stage B moves it to `access::notify`)",
    ),
    ("polls.rs", "a poll's readability: `purge_stores::poll_vote_cannot_probe_purged_aside_or_foreign_space_message`"),
    ("spaces.rs", "author cards and avatars: `authors_scale`, `privacy_audit`"),
    ("visibility.rs", "the write side (stage C, `access::write`): `access_differential`, `access_damaged`"),
];

#[test]
fn every_read_surface_gives_every_viewer_the_labelled_answer() {
    let f = fixture();
    let mut wrong = Vec::new();
    for (vi, viewer) in f.viewers.iter().enumerate() {
        for (name, ch, want) in &f.channels {
            let rule = read::channel_visible(&f.w.c, viewer, ch).unwrap();
            for (file, surface, row) in CHANNEL_ROWS {
                let got = row(&f, viewer, ch);
                if got != want[vi] || got != rule {
                    wrong
                        .push(format!("viewer {vi} {name}: {file} {surface} = {got}, label {}, rule {rule}", want[vi]));
                }
            }
        }
        for (name, m, want) in &f.messages {
            for (file, surface, row) in MESSAGE_ROWS {
                let got = row(&f, viewer, m);
                if got != want[vi] {
                    wrong.push(format!("viewer {vi} {name}: {file} {surface} = {got}, label {}", want[vi]));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "read surfaces disagree with the world:\n{}", wrong.join("\n"));
}

/// Every server file outside `access/` that asks `access::read` has a row in the matrix, or names the
/// test that drives it; and no row names a file that no longer asks.
#[test]
fn every_read_caller_has_a_row() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src, &mut files);
    let mut callers = BTreeMap::new();
    for p in files {
        let rel = p.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
        if rel.starts_with("access/") {
            continue;
        }
        let text = std::fs::read_to_string(&p).unwrap();
        let code = common::source_scan::lex(&text).code.iter().collect::<String>();
        if code.contains("access::read") {
            callers.insert(rel, ());
        }
    }
    let mut known: BTreeMap<&str, ()> = BTreeMap::new();
    for (file, ..) in CHANNEL_ROWS.iter().map(|(f, s, _)| (f, s)).chain(MESSAGE_ROWS.iter().map(|(f, s, _)| (f, s))) {
        known.insert(file, ());
    }
    for (file, why) in COVERED_ELSEWHERE {
        assert!(!why.is_empty());
        assert!(known.insert(file, ()).is_none(), "{file} is both a row and covered elsewhere");
    }
    let missing: Vec<&String> = callers.keys().filter(|f| !known.contains_key(f.as_str())).collect();
    assert!(missing.is_empty(), "files asking access::read without a caller-matrix row: {missing:?}");
    let stale: Vec<&&str> = known.keys().filter(|f| !f.starts_with("access/") && !callers.contains_key(**f)).collect();
    assert!(stale.is_empty(), "caller-matrix rows for files that no longer ask access::read: {stale:?}");
}

fn vote_on(w: &mut World, voter: &str, member: &str, target: &str) -> chorus_core::op::Op {
    let at = w.at();
    chorus_core::op::Op {
        id: chorus_core::id::new_id(at as u64, [77; 10]),
        kind: "poll.vote".into(),
        v: 1,
        scope: format!("account:{voter}"),
        entity_id: Some(target.into()),
        hlc: chorus_core::hlc::Hlc::new(at as u64, 0, 1),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: chorus_core::time::TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"member_id": member, "choices": ["y"]}),
        seq: None,
        account_id: Some(voter.into()),
        device_id: Some("phone".into()),
        occurred_at: Some(at),
        received_at: Some(at),
    }
}

/// Astra stage-A review, finding 4: a poll's readability is the REST read rule (`read::device_message_sql`),
/// not a copy of it. A damaged message with no author is hidden from REST, so a vote naming it gets
/// the same answer as a vote naming an id the server has never seen.
#[test]
fn a_poll_vote_reads_a_message_exactly_as_rest_does() {
    let mut f = fixture();
    let (alice, bob) = (f.viewers[0].clone(), f.viewers[1].clone());
    let open = f.channels[0].1.clone();
    let a_member: String =
        f.w.c.query_row("SELECT id FROM member WHERE account_id = ?1", [&alice], |r| r.get(0)).unwrap();
    let b_member: String =
        f.w.c.query_row("SELECT id FROM member WHERE account_id = ?1", [&bob], |r| r.get(0)).unwrap();
    let space = f.space.clone();
    let damaged = f.w.say(&alice, &space, &open, &[&a_member], "no author");
    f.w.c.execute("UPDATE message SET account_id = NULL WHERE id = ?1", [&damaged]).unwrap();
    assert!(
        messages::one(&f.w.c, &Principal::owner(&bob), &damaged).unwrap().is_none(),
        "REST hides an authorless row"
    );
    let unknown = f.w.id();
    let on_damaged = vote_on(&mut f.w, &bob, &b_member, &damaged);
    let on_unknown = vote_on(&mut f.w, &bob, &b_member, &unknown);
    let at = f.w.at();
    let damaged_answer = chorus_server::polls::vote_denied(&f.w.c, &bob, &on_damaged, at).unwrap();
    let unknown_answer = chorus_server::polls::vote_denied(&f.w.c, &bob, &on_unknown, at).unwrap();
    assert_eq!(damaged_answer, unknown_answer, "a poll vote tells a hidden damaged row apart from an unknown id");
}
