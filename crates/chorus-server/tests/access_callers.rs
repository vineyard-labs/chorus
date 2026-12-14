//! The caller matrix (`docs/ACCESS.md` §6.5, D-443), slice 1b stages A and B: every read surface that
//! moved onto `access::read`, and every notify, redact, blob, scope and space surface stage B moved
//! into `access/`, is driven by one closure over one world, for an owner, a member, a guest and an
//! outsider, and must give the answer the world's labels say — and, for channels, the same answer
//! as `access::read` itself. An export holds what its account wrote, whatever it can read. A row drives the production surface (the handler, the relay, the live
//! fan-out) and asserts what it returns or sends, so a caller that stops applying its check fails
//! its own row (Astra stage-A review, finding 5). A source scan keys coverage to the production
//! function: every `(file, fn)` outside `access/` that names something from `access::read` has a
//! row here, or names the test that drives it.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chorus_server::access::{blob, export, notify, read, redact, scope};
use chorus_server::api_data::Principal;
use chorus_server::{activity, app, ingest, messages, notifier, oplog, receipts, search, spaces};
use common::identity::{NOW, World};
use common::source_scan::{block_end, collect_rs_files, is_ident, keyword_at, lex, starts_with_at, test_module_ranges};
use serde_json::json;

struct Fixture {
    w: World,
    space: String,
    /// (name, id) of the channels, and whether each viewer may see it: owner, member, guest, outsider
    channels: Vec<(&'static str, String, [bool; 4])>,
    /// (name, id) of the messages, and whether each viewer may read it
    messages: Vec<(&'static str, String, [bool; 4])>,
    viewers: [String; 4],
    /// The op ids the live fan-out (`app::fan_out_op_ids`) sent each viewer's device when every
    /// message's send op was fanned out as one batch, over a second copy of the same world.
    fanned: BTreeMap<String, BTreeSet<String>>,
}

/// The world, without the fan-out (which needs its own copy of the database).
fn world() -> Fixture {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("system", "bob");
    let carol = w.account("system", "carol");
    let dave = w.account("system", "dave");
    let a_member = w.member(&alice, "Ash");
    let b_member = w.member(&bob, "Birch");
    // Ash fronts: `find` (search, its cards, blob reads) reads a `members` aside under the reader's
    // current front (D-114), so with Ash in front it sees exactly what `fetch` sees.
    w.legacy_switch(&alice, json!([World::entry("front", &a_member)]));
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
    // Each message carries a file its author uploaded (`blob::can_read`).
    for m in [&m_open, &aside, &m_t_open, &m_t_aside, &m_closed, &m_bob] {
        let author: String = w.c.query_row("SELECT account_id FROM message WHERE id = ?1", [m], |r| r.get(0)).unwrap();
        w.c.execute(
            "INSERT INTO attachment(id, account_id, blob_hash, created_at) VALUES ('att-' || ?1, ?2, 'hash-' || ?1, 0)",
            [m, &author],
        )
        .unwrap();
        w.c.execute(
            "INSERT INTO item_attachment(owner_type, owner_id, attachment_id, position) VALUES ('message', ?1, 'att-' || ?1, 0)",
            [m],
        )
        .unwrap();
    }
    // Every viewer shares typing with other accounts and has two live devices, so the relay's
    // own checks are what decide who a typing frame reaches; and every viewer asks to hear every
    // message of every channel, so the notification rule is what decides who is notified.
    for account in [&alice, &bob, &carol, &dave] {
        for ch in [&open, &closed, &t_open, &t_aside] {
            w.pref(account, &format!("notify_channel:{ch}"), json!("all"));
        }
        w.pref(account, "share_typing", json!(true));
        for d in ["a", "b"] {
            w.c.execute(
                "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
                 VALUES (?1,?2,?1,?1,'cli','key',0)",
                [device(account, d), account.clone()],
            )
            .unwrap();
        }
    }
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
        fanned: BTreeMap::new(),
    }
}

/// One shared space owned by Alice, with her member Ash in front. Bob is a member denied `view` on #closed; Carol is a guest let
/// into #open by an account override; Dave is an account outside the space. #open has a public
/// message with a thread under it and Alice's aside (her members only) with a thread under it.
fn fixture() -> Fixture {
    let mut f = world();
    // The live fan-out owns its database (`AppState`), so it runs over a second build of the same
    // (deterministic) world.
    let copy = world();
    assert_eq!(copy.messages, f.messages, "the world is not deterministic");
    let sends: Vec<_> = copy.messages.iter().map(|(_, m, _)| send_of(&copy.w.c, m)).collect();
    let devices: Vec<(String, String)> = copy.viewers.iter().map(|v| (v.clone(), device(v, "a"))).collect();
    let conn = copy.w.c;
    let s = app::Shared::new(conn, chorus_server::config::Config::default()).unwrap();
    let pairs: Vec<(&str, &str)> = devices.iter().map(|(a, d)| (a.as_str(), d.as_str())).collect();
    let sent = app::fan_out_op_ids(&s, &pairs, sends).unwrap();
    f.fanned = sent.into_iter().map(|(d, ids)| (d, ids.into_iter().collect())).collect();
    f
}

fn device(account: &str, which: &str) -> String {
    format!("{account}-{which}")
}

fn send_of(c: &rusqlite::Connection, m: &str) -> chorus_core::op::Op {
    oplog::for_entity(c, m).unwrap().into_iter().find(|o| o.kind == "message.send").unwrap()
}

fn channel_of(f: &Fixture, m: &str) -> String {
    f.w.c.query_row("SELECT channel_id FROM message WHERE id = ?1", [m], |r| r.get(0)).unwrap()
}

/// The typing frames a `start` from `sender`'s first device sends `receiver`'s second device, through
/// the relay itself (`app::typing_relay_frames`).
fn typing_reaches(f: &Fixture, sender: &str, receiver: &str, ch: &str) -> bool {
    let devices: Vec<(String, String)> =
        f.viewers.iter().flat_map(|v| ["a", "b"].map(|d| (device(v, d), v.clone()))).collect();
    let pairs: Vec<(&str, &str)> = devices.iter().map(|(d, a)| (d.as_str(), a.as_str())).collect();
    let frames = app::typing_relay_frames(&f.w.c, &pairs, &format!("space:{}", f.space), &device(sender, "a"), ch, NOW);
    frames[&device(receiver, "b")].iter().any(|t| t["t"] == "typing" && t["channel"] == ch && t["state"] == "start")
}

/// A notification that was delivered while its message was readable is listed only while it still
/// is (`notifier::list_for` → `source_available`, D-149).
fn notification_listed(f: &Fixture, v: &str, m: &str) -> bool {
    let id = format!("n-{v}-{m}");
    let payload = json!({"message_id": m, "channel_id": channel_of(f, m), "title": "t", "text": "x"}).to_string();
    f.w.c
        .execute(
            "INSERT INTO notification(id,recipient_account_id,kind,payload,created_at,due_at,delivered_at)
             VALUES (?1,?2,'message',?3,?4,?4,?4)",
            rusqlite::params![id, v, payload, NOW],
        )
        .unwrap();
    let listed =
        notifier::list(&f.w.c, v, 500).unwrap()["items"].as_array().unwrap().iter().any(|n| n["message_id"] == m);
    f.w.c.execute("DELETE FROM notification WHERE id = ?1", [&id]).unwrap();
    listed
}

/// Whether `activity::on_op` queues a notification of the message's send for the viewer (every
/// viewer asks for every message). Its author is never notified of their own message, and reads it,
/// so an author counts as notified. The queued rows are removed again.
fn notified(f: &Fixture, v: &str, m: &str) -> bool {
    let send = send_of(&f.w.c, m);
    if send.account_id.as_deref() == Some(v) {
        return true;
    }
    activity::on_op(&f.w.c, &send, NOW).unwrap();
    let queued: bool =
        f.w.c
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM notification WHERE recipient_account_id = ?1 AND source_op_id = ?2)",
                [v, send.id.as_str()],
                |r| r.get(0),
            )
            .unwrap();
    f.w.c.execute("DELETE FROM notification WHERE source_op_id = ?1", [&send.id]).unwrap();
    queued
}

fn author_of(f: &Fixture, m: &str) -> String {
    f.w.c.query_row("SELECT account_id FROM message WHERE id = ?1", [m], |r| r.get(0)).unwrap()
}

type Row = fn(&Fixture, &str, &str) -> bool;

/// One row per channel read surface: (caller file, caller fn, surface, closure(fixture, viewer,
/// channel)).
const CHANNEL_ROWS: &[(&str, &str, &str, Row)] = &[
    ("access/read.rs", "channel_visible", "read::channel_visible (the rule)", |f, v, ch| {
        read::channel_visible(&f.w.c, v, ch).unwrap()
    }),
    ("messages.rs", "list", "GET /channels/{id}/messages: a page at all", |f, v, ch| {
        messages::list(&f.w.c, &Principal::owner(v), ch, &messages::Page::default()).unwrap().is_some()
    }),
    ("messages.rs", "channels", "GET /spaces/{id}/channels", |f, v, ch| {
        messages::channels(&f.w.c, &Principal::owner(v), &f.space)
            .unwrap()
            .is_some_and(|l| l["items"].as_array().unwrap().iter().any(|c| c["id"] == ch))
    }),
    ("receipts.rs", "eligible_space", "read receipts: eligible_space", |f, v, ch| {
        receipts::eligible_space(&f.w.c, v, ch).is_some()
    }),
    ("receipts.rs", "reads", "GET /channels/{id}/reads", |f, v, ch| {
        receipts::reads(&f.w.c, &Principal::owner(v), ch).unwrap().is_some()
    }),
    ("app/typing.rs", "channel", "live typing: the viewer's start reaches their other device", |f, v, ch| {
        typing_reaches(f, v, v, ch)
    }),
    ("app/typing.rs", "channel", "live typing: the owner's start reaches the viewer", |f, v, ch| {
        typing_reaches(f, &f.viewers[0], v, ch)
    }),
];

/// One row per message read surface: (caller file, caller fn, surface, closure(fixture, viewer,
/// message)).
const MESSAGE_ROWS: &[(&str, &str, &str, Row)] = &[
    ("messages.rs", "one_impl", "GET /messages/{id}", |f, v, m| {
        messages::one(&f.w.c, &Principal::owner(v), m).unwrap().is_some()
    }),
    ("messages.rs", "page", "GET /channels/{id}/messages: the message is on its channel's page", |f, v, m| {
        messages::list(&f.w.c, &Principal::owner(v), &channel_of(f, m), &messages::Page::default())
            .unwrap()
            .is_some_and(|page| page["items"].as_array().unwrap().iter().any(|i| i["id"] == m))
    }),
    ("notifier.rs", "source_available", "GET /notifications: a delivered message notification", |f, v, m| {
        notification_listed(f, v, m)
    }),
    ("app/sync.rs", "fan_out", "live sync: the send op reaches the viewer's device", |f, v, m| {
        let send = send_of(&f.w.c, m);
        f.fanned.get(&device(v, "a")).is_some_and(|ids| ids.contains(&send.id))
    }),
    ("search.rs", "messages_with", "GET /search/messages: the message is a hit for its own text", |f, v, m| {
        search_hit(f, v, m)
    }),
    ("search.rs", "message_by_id", "GET /search/messages/{id}: the message's card", |f, v, m| {
        search::message_by_id(&f.w.c, &Principal::owner(v), m).unwrap().is_some()
    }),
    ("activity.rs", "on_op", "a message notification is queued for the viewer", notified),
    ("activity.rs", "queue", "the same queue, over the fan-out's one chain cache", notified),
    ("access/notify.rs", "may", "a due message notification is still delivered", |f, v, m| {
        let p = json!({"message_id": m, "channel_id": channel_of(f, m)});
        !matches!(notify::may(&f.w.c, v, "message", &p, NOW).unwrap(), notify::Delivery::Cancel)
    }),
    (
        "access/redact.rs",
        "message_author_cards",
        "the cards of the message's authors (an author has its own)",
        |f, v, m| author_of(f, m) == v || !redact::message_author_cards(&f.w.c, v, m).unwrap().is_empty(),
    ),
    ("access/blob.rs", "can_read", "GET /blobs/{hash}: the message's attachment", |f, v, m| {
        blob::can_read(&f.w.c, v, &format!("hash-{m}"), &author_of(f, m)).unwrap()
    }),
];

/// The space's own surfaces: (caller file, caller fn, surface, closure(fixture, viewer), the answer
/// for the owner, the member, the guest and the outsider).
type SpaceRow = fn(&Fixture, &str) -> bool;

fn listed(f: &Fixture, v: &str) -> Option<serde_json::Value> {
    spaces::list(&f.w.c, v).unwrap()["items"].as_array().unwrap().iter().find(|s| s["id"] == f.space.as_str()).cloned()
}

const SPACE_ROWS: &[(&str, &str, &str, SpaceRow, [bool; 4])] = &[
    ("spaces.rs", "list", "GET /spaces: the space is listed", |f, v| listed(f, v).is_some(), [true, true, true, false]),
    (
        "spaces.rs",
        "list",
        "GET /spaces: its member list (a guest gets the name only)",
        |f, v| listed(f, v).is_some_and(|s| s["guest"] == false && !s["accounts"].as_array().unwrap().is_empty()),
        [true, true, false, false],
    ),
    (
        "access/scope.rs",
        "refresh",
        "the space's scope, asked again",
        |f, v| {
            scope::refresh(&f.w.c, v, &f.space).unwrap();
            ingest::can_access(&f.w.c, v, &format!("space:{}", f.space)).unwrap()
        },
        [true, true, true, false],
    ),
    (
        "access/redact.rs",
        "authors",
        "GET /spaces/{id}/authors answers",
        |f, v| redact::authors(&f.w.c, v, &f.space).is_ok(),
        [true, true, true, false],
    ),
];

/// Whether searching for a message's own text finds it (`search::messages`: `CurrentView::selection`
/// and `find_message_sql` filter before the page's `LIMIT`).
fn search_hit(f: &Fixture, v: &str, m: &str) -> bool {
    let text: String = f.w.c.query_row("SELECT text FROM message WHERE id = ?1", [m], |r| r.get(0)).unwrap();
    let query = search::MessageQuery { q: text, ..Default::default() };
    let page = search::messages(&f.w.c, &Principal::owner(v), &query).unwrap();
    page["items"].as_array().unwrap().iter().any(|i| i["id"] == m)
}

/// `(file, fn)` call sites that ask `access::read` and are driven elsewhere, with the test that
/// drives them.
const COVERED_ELSEWHERE: &[(&str, &str, &str)] = &[
    (
        "app/paged.rs",
        "handoff",
        "the paged catch-up's digest: `sync_e2e::a_hidden_confirmed_op_is_evicted_by_the_digest_repair`, `incremental_digests`",
    ),
    (
        "app/paged.rs",
        "visible",
        "the paged catch-up's op filter: `sync_e2e::a_guest_override_before_its_channel_streams_once_the_channel_arrives`, `sync_e2e::a_hidden_confirmed_op_is_evicted_by_the_digest_repair`",
    ),
    (
        "app/paged.rs",
        "reader",
        "the paged catch-up's version-gate reader (E2a): `version_gate::a_device_below_its_sealed_accounts_gate_reads_no_envelope_and_writes_nothing` (a gated socket's hello and catch-up)",
    ),
    (
        "app/sync.rs",
        "fan_out_reference",
        "the test-only reference fan-out (`#[cfg(test)]`), compared frame for frame with `fan_out` in `app::sync`'s own tests",
    ),
    (
        "digests.rs",
        "after_project",
        "stored digest maintenance: `incremental_digests::a_guest_override_reveals_earlier_channel_messages`",
    ),
    (
        "digests.rs",
        "digest_at",
        "stored digests: `visibility_digest::batched_digest_matches_individual_visibility_across_pages`",
    ),
    (
        "digests.rs",
        "digest_at_for",
        "a reader's stored digest, the version gate's filter beside the access answer (E2a): `incremental_digests::gated_and_capable_devices_of_one_account_interleave_with_appends`, `version_gate::a_device_below_its_sealed_accounts_gate_reads_no_envelope_and_writes_nothing`",
    ),
    (
        "digests.rs",
        "digest_for",
        "a reader's stored digest (E2a): `incremental_digests::gated_and_capable_devices_of_one_account_interleave_with_appends`, `version_gate::measure_a_gated_hello_digest`",
    ),
    (
        "digests.rs",
        "digest_in",
        "stored digests: `visibility_digest::batched_digest_matches_individual_visibility_across_pages`",
    ),
    (
        "digests.rs",
        "remember",
        "a capable reader's remembered digest row (`Reader::capable`): `incremental_digests::gated_and_capable_devices_of_one_account_interleave_with_appends`",
    ),
    (
        "digests.rs",
        "verify",
        "the digest self-check: `incremental_digests::random_visibility_changes_always_equal_full_refolds`",
    ),
    (
        "messages.rs",
        "kept_chat_visible",
        "the D-098 kept-chat check of the REST message reads (`one`; the fixture keeps no chat): `ancestry_invariants::rest_reads_reach_every_thread_depth_up_to_the_cap`, `identity_consumers_search`",
    ),
    (
        "messages.rs",
        "send",
        "the REST write's channel reach (write side, stage C `access::write`): `access_differential`, `purge_stores::writes_into_a_thread_under_an_erased_aside_are_refused`",
    ),
    (
        "polls.rs",
        "readable",
        "a poll's target: `a_poll_vote_reads_a_message_exactly_as_rest_does` (above), `purge_stores::poll_vote_cannot_probe_purged_aside_or_foreign_space_message`",
    ),
    (
        "receipts.rs",
        "upto_for",
        "a receipt's message: `app::reads::tests::live_read_receipts_respect_ancestor_visibility`, `ancestry_invariants`",
    ),
    (
        "visibility.rs",
        "referenced_message_accessible",
        "the write side (stage C, `access::write`): `access_differential`, `access_damaged::reg_o_hidden_vs_unknown_oracle`",
    ),
    (
        "visibility.rs",
        "write_target_visible",
        "the write side (stage C, `access::write`): `access_differential`, `access_damaged`",
    ),
];

/// What every row says that disagrees with the world's labels (or, for channels, with the rule).
fn disagreements(
    f: &Fixture,
    channel_rows: &[(&str, &str, &str, Row)],
    message_rows: &[(&str, &str, &str, Row)],
) -> Vec<String> {
    let mut wrong = Vec::new();
    for (vi, viewer) in f.viewers.iter().enumerate() {
        for (name, ch, want) in &f.channels {
            let rule = read::channel_visible(&f.w.c, viewer, ch).unwrap();
            for (file, func, surface, row) in channel_rows {
                let got = row(f, viewer, ch);
                if got != want[vi] || got != rule {
                    wrong.push(format!(
                        "viewer {vi} {name}: {file}::{func} {surface} = {got}, label {}, rule {rule}",
                        want[vi]
                    ));
                }
            }
        }
        for (name, m, want) in &f.messages {
            for (file, func, surface, row) in message_rows {
                let got = row(f, viewer, m);
                if got != want[vi] {
                    wrong.push(format!("viewer {vi} {name}: {file}::{func} {surface} = {got}, label {}", want[vi]));
                }
            }
        }
    }
    wrong
}

#[test]
fn every_read_surface_gives_every_viewer_the_labelled_answer() {
    let f = fixture();
    let wrong = disagreements(&f, CHANNEL_ROWS, MESSAGE_ROWS);
    assert!(wrong.is_empty(), "read surfaces disagree with the world:\n{}", wrong.join("\n"));
}

#[test]
fn every_space_surface_gives_every_viewer_the_labelled_answer() {
    let f = world();
    let mut wrong = Vec::new();
    for (vi, viewer) in f.viewers.iter().enumerate() {
        for (file, func, surface, row, want) in SPACE_ROWS {
            let got = row(&f, viewer);
            if got != want[vi] {
                wrong.push(format!("viewer {vi}: {file}::{func} {surface} = {got}, label {}", want[vi]));
            }
        }
    }
    assert!(wrong.is_empty(), "space surfaces disagree with the world:\n{}", wrong.join("\n"));
}

/// `access::export::op_ids` (`export::set`): an account's export is the ops it wrote, never one it
/// only reads, and every one it wrote, whatever it may read now.
#[test]
fn an_export_holds_what_its_account_wrote_and_nothing_else() {
    let f = world();
    for viewer in &f.viewers {
        let ids: BTreeSet<String> = export::op_ids(&f.w.c, viewer).unwrap().into_iter().collect();
        for (name, m, _) in &f.messages {
            let send = send_of(&f.w.c, m);
            let wrote = send.account_id.as_deref() == Some(viewer.as_str());
            assert_eq!(ids.contains(&send.id), wrote, "{name}'s send in the export of {viewer}");
        }
    }
}

/// The matrix fails a caller that drops its check (Astra A-5): the same surfaces with the check
/// taken out (a channel page of every row, typing to anyone holding the scope, a fan-out to every
/// device) each give some viewer an answer the labels forbid, and the matrix names that row.
#[test]
fn a_caller_that_drops_its_check_fails_its_row() {
    let f = fixture();
    let dropped_channel: &[(&str, &str, &str, Row)] =
        &[("app/typing.rs", "channel", "typing with no recipient check", |_, _, _| true)];
    let dropped_message: &[(&str, &str, &str, Row)] = &[
        ("messages.rs", "list", "a page of every row in the channel", |f, _, m| {
            let ch = channel_of(f, m);
            let mut st = f.w.c.prepare("SELECT id FROM message WHERE channel_id = ?1").unwrap();
            let ids: Vec<String> = st.query_map([ch], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
            ids.contains(&m.to_owned())
        }),
        ("app/sync.rs", "fan_out", "a fan-out to every device holding the scope", |_, _, _| true),
        ("activity.rs", "on_op", "a notification to every account holding the scope", |f, v, _| {
            ingest::can_access(&f.w.c, v, &format!("space:{}", f.space)).unwrap()
        }),
    ];
    let wrong = disagreements(&f, dropped_channel, dropped_message);
    for (file, func, ..) in dropped_channel.iter().chain(dropped_message) {
        let needle = format!("{file}::{func} ");
        assert!(wrong.iter().any(|w| w.contains(&needle)), "a dropped check in {file}::{func} passes the matrix");
    }
}

/// Every `(fn, read name)` in one file's code that names something from `access::read`: a full
/// `access::read::x` path, a `read::x` through an imported module, or a bare name imported by a
/// `use` (grouped imports included). Inline `#[cfg(test)] mod` blocks are not production code.
fn read_references(text: &str) -> BTreeSet<(String, String)> {
    let lexed = lex(text);
    let mut code = lexed.code.clone();
    for (from, to) in test_module_ranges(&lexed.code) {
        common::source_scan::blank(&mut code, from, to);
    }
    // the `use` items: which local names mean `access::read` (the module) or one of its items
    let mut modules: BTreeSet<String> = BTreeSet::new();
    let mut items: BTreeMap<String, String> = BTreeMap::new();
    for at in keyword_at(&code, "use") {
        let end = (at..code.len()).find(|&k| code[k] == ';').unwrap_or(code.len());
        let tree: String = code[at + 3..end].iter().collect();
        let mut leaves = Vec::new();
        expand_use(&tidy(&tree), "", &mut leaves);
        for (path, alias) in leaves {
            let path = path.trim_start_matches("::").to_owned();
            if path == "crate::access::read" {
                modules.insert(alias);
            } else if let Some(name) = path.strip_prefix("crate::access::read::") {
                assert!(name != "*", "a glob import of access::read hides its callers");
                items.insert(alias, name.to_owned());
            }
        }
        common::source_scan::blank(&mut code, at, end);
    }
    let fns = fn_spans(&code);
    let in_fn = |pos: usize| -> String {
        fns.iter()
            .filter(|(start, end, _)| *start <= pos && pos < *end)
            .max_by_key(|(start, ..)| *start)
            .map_or_else(|| "<module>".to_owned(), |(.., name)| name.clone())
    };
    let ident_at = |k: usize| -> String { code[k..].iter().take_while(|c| is_ident(**c)).collect() };
    let mut out = BTreeSet::new();
    let path_starts: Vec<usize> = keyword_at(&code, "access");
    for at in path_starts {
        let rest = skip_path_ws(&code, at + "access".len());
        if starts_with_at(&code, rest, "::") {
            let r = skip_path_ws(&code, rest + 2);
            if starts_with_at(&code, r, "read") && code.get(r + 4).is_some_and(|c| !is_ident(*c)) {
                let s = skip_path_ws(&code, r + 4);
                if starts_with_at(&code, s, "::") {
                    out.insert((in_fn(at), ident_at(skip_path_ws(&code, s + 2))));
                }
            }
        }
    }
    for alias in &modules {
        for at in keyword_at(&code, alias) {
            if preceded_by_path(&code, at) {
                continue;
            }
            let s = skip_path_ws(&code, at + alias.chars().count());
            if starts_with_at(&code, s, "::") {
                out.insert((in_fn(at), ident_at(skip_path_ws(&code, s + 2))));
            }
        }
    }
    for (alias, name) in &items {
        for at in keyword_at(&code, alias) {
            if !preceded_by_path(&code, at) {
                out.insert((in_fn(at), name.clone()));
            }
        }
    }
    out
}

fn skip_path_ws(code: &[char], mut i: usize) -> usize {
    while i < code.len() && code[i].is_whitespace() {
        i += 1;
    }
    i
}

/// Whether the token at `at` is a path segment, a field or a method (`x::name`, `x.name`), not a use
/// of an imported name.
fn preceded_by_path(code: &[char], at: usize) -> bool {
    let mut k = at;
    while k > 0 && code[k - 1].is_whitespace() {
        k -= 1;
    }
    k > 0 && (code[k - 1] == '.' || (code[k - 1] == ':' && k > 1 && code[k - 2] == ':'))
}

/// A use tree with whitespace dropped except around `as`.
fn tidy(tree: &str) -> String {
    let words: Vec<&str> = tree.split_whitespace().collect();
    let mut s = words.join(" ");
    for p in ["::", "{", "}", ","] {
        s = s.replace(&format!(" {p}"), p).replace(&format!("{p} "), p);
    }
    s
}

/// Every leaf of a use tree as `(full path, local name)`.
fn expand_use(tree: &str, prefix: &str, out: &mut Vec<(String, String)>) {
    let tree = tree.trim();
    if tree.is_empty() {
        return;
    }
    if let Some(open) = tree.find('{') {
        let head = &tree[..open];
        let inner = &tree[open + 1..tree.rfind('}').unwrap_or(tree.len())];
        let mut depth = 0usize;
        let mut from = 0;
        for (k, c) in inner.char_indices() {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                ',' if depth == 0 => {
                    expand_use(&inner[from..k], &format!("{prefix}{head}"), out);
                    from = k + 1;
                }
                _ => {}
            }
        }
        expand_use(&inner[from..], &format!("{prefix}{head}"), out);
        return;
    }
    let (path, alias) = match tree.split_once(" as ") {
        Some((p, a)) => (p, Some(a.to_owned())),
        None => (tree, None),
    };
    let mut full = format!("{prefix}{path}");
    if let Some(stripped) = full.strip_suffix("::self") {
        full = stripped.to_owned();
    }
    let alias = alias.unwrap_or_else(|| full.rsplit("::").next().unwrap_or_default().to_owned());
    out.push((full, alias));
}

/// `(start, end, name)` of every `fn` item with a body: from the `fn` keyword (so its signature
/// counts) to its closing brace.
fn fn_spans(code: &[char]) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    for at in keyword_at(code, "fn") {
        let n = skip_path_ws(code, at + 2);
        let name: String = code[n..].iter().take_while(|c| is_ident(**c)).collect();
        if name.is_empty() {
            continue; // a `fn(..)` pointer type
        }
        let Some(open) = (n..code.len()).find(|&k| code[k] == '{' || code[k] == ';') else { continue };
        if code[open] == ';' {
            continue;
        }
        out.push((at, block_end(code, open), name));
    }
    out
}

/// Every `(file, fn)` outside `access/` that names something from `access::read`, with the names.
fn read_call_sites() -> BTreeMap<(String, String), BTreeSet<String>> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src, &mut files);
    let mut sites: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for p in files {
        let rel = p.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
        if rel.starts_with("access/") {
            continue;
        }
        for (func, name) in read_references(&std::fs::read_to_string(&p).unwrap()) {
            sites.entry((rel.clone(), func)).or_default().insert(name);
        }
    }
    sites
}

/// Every `(file, fn)` outside `access/` that asks `access::read` has a row in the matrix, or names the
/// test that drives it; and no row names a call site that no longer asks.
#[test]
fn every_read_call_site_has_a_row() {
    let sites = read_call_sites();
    let mut known: BTreeSet<(&str, &str)> = BTreeSet::new();
    for (file, func, ..) in CHANNEL_ROWS.iter().chain(MESSAGE_ROWS) {
        known.insert((file, func));
    }
    for (file, func, ..) in SPACE_ROWS {
        known.insert((file, func));
    }
    for (file, func, why) in COVERED_ELSEWHERE {
        assert!(!why.is_empty());
        assert!(known.insert((file, func)), "{file}::{func} is both a row and covered elsewhere");
    }
    let missing: Vec<String> = sites
        .iter()
        .filter(|((file, func), _)| !known.contains(&(file.as_str(), func.as_str())))
        .map(|((file, func), names)| format!("{file}::{func} ({names:?})"))
        .collect();
    assert!(missing.is_empty(), "call sites asking access::read without a caller-matrix row:\n{}", missing.join("\n"));
    let stale: Vec<&(&str, &str)> = known
        .iter()
        .filter(|(file, func)| {
            !file.starts_with("access/") && !sites.contains_key(&(file.to_string(), func.to_string()))
        })
        .collect();
    assert!(stale.is_empty(), "caller-matrix rows for call sites that no longer ask access::read: {stale:?}");
}

/// The call-site scan finds a second caller in a file that already has one, grouped and renamed
/// imports, module imports, and references in a signature; and ignores comments, strings, a
/// field or method of the same name and an inline test module.
#[test]
fn the_call_site_scan_sees_grouped_imports_and_a_second_caller_in_a_file() {
    let planted = r#"
use crate::access::{chain::message_channel, read::{self as rd, channel_visible, readable_by as can_read}};
use crate::access::read;

fn first(c: &C) -> bool { channel_visible(c, "a", "b").unwrap() }
fn second(c: &C) -> bool { can_read(c, "a", "m").unwrap() }
fn third(c: &mut crate::access::read::Chains) {}
fn fourth(c: &C) -> bool { rd::live_channel(c, "a", "b").is_some() }
fn fifth(c: &C) -> bool { read::op_visible_to(c, "a", &o).unwrap() }
fn quiet(c: &C) -> bool {
    // channel_visible(c, "a", "b")
    let s = "access::read::readable_by";
    c.channel_visible() && other::readable_by(c)
}
#[cfg(test)]
mod tests {
    fn hidden() { crate::access::read::readable_by(c, "a", "m"); }
}
"#;
    let got: BTreeSet<(String, String)> = read_references(planted);
    let want: BTreeSet<(String, String)> = [
        ("first", "channel_visible"),
        ("second", "readable_by"),
        ("third", "Chains"),
        ("fourth", "live_channel"),
        ("fifth", "op_visible_to"),
    ]
    .into_iter()
    .map(|(a, b)| (a.to_owned(), b.to_owned()))
    .collect();
    assert_eq!(got, want);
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
    let mut f = world();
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

/// D-443 caller matrix for I3f (access through lineage): drives every server consumer surface over
/// one world across three states — before remap (original `wren`), after `replaced` (heir `ember`),
/// and after `ended` (closed for us) — asserting every surface gives the exact labelled answer.
#[test]
fn every_lineage_consumer_agrees_across_replaced_and_ended_remaps() {
    use chorus_core::identity::access::Kept;
    use chorus_server::access::identity;

    let mut w = World::new();
    w.enable_ident2();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let bob_self = w.member(&bob, "Bob");
    let wren = w.member(&alice, "Wren");
    let ember = w.member(&alice, "Ember");
    let other = w.member(&alice, "Other");
    let (dm_space, _general) = common::identity::dm(&mut w, &alice, &bob);
    let kept_dm = w.private_channel(&alice, &dm_space, "Private", &[&wren]);
    let home = common::identity::internal(&mut w, &alice);
    let sticky_ch = w.channel(&alice, &home, "text", "sticky", json!({}));

    w.pref(&alice, &format!("notify_member:{wren}"), json!({"dms": "always", "mentions": "always"}));
    w.pref(&alice, &format!("autoproxy:{sticky_ch}"), json!({"mode": "member", "member": wren}));

    let peer_msg = w.say(&bob, &dm_space, &kept_dm, &[&bob_self], "lineage_matrix_token");
    w.c.execute(
        "INSERT INTO attachment(id, account_id, blob_hash, created_at) VALUES ('att-lm', ?1, 'hash-lm', 0)",
        [&bob],
    )
    .unwrap();
    w.c.execute(
        "INSERT INTO item_attachment(owner_type, owner_id, attachment_id, position) VALUES ('message', ?1, 'att-lm', 0)",
        [&peer_msg],
    )
    .unwrap();

    let pa = Principal::owner(&alice);
    let dm_scope = format!("space:{dm_space}");

    // Helper: assert every consumer surface matches the labelled expectation for (active_speaker, visible_when_speaker_fronts).
    let check_matrix = |w: &mut World, label: &str, active: Option<&str>, rejected: &str| {
        let fronter = active.unwrap_or(&other);
        w.legacy_switch(&alice, json!([World::entry("front", fronter)]));
        let now = w.at();
        let open = active.is_some();

        // 1. access::identity::policy
        let pol = identity::policy(&w.c, &alice, &kept_dm, now).unwrap();
        assert_eq!(matches!(pol.kept, Kept::Closed), !open, "{label}: policy.kept");
        if let Some(sp) = active {
            assert!(pol.speakers.allows(Some(sp)), "{label}: policy allows {sp}");
        }
        assert!(!pol.speakers.allows(Some(rejected)), "{label}: policy refuses {rejected}");

        // 2. Write path (ingest::accept -> perms::write_decision_at): a member outside the kept
        // set is refused; a write recorded as a member the active speaker took over from reads as
        // the active speaker (§4.11, I3f r2) and stands
        let bad_id = w.id();
        let why = w.refused(
            &alice,
            "message.send",
            &dm_scope,
            &bad_id,
            json!({"channel_id": kept_dm, "authors": [other], "text": "no"}),
        );
        assert!(why.contains("only they can speak here"), "{label}: write refusal: {why}");
        if let Some(sp) = active {
            w.say(&alice, &dm_space, &kept_dm, &[sp], "ok");
            if sp != wren {
                w.say(&alice, &dm_space, &kept_dm, &[&wren], "recorded as wren");
            }
        }

        // 3. CurrentView + search::messages + REST messages + blob::can_read
        let now = w.at();
        let mut cv = read::CurrentView::new_at(&w.c, &pa, now).unwrap();
        assert_eq!(cv.channel_visible(&kept_dm).unwrap(), open, "{label}: CurrentView::channel_visible");
        assert_eq!(cv.kept_chat_visible(&kept_dm).unwrap(), open, "{label}: CurrentView::kept_chat_visible");
        assert_eq!(cv.message(&peer_msg).unwrap(), open, "{label}: CurrentView::message");
        let hits = search::messages(
            &w.c,
            &pa,
            &search::MessageQuery { q: "lineage_matrix_token".into(), ..Default::default() },
        )
        .unwrap();
        assert_eq!(hits["items"].as_array().unwrap().len(), usize::from(open), "{label}: search::messages");
        assert_eq!(messages::one(&w.c, &pa, &peer_msg).unwrap().is_some(), open, "{label}: messages::one");
        assert_eq!(
            messages::list(&w.c, &pa, &kept_dm, &messages::Page::default()).unwrap().is_some(),
            open,
            "{label}: messages::list"
        );
        assert_eq!(blob::can_read(&w.c, &alice, "hash-lm", &bob).unwrap(), open, "{label}: blob::can_read");

        // 4. Notifications (activity::on_op + notify_member fallback)
        let ping_msg = w.say(&bob, &dm_space, &kept_dm, &[&bob_self], "ping");
        let notif: Option<String> = w
            .c
            .query_row(
                "SELECT payload FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
                rusqlite::params![&alice, &ping_msg],
                |r| r.get(0),
            )
            .ok();
        assert_eq!(notif.is_some(), open, "{label}: activity notification queued");
        if let (Some(raw), Some(sp)) = (notif, active) {
            let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(v["reply_as"].as_str(), Some(sp), "{label}: notification reply_as");
            assert_eq!(
                identity::member_notify_rule(&w.c, &alice, sp, "dms", now).unwrap(),
                "always",
                "{label}: notify_member rule inherited"
            );
        }

        // 5. Sticky speakers (autoproxy: in messages::send + access::identity::sticky_speakers)
        let expected_sticky: Vec<String> = active.map(|s| vec![s.to_string()]).unwrap_or_default();
        assert_eq!(
            identity::sticky_speakers(&w.c, &alice, &sticky_ch, now).unwrap(),
            expected_sticky,
            "{label}: sticky_speakers"
        );
        let sent = messages::send(
            &w.c,
            &pa,
            &sticky_ch,
            &messages::MessageIn { text: "auto".into(), ..Default::default() },
            now,
        )
        .unwrap()
        .expect("sticky send");
        let authors: Vec<String> =
            sent.op.payload["authors"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        assert_eq!(authors, vec![fronter.to_string()], "{label}: messages::send default author");
    };

    // State 1: before any remap (wren active, ember rejected).
    check_matrix(&mut w, "before remap", Some(&wren), &ember);

    // State 2: wren replaced by ember (ember inherits every surface, wren rejected).
    let rm1 = w.id();
    let t1 = w.at();
    w.op(
        &alice,
        "remap.create",
        &format!("account:{alice}"),
        &rm1,
        json!({
            "effective_at": t1,
            "scope": "partial",
            "entries": [{ "id": "e1", "from": [wren], "to": [ember], "mode": "replaced", "past": "keep" }]
        }),
    );
    check_matrix(&mut w, "after replaced", Some(&ember), &wren);

    // State 3: ember ended (every surface closes; sticky falls back to front).
    let rm2 = w.id();
    let t2 = w.at();
    w.op(
        &alice,
        "remap.create",
        &format!("account:{alice}"),
        &rm2,
        json!({
            "effective_at": t2,
            "scope": "partial",
            "entries": [{ "id": "e2", "from": [ember], "to": [], "mode": "ended", "past": "keep" }]
        }),
    );
    check_matrix(&mut w, "after ended", None, &ember);
}
