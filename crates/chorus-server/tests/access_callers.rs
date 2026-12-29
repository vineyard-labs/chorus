//! The caller matrix (`docs/ACCESS.md` §6.5, D-443), slice 1b stages A and B: every read surface that
//! moved onto `access::read`, and every notify, redact, blob, scope and space surface stage B moved
//! into `access/`, is driven by one closure over one world, for an owner, a member, a guest and an
//! outsider, and must give the answer the world's labels say — and, for channels, the same answer
//! as `access::read` itself. An export holds what its account wrote, whatever it can read. Since stage C
//! every kind of write that names a message has a row too: hidden and unknown ones answer alike. A row
//! drives the production surface (the handler, the relay, the live fan-out) and asserts what it returns or sends, so a caller that stops applying its check fails
//! its own row (Astra stage-A review, finding 5). A source scan keys coverage to the production
//! function: every `(file, fn)` outside `access/` that names something from `access::read` has a
//! row here, or names the test that drives it.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chorus_server::access::{blob, export, notify, read, redact, scope};
use chorus_server::api_data::Principal;
use chorus_server::{activity, api_data, app, messages, notifier, oplog, receipts, search, spaces};
use common::identity::{NOW, World};
use common::source_scan::{
    block_end, collect_rs_files, is_ident, keyword_at, lex, preceded_by_path, starts_with_at, test_module_ranges,
};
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
    // D-454: from before Carol was let in, so every surface keeps it from her
    let m_before = w.say(&alice, &space, &open, &[&a_member], "before you came");
    let t_before = w.channel(&alice, &space, "thread", "t-before", json!({"parent_message_id": m_before}));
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
    let m_t_before = w.say(&alice, &space, &t_before, &[&a_member], "under an old message");
    let m_closed = w.say(&alice, &space, &closed, &[&a_member], "closed door");
    let m_bob = w.say(&bob, &space, &open, &[&b_member], "bob here");
    // Each message carries a file its author uploaded (`blob::can_read`).
    for m in [&m_before, &m_t_before, &m_open, &aside, &m_t_open, &m_t_aside, &m_closed, &m_bob] {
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
        for ch in [&open, &closed, &t_open, &t_aside, &t_before] {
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
            ("thread under a message from before the guest", t_before, [true, true, false, false]),
        ],
        messages: vec![
            ("message from before the guest", m_before, [true, true, false, false]),
            ("reply under a message from before the guest", m_t_before, [true, true, false, false]),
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
    ("activity.rs", "on_op_scoped", "a message notification is queued for the viewer", notified),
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
            chorus_server::access::scope::can_access(&f.w.c, v, &format!("space:{}", f.space)).unwrap()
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
        "ingest.rs",
        "restore_copy_readable",
        "a restore push's foreign duplicate (D-547, Astra d547 r3): the stamp only where pull would hand it over (can_access on the stored scope, then receives): `app::sync::tests::a_restore_push_never_gets_the_stamp_of_an_op_it_cannot_receive`",
    ),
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
        ("activity.rs", "on_op_scoped", "a notification to every account holding the scope", |f, v, _| {
            chorus_server::access::scope::can_access(&f.w.c, v, &format!("space:{}", f.space)).unwrap()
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
    for (at, end, leaves) in common::source_scan::use_items(&code) {
        for (path, alias) in leaves {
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
        unit: Vec::new(),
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
    let damaged_answer = chorus_server::access::write::poll::denied(&f.w.c, &bob, &on_damaged, at).unwrap();
    let unknown_answer = chorus_server::access::write::poll::denied(&f.w.c, &bob, &on_unknown, at).unwrap();
    assert_eq!(damaged_answer, unknown_answer, "a poll vote tells a hidden damaged row apart from an unknown id");
}

/// A write that names a message: (caller file, caller fn, surface, the op, whether an id the server never saw takes
/// the hidden answer too). The op: kind, scope, entity, payload, from (the space, a chat the writer may write in, one
/// of the writer's members, the message, a fresh id).
type NamingWrite = fn(&str, &str, &str, &str, &str) -> (&'static str, String, String, serde_json::Value);

fn in_space(space: &str) -> String {
    format!("space:{space}")
}

/// The one exception of `docs/ACCESS.md` says `false`: a send with a fresh id is a new message (§2.3, the accepted
/// create-only oracle).
const WRITE_ROWS: &[(&str, &str, &str, NamingWrite, bool)] = &[
    (
        "access/write/target.rs",
        "related_write_refusal",
        "message.send of an id already used",
        |s, ch, me, m, _| {
            (
                "message.send",
                in_space(s),
                m.into(),
                json!({"channel_id": ch, "authors": [me], "text": "x", "entities": []}),
            )
        },
        false,
    ),
    (
        "access/write/target.rs",
        "related_write_refusal",
        "message.forward of an id already used",
        |s, ch, me, m, _| ("message.forward", in_space(s), m.into(), json!({"channel_id": ch, "authors": [me]})),
        false,
    ),
    (
        "access/write/target.rs",
        "referenced_message_accessible",
        "message.send reply_to",
        |s, ch, me, m, new| {
            let p = json!({"channel_id": ch, "authors": [me], "text": "x", "entities": [], "reply_to": m});
            ("message.send", in_space(s), new.into(), p)
        },
        true,
    ),
    (
        "access/write/target.rs",
        "referenced_message_accessible",
        "message.forward forward_of_id",
        |s, ch, me, m, new| {
            ("message.forward", in_space(s), new.into(), json!({"channel_id": ch, "authors": [me], "forward_of_id": m}))
        },
        true,
    ),
    (
        "access/write/target.rs",
        "target_hold",
        "reaction.add",
        |s, _, me, m, _| {
            let p = json!({"target_type": "message", "target_id": m, "emoji": "heart", "member_id": me});
            ("reaction.add", in_space(s), m.into(), p)
        },
        true,
    ),
    (
        "access/write/target.rs",
        "target_hold",
        "reaction.remove",
        |s, _, me, m, _| {
            let p = json!({"target_type": "message", "target_id": m, "emoji": "heart", "member_id": me});
            ("reaction.remove", in_space(s), m.into(), p)
        },
        true,
    ),
    (
        "access/write/target.rs",
        "target_hold",
        "message.pin",
        |s, _, _, m, _| ("message.pin", in_space(s), m.into(), json!({})),
        true,
    ),
    (
        "access/write/target.rs",
        "target_hold",
        "message.unpin",
        |s, _, _, m, _| ("message.unpin", in_space(s), m.into(), json!({})),
        true,
    ),
    (
        "access/write/target.rs",
        "target_hold",
        "message.edit",
        |s, _, _, m, _| ("message.edit", in_space(s), m.into(), json!({"text": "x", "entities": []})),
        true,
    ),
    (
        "access/write/target.rs",
        "target_hold",
        "message.delete",
        |s, _, _, m, _| ("message.delete", in_space(s), m.into(), json!({})),
        true,
    ),
    (
        "access/write/target.rs",
        "target_hold",
        "message.poll_close",
        |s, ch, _, m, _| ("message.poll_close", in_space(s), m.into(), json!({"channel_id": ch})),
        true,
    ),
    (
        "access/write/target.rs",
        "target_hold",
        "message.restore",
        |s, _, _, m, _| ("message.restore", in_space(s), m.into(), json!({})),
        true,
    ),
    (
        "access/write/target.rs",
        "target_hold",
        "checklist.set",
        |s, _, me, m, _| {
            let p = json!({"message_id": m, "member_id": me, "item_id": "i1", "done": true});
            ("checklist.set", in_space(s), m.into(), p)
        },
        true,
    ),
    (
        "access/write/target.rs",
        "target_hold",
        "handover.ack",
        |s, _, me, m, _| ("handover.ack", in_space(s), m.into(), json!({"message_id": m, "member_id": me})),
        true,
    ),
    (
        "access/write/target.rs",
        "target_hold",
        "channel.create of a thread",
        |s, _, _, m, new| {
            let p = json!({"space_id": s, "kind": "thread", "name": "t", "parent_message_id": m});
            ("channel.create", in_space(s), new.into(), p)
        },
        true,
    ),
    (
        "access/write/target.rs",
        "read_target_reachable",
        "read.mark",
        |s, ch, _, m, _| ("read.mark", in_space(s), ch.into(), json!({"channel_id": ch, "message_id": m})),
        true,
    ),
    (
        "access/write/target.rs",
        "read_target_reachable",
        "read.set",
        |s, _, _, m, new| ("read.set", in_space(s), new.into(), json!({"message_id": m, "reader_member_id": ""})),
        true,
    ),
    (
        "access/write/poll.rs",
        "vote_denied",
        "poll.vote",
        |_, _, me, m, _| ("poll.vote", String::new(), m.into(), json!({"member_id": me, "choices": ["y"]})),
        true,
    ),
    (
        "access/write/poll.rs",
        "nudge_denied",
        "poll.nudge",
        |_, _, me, m, _| ("poll.nudge", String::new(), m.into(), json!({"member_ids": [me]})),
        true,
    ),
];

/// The same of a post, whose poll is voted on, nudged and closed too.
const POST_ROWS: &[(&str, &str, &str, NamingWrite)] = &[
    ("access/write/poll.rs", "vote_denied", "poll.vote", |_, _, me, p, _| {
        ("poll.vote", String::new(), p.into(), json!({"member_id": me, "choices": ["y"]}))
    }),
    ("access/write/poll.rs", "nudge_denied", "poll.nudge", |_, _, me, p, _| {
        ("poll.nudge", String::new(), p.into(), json!({"member_ids": [me]}))
    }),
    ("access/write/poll.rs", "close_denied", "post.poll_close", |_, _, _, p, _| {
        ("post.poll_close", String::new(), p.into(), json!({}))
    }),
    ("access/write/target.rs", "post_readable", "reaction.add on a post", |s, _, me, p, new| {
        let payload = json!({"target_type": "post", "target_id": p, "emoji": "heart", "member_id": me});
        ("reaction.add", in_space(s), new.into(), payload)
    }),
    ("access/write/target.rs", "post_readable", "post.create reply_to", |_, _, me, p, new| {
        let payload = json!({"kind": "entry", "text": "x", "authors": [me], "visibility": {"mode": "server"},
                             "reply_to": p});
        ("post.create", String::new(), new.into(), payload)
    }),
];

/// A row names the function whose answer it holds: the matrix's message points a reader there, so it must be there.
#[test]
fn every_write_row_names_a_function_that_is_there() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let of_messages = WRITE_ROWS.iter().map(|(file, func, ..)| (*file, *func));
    for (file, func) in of_messages.chain(POST_ROWS.iter().map(|(file, func, ..)| (*file, *func))) {
        let code = std::fs::read_to_string(src.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert!(code.contains(&format!("fn {func}(")), "{file} has no `fn {func}`");
    }
}

/// Every kind that names a message has a row, so a new one is judged by this matrix too.
#[test]
fn every_kind_that_names_a_message_has_a_write_row() {
    let rowed: BTreeSet<&str> = WRITE_ROWS.iter().map(|(.., write, _)| write("s", "c", "me", "m", "new").0).collect();
    let mut w = World::new();
    let mut op = vote_on(&mut w, "a", "me", "m");
    op.payload = json!({"message_id": "m", "target_type": "message", "target_id": "m"});
    let names = |kind: &str| {
        let mut op = op.clone();
        op.kind = kind.into();
        chorus_server::access::subject::of(&op).is_some()
    };
    let missing: Vec<&str> = chorus_core::op::CATALOGUE
        .iter()
        .map(|s| s.kind)
        // a tally is the server's own
        .filter(|k| (names(k) || *k == "channel.create") && !k.ends_with(".poll_tally") && !rowed.contains(k))
        .collect();
    assert!(missing.is_empty(), "kinds that name a message without a write row: {missing:?}");
}

/// A message the writer may not see never answers as anything but hidden: public, aside, a poll, in a thread, in
/// another space or in a damaged chat are one answer, and (but for the exception of [`WRITE_ROWS`]) so is an id
/// the server never saw. For a guest, a member kept out of the
/// chat, the owner of another space and somebody who left. A post is judged the same way.
#[test]
fn a_write_naming_a_message_never_tells_hidden_ones_apart() {
    let mut f = world();
    let (alice, bob, carol) = (f.viewers[0].clone(), f.viewers[1].clone(), f.viewers[2].clone());
    let space = f.space.clone();
    let id_of = |list: &[(&'static str, String, [bool; 4])], name: &str| {
        list.iter().find(|(n, ..)| *n == name).unwrap_or_else(|| panic!("{name}")).1.clone()
    };
    let (open, closed) = (id_of(&f.channels, "#open"), id_of(&f.channels, "#closed"));
    let a_member: String =
        f.w.c.query_row("SELECT id FROM member WHERE account_id = ?1", [&alice], |r| r.get(0)).unwrap();
    let b_member: String =
        f.w.c.query_row("SELECT id FROM member WHERE account_id = ?1", [&bob], |r| r.get(0)).unwrap();
    let c_member = f.w.member(&carol, "Cedar");
    let only_ours = json!({"visibility": {"mode": "members", "member_ids": [a_member]}});
    let aside = |f: &mut Fixture, space: &str, ch: &str| {
        let at = f.w.at();
        f.w.say_at(&alice, space, ch, &[&a_member], "ours", at, only_ours.clone())
    };
    let rule = |f: &mut Fixture, space: &str, ch: &str, who: &str, allow: &[&str], deny: &[&str]| {
        let p = json!({"target_type": "account", "target_id": who, "allow": allow, "deny": deny});
        f.w.op(&alice, "channel.set_permission", &in_space(space), ch, p);
    };
    rule(&mut f, &space, &open, &carol, &["view", "send", "react", "pin", "thread"], &[]);
    let in_closed = id_of(&f.messages, "message in #closed");
    let closed_thread = f.w.channel(&alice, &space, "thread", "t", json!({"parent_message_id": in_closed}));
    let options = json!({"poll": {"options": [{"id": "y", "text": "Yes"}, {"id": "n", "text": "No"}]}});
    let poll = |f: &mut Fixture, space: &str, ch: &str| {
        let at = f.w.at();
        f.w.say_at(&alice, space, ch, &[&a_member], "well?", at, options.clone())
    };
    let mut hidden = vec![
        ("public", in_closed),
        ("aside", aside(&mut f, &space, &closed)),
        ("a poll", poll(&mut f, &space, &closed)),
        ("public, in a thread", f.w.say(&alice, &space, &closed_thread, &[&a_member], "deeper")),
        ("aside, in a thread", aside(&mut f, &space, &closed_thread)),
        ("a poll, in a thread", poll(&mut f, &space, &closed_thread)),
    ];
    // Another space of Alice's: Bob is in it but kept out of its #back, Carol is a guest of its #front only.
    let other = f.w.space(&alice, "shared", "Elsewhere");
    f.w.join(&alice, &other, &bob);
    let front = f.w.channel(&alice, &other, "text", "front", json!({}));
    let back = f.w.channel(&alice, &other, "text", "back", json!({}));
    rule(&mut f, &other, &front, &carol, &["view"], &[]);
    rule(&mut f, &other, &back, &bob, &[], &["view"]);
    hidden.push(("public, in another space", f.w.say(&alice, &other, &back, &[&a_member], "back")));
    hidden.push(("aside, in another space", aside(&mut f, &other, &back)));
    hidden.push(("a poll, in another space", poll(&mut f, &other, &back)));
    // Damaged chats everybody could view if they were whole: the channel row is gone (a restore has not brought it
    // yet), a thread's parent message is another space's, a chat has no recorded root, and a thread's parent was purged
    // when a purge still kept nothing (before D-463).
    for (what, damage) in [
        (["public, its channel not here", "aside, its channel not here", "a poll, its channel not here"], "gone"),
        (["public, its thread torn", "aside, its thread torn", "a poll, its thread torn"], "torn"),
        (["public, no recorded root", "aside, no recorded root", "a poll, no recorded root"], "unplaced"),
        (["public, old purged parent", "aside, old purged parent", "a poll, old purged parent"], "purged before D-463"),
    ] {
        let mut ch = f.w.channel(&alice, &space, "text", damage, json!({}));
        rule(&mut f, &space, &ch, &carol, &["view", "send", "react", "pin", "thread"], &[]);
        let mut parent = String::new();
        if matches!(damage, "torn" | "purged before D-463") {
            parent = f.w.say(&alice, &space, &ch, &[&a_member], "torn off");
            ch = f.w.channel(&alice, &space, "thread", "t", json!({"parent_message_id": parent}));
        }
        let said =
            [f.w.say(&alice, &space, &ch, &[&a_member], "x"), aside(&mut f, &space, &ch), poll(&mut f, &space, &ch)];
        hidden.extend(what.into_iter().zip(said));
        let foreign = hidden.iter().find(|(n, _)| *n == "public, in another space").unwrap().1.clone();
        let done = match damage {
            "gone" => f.w.c.execute("DELETE FROM channel WHERE id = ?1", [&ch]),
            "torn" => f.w.c.execute(
                "UPDATE channel SET parent_message_id = ?2, root_channel_id = NULL, depth = NULL WHERE id = ?1",
                [&ch, &foreign],
            ),
            "purged before D-463" => {
                f.w.c.execute("DELETE FROM message WHERE id = ?1", [&parent]).unwrap();
                f.w.c
                    .execute("UPDATE op SET payload = '{\"purged\":true}' WHERE entity_id = ?1", [&parent])
                    .unwrap();
                f.w.c.execute("UPDATE channel SET root_channel_id = NULL, depth = NULL WHERE id = ?1", [&ch])
            }
            _ => f.w.c.execute("UPDATE channel SET root_channel_id = NULL, depth = NULL WHERE id = ?1", [&ch]),
        };
        assert_eq!(done.unwrap(), 1);
    }
    // Dave owns a space and is in none of Alice's. Finch was in the shared one, spoke there and left, and owns one too.
    let dave = f.viewers[3].clone();
    let d_member = f.w.member(&dave, "Dogwood");
    let finch = f.w.account("system", "finch");
    let f_member = f.w.member(&finch, "Finch");
    f.w.join(&alice, &space, &finch);
    f.w.say(&finch, &space, &open, &[&f_member], "bye");
    f.w.op(&finch, "space.leave", &in_space(&space), &space, json!({"account_id": finch}));
    let own_space = |f: &mut Fixture, who: &str| {
        let home = f.w.space(who, "shared", "Own");
        let ch = f.w.channel(who, &home, "text", "own", json!({}));
        (home, ch)
    };
    let (d_space, d_open) = own_space(&mut f, &dave);
    let (f_space, f_open) = own_space(&mut f, &finch);
    // to those two the open chat is another space's as well
    let mut outside = hidden.clone();
    outside.push(("public, in #open", id_of(&f.messages, "public message")));
    outside.push(("aside, in #open", id_of(&f.messages, "aside")));
    outside.push(("a poll, in #open", poll(&mut f, &space, &open)));

    let fresh = f.w.id();
    let post = |f: &mut Fixture, extra: serde_json::Value| {
        let (id, scope) = (f.w.id(), format!("account:{alice}"));
        let mut p = json!({"kind": "entry", "text": "x", "authors": [a_member], "visibility": {"mode": "private"}});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        f.w.op(&alice, "post.create", &scope, &id, p);
        id
    };
    let posts = [
        ("private", post(&mut f, json!({}))),
        ("a private poll", post(&mut f, options.clone())),
        ("unknown", f.w.id()),
    ];

    let mut wrong = Vec::new();
    for (standing, who, me, space, open, hidden) in [
        ("member", &bob, &b_member, &space, &open, &hidden),
        ("guest", &carol, &c_member, &space, &open, &hidden),
        ("owner of another space", &dave, &d_member, &d_space, &d_open, &outside),
        ("former member", &finch, &f_member, &space, &open, &outside),
        ("former member, from a space of their own", &finch, &f_member, &f_space, &f_open, &outside),
    ] {
        let of_messages = WRITE_ROWS.iter().map(|(file, func, surface, write, unknown_too)| {
            let mut targets: Vec<(&str, &String)> = hidden.iter().map(|(n, m)| (*n, m)).collect();
            if *unknown_too {
                targets.push(("unknown", &fresh));
            }
            (file, func, surface, write, targets)
        });
        let of_posts = POST_ROWS.iter().map(|(file, func, surface, write)| {
            (file, func, surface, write, posts.iter().map(|(n, p)| (*n, p)).collect::<Vec<_>>())
        });
        for (file, func, surface, write, targets) in of_messages.chain(of_posts) {
            let mut answers: BTreeMap<(String, String), Vec<&str>> = BTreeMap::new();
            for (name, m) in targets {
                let new = f.w.id();
                let (kind, scope, entity, payload) = write(space, open, me, m, &new);
                let scope = if scope.is_empty() { format!("account:{who}") } else { scope };
                let answer = f.w.refusal(who, kind, &scope, &entity, payload);
                assert_ne!(
                    answer.0, "bad_request",
                    "{surface}: the row's op must be one a device could send: {answer:?}"
                );
                answers.entry(answer).or_default().push(name);
            }
            if answers.len() != 1 {
                wrong.push(format!("{standing}: {file}::{func} {surface}: {answers:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "a write tells hidden messages apart:\n{}", wrong.join("\n"));

    // Whoever may view the chat is still told what is wrong.
    let mine = id_of(&f.messages, "member's message");
    let theirs = id_of(&f.messages, "public message");
    let private = id_of(&f.messages, "aside");
    let before = id_of(&f.messages, "message from before the guest");
    let mut again = |who: &str, me: &str, m: &str| {
        let p = json!({"channel_id": open, "authors": [me], "text": "x", "entities": []});
        f.w.refused(who, "message.send", &in_space(&space), m, p)
    };
    assert_eq!(again(&bob, &b_member, &mine), "that message already exists");
    for (who, me) in [(&bob, &b_member), (&carol, &c_member)] {
        assert_eq!(again(who, me, &theirs), "that message belongs to another account");
        assert_eq!(again(who, me, &private), "that item is private");
    }
    assert_eq!(again(&carol, &c_member, &before), "that item is private", "older than the let-in reads like an aside");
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

        // 2. Write path (ingest::accept -> access::write::judge): a member outside the kept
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

        // 5. Sticky speakers (autoproxy: in messages::send through access::identity::default_speaker)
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

/// D-443 caller matrix for R2c (IDENTITY §5.7, D-189, D-264): drives every server consumer over
/// shared, DM and internal worlds: policy/speakers, write refusal (send, forward, edit segments,
/// reactions, D-272 unattributed), CurrentView, REST messages, search, blobs, notification queue,
/// thread inheritance (parent + own, hard as parent), inseparable closure, lineage, recorded-here
/// only (inferred present[access] does not trigger), and other-account isolation; `null`/`[]`
/// clearing resumes visibility and notifications. The depth-32 root-chain boundary is pinned by
/// `fixtures/identity/access/depth.json`.
#[test]
fn chat_exclude_hard_space_and_thread_inheritance() {
    use chorus_core::identity::access::Kept;
    use chorus_server::access::identity;
    use chorus_server::access::read::CurrentView;
    use common::identity::{dm, internal};

    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let bob_mem = w.member(&bob, "Birch");
    let kai = w.member(&alice, "Kai");
    let june = w.member(&alice, "June");
    let lune = w.member(&alice, "Lune");
    let muse = w.member(&alice, "Muse");
    let wren = w.member(&alice, "Wren");
    let alice_scope = format!("account:{alice}");
    let peer = |m: &str| json!({"role": "peer", "kind": "member", "id": m});

    // Equivalent makes kai and lune inseparable.
    let (equiv, [ev1, ev2]) = chorus_core::identity::template_patches(&alice, "equivalent").unwrap();
    w.push(&alice, "reltype.set", &alice_scope, &equiv, ev1).unwrap();
    w.push(&alice, "reltype.set", &alice_scope, &equiv, ev2).unwrap();
    let rel = w.id();
    w.push(
        &alice,
        "relationship.set",
        &alice_scope,
        &rel,
        json!({"form": "v2", "type_id": equiv, "ends": [peer(&kai), peer(&lune)]}),
    )
    .unwrap();

    // A presence-only relation june <-> muse: muse is inferred in present[access], never recorded here.
    let link = w.id();
    w.push(&alice, "reltype.set", &alice_scope, &link, json!({"name": "Presence", "is_symmetric": true})).unwrap();
    w.push(&alice, "reltype.set", &alice_scope, &link, json!({"present": {"access": "both"}})).unwrap();
    let rel2 = w.id();
    w.push(
        &alice,
        "relationship.set",
        &alice_scope,
        &rel2,
        json!({"form": "v2", "type_id": link, "ends": [peer(&june), peer(&muse)]}),
    )
    .unwrap();

    // Lineage: wren replaced by kai, so an exclusion naming wren excludes kai too.
    let rm = w.id();
    let t_rm = w.at();
    w.op(
        &alice,
        "remap.create",
        &alice_scope,
        &rm,
        json!({
            "effective_at": t_rm,
            "scope": "partial",
            "entries": [{"id": "e1", "from": [wren], "to": [kai], "mode": "replaced", "past": "keep"}]
        }),
    );

    let space = w.space(&alice, "shared", "Grove");
    w.join(&alice, &space, &bob);
    let room = w.channel(&alice, &space, "text", "room", json!({}));
    let space_scope = format!("space:{space}");
    w.pref(&alice, &format!("notify_channel:{room}"), json!("all"));
    w.pref(&bob, &format!("notify_channel:{room}"), json!("all"));
    let shown = w.say(&bob, &space, &room, &[&bob_mem], "r2c_shared_token");
    let att = format!("att-{shown}");
    let hash = format!("hash-{shown}");
    w.c.execute(
        "INSERT INTO attachment(id, account_id, blob_hash, created_at) VALUES (?1, ?2, ?3, 0)",
        rusqlite::params![att, &bob, &hash],
    )
    .unwrap();
    w.c.execute(
        "INSERT INTO item_attachment(owner_type, owner_id, attachment_id, position) VALUES ('message', ?1, ?2, 0)",
        rusqlite::params![&shown, &att],
    )
    .unwrap();

    let pref_policy = |w: &World, viewer: &str, ch: &str, now: i64| identity::policy(&w.c, viewer, ch, now).unwrap();
    let surfaces = |w: &World, viewer: &str, ch: &str, m: &str, now: i64| -> (bool, bool, bool) {
        let p = Principal::owner(viewer);
        let mut cv = CurrentView::new_at(&w.c, &p, now).unwrap();
        (cv.channel_visible(ch).unwrap(), cv.kept_chat_visible(ch).unwrap(), cv.message(m).unwrap())
    };
    let hits = |w: &World, viewer: &str, q: &str| -> usize {
        let p = Principal::owner(viewer);
        search::messages(&w.c, &p, &search::MessageQuery { q: q.into(), ..Default::default() }).unwrap()["items"]
            .as_array()
            .unwrap()
            .len()
    };
    let queued = |w: &World, recipient: &str, m: &str| -> i64 {
        w.c.query_row(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
            rusqlite::params![recipient, m],
            |r| r.get(0),
        )
        .unwrap()
    };

    // Shared space (D-264 hard): kai, lune and wren->kai are excluded; june is recorded here.
    w.pref(&alice, &format!("chat_exclude:{room}"), json!([wren, kai, kai]));
    w.legacy_switch(&alice, json!([World::entry("front", &june)]));
    let now = w.at();
    let pol = pref_policy(&w, &alice, &room, now);
    assert!(matches!(pol.kept, Kept::Open), "excluded member away: open");
    assert!(pol.speakers.allows(Some(&june)), "june may speak");
    assert!(!pol.speakers.allows(Some(&kai)), "kai is excluded");
    assert!(!pol.speakers.allows(Some(&lune)), "lune is inseparable from kai");
    assert!(!pol.speakers.allows(None), "D-272 unattributed speech is refused in an excluded shared chat");
    assert_eq!(surfaces(&w, &alice, &room, &shown, now), (true, true, true));
    let pa = Principal::owner(&alice);
    assert!(messages::one(&w.c, &pa, &shown).unwrap().is_some());
    assert!(messages::list(&w.c, &pa, &room, &messages::Page::default()).unwrap().is_some());
    assert_eq!(hits(&w, &alice, "r2c_shared_token"), 1);
    assert!(search::message_by_id(&w.c, &pa, &shown).unwrap().is_some());
    assert!(blob::can_read(&w.c, &alice, &hash, &bob).unwrap());
    assert_eq!(queued(&w, &alice, &shown), 1, "excluded member away: the chat still notifies");

    let june_msg = w.say(&alice, &space, &room, &[&june], "june allowed away");
    let attempt = |w: &mut World, kind: &str, entity: &str, payload: serde_json::Value| -> String {
        let code_msg = w.refusal(&alice, kind, &space_scope, entity, payload);
        assert_eq!(code_msg.0, "forbidden", "{kind}: {code_msg:?}");
        assert!(code_msg.1.contains("closed to some of your members"), "{kind}: {code_msg:?}");
        code_msg.1
    };
    let id = w.id();
    attempt(&mut w, "message.send", &id, json!({"channel_id": room, "authors": [kai], "text": "no", "entities": []}));
    let id = w.id();
    attempt(&mut w, "message.send", &id, json!({"channel_id": room, "authors": [wren], "text": "no", "entities": []}));
    let id = w.id();
    attempt(&mut w, "message.forward", &id, json!({"channel_id": room, "authors": [kai]}));
    attempt(
        &mut w,
        "message.edit",
        &june_msg,
        json!({"message_id": june_msg, "text": "edited", "entities": [], "segments": [{"offset": 0, "length": 6, "authors": [kai]}]}),
    );
    attempt(
        &mut w,
        "reaction.add",
        &shown,
        json!({"target_type": "message", "target_id": shown, "emoji": "heart", "member_id": lune}),
    );
    attempt(
        &mut w,
        "reaction.remove",
        &shown,
        json!({"target_type": "message", "target_id": shown, "emoji": "heart", "member_id": kai}),
    );
    let id = w.id();
    attempt(&mut w, "message.send", &id, json!({"channel_id": room, "authors": [lune], "text": "no", "entities": []}));
    let id = w.id();
    attempt(&mut w, "message.send", &id, json!({"channel_id": room, "authors": [], "text": "no", "entities": []}));

    // The other account is untouched while the excluded member is away and while here.
    let now = w.at();
    let polb = pref_policy(&w, &bob, &room, now);
    assert!(matches!(polb.kept, Kept::Open));
    assert!(polb.speakers.allows(Some(&bob_mem)));
    assert_eq!(surfaces(&w, &bob, &room, &shown, now), (true, true, true));
    assert_eq!(hits(&w, &bob, "r2c_shared_token"), 1);
    assert!(blob::can_read(&w.c, &bob, &hash, &bob).unwrap());

    // Now the excluded member is recorded here: the shared chat is hidden and silent for Alice.
    w.legacy_switch(&alice, json!([World::entry("front", &kai)]));
    let now = w.at();
    let pol = pref_policy(&w, &alice, &room, now);
    assert!(matches!(pol.kept, Kept::Closed));
    assert!(!pol.speakers.allows(Some(&kai)));
    assert!(!pol.speakers.allows(Some(&lune)));
    assert!(pol.speakers.allows(Some(&june)), "everyone else of ours may still speak");
    assert_eq!(
        surfaces(&w, &alice, &room, &shown, now),
        (false, true, false),
        "D-264 hides CurrentView channel/message; the separate D-098 kept-chat rule stays open in a shared space"
    );
    // D-264 hides the chat from CurrentView (Find); structural Fetch reads remain available to
    // the owning account (the access model separates Find from Fetch).
    assert!(messages::one(&w.c, &pa, &shown).unwrap().is_some());
    assert!(messages::list(&w.c, &pa, &room, &messages::Page::default()).unwrap().is_some());
    assert_eq!(hits(&w, &alice, "r2c_shared_token"), 0);
    assert!(search::message_by_id(&w.c, &pa, &shown).unwrap().is_none());
    assert!(!blob::can_read(&w.c, &alice, &hash, &bob).unwrap());
    let hidden = w.say(&bob, &space, &room, &[&bob_mem], "r2c_hidden_token");
    assert_eq!(queued(&w, &alice, &hidden), 0, "a hidden chat queued a notification");
    let june_here = w.say(&alice, &space, &room, &[&june], "r2c_june_token");
    assert_eq!(queued(&w, &bob, &june_here), 1, "the other account is still notified");
    let now = w.at();
    assert!(matches!(pref_policy(&w, &bob, &room, now).kept, Kept::Open));
    assert_eq!(surfaces(&w, &bob, &room, &hidden, now), (true, true, true));
    assert_eq!(hits(&w, &bob, "r2c_hidden_token"), 1);
    assert!(blob::can_read(&w.c, &bob, &hash, &bob).unwrap());

    // Threads inherit the parent channel's exclusion and stay hard as the parent's rule, whatever
    // their own default space is.
    let t1 = w.channel(&alice, &space, "thread", "t1", json!({"parent_message_id": shown}));
    let t1_msg = w.say(&alice, &space, &t1, &[&june], "r2c_thread_token");
    let t2 = w.channel(&alice, &space, "thread", "t2", json!({"parent_message_id": t1_msg}));
    let t2_msg = w.say(&alice, &space, &t2, &[&june], "r2c_deep_thread_token");
    let now = w.at();
    for (ch, m) in [(&t1, &t1_msg), (&t2, &t2_msg)] {
        let pol = pref_policy(&w, &alice, ch, now);
        assert!(matches!(pol.kept, Kept::Closed), "thread {ch} inherits the parent exclusion");
        assert!(!pol.speakers.allows(Some(&kai)));
        assert!(pol.speakers.allows(Some(&june)), "thread {ch} is hard as its parent, not a DM list");
        assert!(!surfaces(&w, &alice, ch, m, now).0, "thread {ch} is hidden");
    }
    assert_eq!(hits(&w, &alice, "r2c_deep_thread_token"), 0);
    let id = w.id();
    let code_msg = w.refusal(
        &alice,
        "message.send",
        &space_scope,
        &id,
        json!({"channel_id": t2, "authors": [kai], "text": "no", "entities": []}),
    );
    assert_eq!(code_msg.0, "forbidden");
    assert!(code_msg.1.contains("closed to some of your members"), "{code_msg:?}");

    // The thread's own exclusion is added to the parent's and applies down the chain.
    w.pref(&alice, &format!("chat_exclude:{t1}"), json!([june]));
    w.legacy_switch(&alice, json!([World::entry("front", &june)]));
    let now = w.at();
    let pol = pref_policy(&w, &alice, &t2, now);
    assert!(matches!(pol.kept, Kept::Closed), "the parent thread's own exclusion reaches its child");
    assert!(!pol.speakers.allows(Some(&june)));
    assert!(!pol.speakers.allows(Some(&kai)));
    assert!(pol.speakers.allows(Some(&muse)), "an unexcluded member still speaks");
    assert!(!surfaces(&w, &alice, &t2, &t2_msg, now).0);
    let code_msg = w.refusal(
        &alice,
        "message.edit",
        &space_scope,
        &t2_msg,
        json!({"message_id": t2_msg, "text": "edited", "entities": [], "segments": [{"offset": 0, "length": 6, "authors": [june]}]}),
    );
    assert_eq!(code_msg.0, "forbidden");
    assert!(code_msg.1.contains("closed to some of your members"), "{code_msg:?}");

    // Clearing the own exclusion (null) and the parent's ([]) with the excluded member away
    // restores visibility and speech.
    w.pref(&alice, &format!("chat_exclude:{t1}"), json!(null));
    let now = w.at();
    let pol = pref_policy(&w, &alice, &t2, now);
    assert!(matches!(pol.kept, Kept::Open));
    assert!(pol.speakers.allows(Some(&june)));
    assert!(surfaces(&w, &alice, &t2, &t2_msg, now).0);
    w.pref(&alice, &format!("chat_exclude:{room}"), json!([]));
    let now = w.at();
    assert!(matches!(pref_policy(&w, &alice, &room, now).kept, Kept::Open));
    assert_eq!(surfaces(&w, &alice, &room, &shown, now), (true, true, true));

    // Inferred presence (muse in present[access] via june) is not recorded here and must not hide
    // or suppress the chat; recording muse here does, and null clears it.
    w.pref(&alice, &format!("chat_exclude:{room}"), json!([muse]));
    w.legacy_switch(&alice, json!([World::entry("front", &june)]));
    let now = w.at();
    let pol = pref_policy(&w, &alice, &room, now);
    assert!(matches!(pol.kept, Kept::Open), "inferred present[access] muse is not recorded here");
    assert!(!pol.speakers.allows(Some(&muse)), "an excluded member is still refused as a speaker");
    assert!(pol.speakers.allows(Some(&june)));
    assert_eq!(surfaces(&w, &alice, &room, &shown, now), (true, true, true));
    assert_eq!(hits(&w, &alice, "r2c_shared_token"), 1);
    let ping = w.say(&bob, &space, &room, &[&bob_mem], "r2c_inferred_token");
    assert_eq!(queued(&w, &alice, &ping), 1, "inferred excluded presence must not suppress notifications");
    w.legacy_switch(&alice, json!([World::entry("front", &muse)]));
    let now = w.at();
    assert!(!surfaces(&w, &alice, &room, &shown, now).0, "recording muse here hides the chat");
    w.pref(&alice, &format!("chat_exclude:{room}"), json!(null));
    let now = w.at();
    assert!(surfaces(&w, &alice, &room, &shown, now).0, "null clears the exclusion");

    // DM hard (D-098): excluded member refused with the DM text; ended member's exclusion drops;
    // null clears.
    let mut d = World::new();
    let da = d.account("system", "alpha");
    let db = d.account("person", "bravo");
    let (dm_space, _general) = dm(&mut d, &da, &db);
    let kai = d.member(&da, "Kai");
    let june = d.member(&da, "June");
    let gone = d.member(&da, "Gone");
    let chat = d.private_channel(&da, &dm_space, "Kept", &[&kai, &june]);
    d.pref(&da, &format!("chat_exclude:{chat}"), json!([kai]));
    d.legacy_switch(&da, json!([World::entry("front", &kai)]));
    let now = d.at();
    let pol = identity::policy(&d.c, &da, &chat, now).unwrap();
    assert!(matches!(pol.kept, Kept::Closed));
    assert!(!pol.speakers.allows(Some(&kai)));
    assert!(pol.speakers.allows(Some(&june)));
    let dpa = Principal::owner(&da);
    let mut cv = CurrentView::new_at(&d.c, &dpa, now).unwrap();
    assert!(!cv.channel_visible(&chat).unwrap());
    let id = d.id();
    let (code, why) = d.refusal(
        &da,
        "message.send",
        &format!("space:{dm_space}"),
        &id,
        json!({"channel_id": chat, "authors": [kai], "text": "no", "entities": []}),
    );
    assert_eq!(code, "forbidden");
    assert!(why.contains("kept to some of your members"), "DM refusal text: {why}");
    let rm = d.id();
    let t_rm = d.at();
    d.op(
        &da,
        "remap.create",
        &format!("account:{da}"),
        &rm,
        json!({
            "effective_at": t_rm,
            "scope": "partial",
            "entries": [{"id": "e1", "from": [gone], "to": [], "mode": "ended", "past": "keep"}]
        }),
    );
    d.pref(&da, &format!("chat_exclude:{chat}"), json!([gone]));
    d.legacy_switch(&da, json!([World::entry("front", &kai)]));
    let now = d.at();
    let mut cv = CurrentView::new_at(&d.c, &dpa, now).unwrap();
    assert!(cv.channel_visible(&chat).unwrap(), "an ended member's exclusion drops");
    let pol = identity::policy(&d.c, &da, &chat, now).unwrap();
    assert!(!matches!(pol.kept, Kept::Closed));
    assert!(pol.speakers.allows(Some(&kai)));
    d.pref(&da, &format!("chat_exclude:{chat}"), json!(null));

    // Internal chats stay soft (D-010/D-097): no server refusal, no hiding; the client list hiding
    // and composer guard are separate.
    let mut i = World::new();
    let ia = i.account("system", "alpha");
    let ikai = i.member(&ia, "Kai");
    let ijune = i.member(&ia, "June");
    let home = internal(&mut i, &ia);
    let chat = i.channel(&ia, &home, "text", "notes", json!({}));
    let msg = i.say(&ia, &home, &chat, &[&ijune], "r2c_internal_token");
    i.pref(&ia, &format!("chat_exclude:{chat}"), json!([ikai]));
    i.legacy_switch(&ia, json!([World::entry("front", &ikai)]));
    let now = i.at();
    let pol = identity::policy(&i.c, &ia, &chat, now).unwrap();
    assert!(matches!(pol.kept, Kept::Open));
    assert!(pol.speakers.allows(Some(&ikai)), "internal exclusion is soft: the server refuses nothing");
    let ipa = Principal::owner(&ia);
    let mut cv = CurrentView::new_at(&i.c, &ipa, now).unwrap();
    assert!(cv.channel_visible(&chat).unwrap());
    assert!(cv.message(&msg).unwrap());
    let found = search::messages(
        &i.c,
        &Principal::owner(&ia),
        &search::MessageQuery { q: "r2c_internal_token".into(), ..Default::default() },
    )
    .unwrap();
    assert_eq!(found["items"].as_array().unwrap().len(), 1);
    i.say(&ia, &home, &chat, &[&ikai], "internal soft write accepted");
}

/// A page of messages and a search's neighbours ask once where the reader's history starts (D-133, D-454). They show
/// what the per-message rule shows, on every page and in both directions: for a member with and without `history`, one
/// who left and came back, a guest with and without it, an outsider and a token; for a message received the very moment
/// its reader joined, one written early that came late, and in a thread.
#[test]
fn a_page_and_a_neighbor_show_what_the_message_rule_shows() {
    let mut w = World::new();
    let [alice, bob, carol, dave, erin] = ["alice", "bob", "carol", "dave", "erin"].map(|n| w.account("system", n));
    let ash = w.member(&alice, "Ash");
    let birch = w.member(&bob, "Birch");
    w.legacy_switch(&alice, json!([World::entry("front", &ash)]));
    let space = w.space(&alice, "shared", "Grove");
    let scope = format!("space:{space}");
    let open = w.channel(&alice, &space, "text", "open", json!({}));
    w.join(&alice, &space, &bob);
    let mut all = vec![w.say(&alice, &space, &open, &[&ash], "first")];
    all.push(w.say(&bob, &space, &open, &[&birch], "from my first stay"));
    w.op(&bob, "space.leave", &scope, &space, json!({"account_id": bob}));
    let early = w.at();
    all.push(w.say(&alice, &space, &open, &[&ash], "while Bob was away"));
    let on_the_dot = w.say(&alice, &space, &open, &[&ash], "as they came in");
    w.join(&alice, &space, &bob);
    let thread = w.channel(&alice, &space, "thread", "t", json!({"parent_message_id": on_the_dot}));
    all.push(w.say(&alice, &space, &thread, &[&ash], "in the thread, before the guests"));
    for (who, allow) in [(&carol, json!(["view"])), (&dave, json!(["view", "history"]))] {
        let rule = json!({"target_type": "account", "target_id": who, "allow": allow, "deny": []});
        w.op(&alice, "channel.set_permission", &scope, &open, rule);
    }
    let let_in: i64 =
        w.c.query_row("SELECT max(received_at) FROM op WHERE kind = 'channel.set_permission'", [], |r| r.get(0))
            .unwrap();
    let now = w.at();
    all.push(w.say_late(&alice, &space, &open, &[&ash], "written early, here late", early, now));
    all.push(w.say(&alice, &space, &open, &[&ash], "last"));
    all.push(w.say(&alice, &space, &thread, &[&ash], "in the thread, last"));
    // received the moment Bob joined, and the moment a guest was let in
    let joined: i64 = w
        .c
        .query_row("SELECT joined_at FROM space_member WHERE account_id = ?1 AND space_id = ?2", [&bob, &space], |r| {
            r.get(0)
        })
        .unwrap();
    w.c.execute("UPDATE message SET received_at = ?2 WHERE id = ?1", rusqlite::params![on_the_dot, joined]).unwrap();
    let at_the_door = w.say(&alice, &space, &open, &[&ash], "as Dave came in");
    w.c.execute("UPDATE message SET received_at = ?2 WHERE id = ?1", rusqlite::params![at_the_door, let_in]).unwrap();
    all.extend([on_the_dot, at_the_door]);
    let place: BTreeMap<&String, (String, i64)> = all
        .iter()
        .map(|m| {
            let sql = "SELECT channel_id, occurred_at FROM message WHERE id = ?1";
            (m, w.c.query_row(sql, [m], |r| Ok((r.get(0)?, r.get(1)?))).unwrap())
        })
        .collect();

    let mut shown: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for phase in ["history", "no history", "damaged"] {
        match phase {
            "no history" => {
                let rule = json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["history"]});
                w.op(&alice, "space.set_permission", &scope, &space, rule);
            }
            "damaged" => {
                w.c.execute("UPDATE channel SET root_channel_id = NULL WHERE id = ?1", [&thread]).unwrap();
            }
            _ => {}
        }
        let accounts = [("alice", &alice), ("bob", &bob), ("carol", &carol), ("dave", &dave), ("erin", &erin)];
        for (name, who) in accounts {
            let device = Principal::owner(who);
            let made = api_data::create_token(&w.c, &device, "t", &["read:messages".into()], 0).unwrap();
            let token = api_data::principal(&w.c, made["token"].as_str().unwrap(), 0, 0).unwrap();
            for p in [&device, &token] {
                for ch in [&open, &thread] {
                    let case = format!("{phase}, {name}, token {}, thread {}", !p.is_device(), ch == &thread);
                    let mut here: Vec<&String> = all.iter().filter(|m| place[*m].0 == *ch).collect();
                    here.sort_by_key(|m| (place[*m].1, (*m).clone()));
                    let list = |q: messages::Page| -> Vec<String> {
                        let page = messages::list(&w.c, p, ch, &q).unwrap();
                        let items = page.map(|v| v["items"].as_array().unwrap().clone()).unwrap_or_default();
                        items.iter().map(|m| m["id"].as_str().unwrap().to_string()).collect()
                    };
                    let one = |m: &str| messages::one(&w.c, p, m).unwrap().is_some();
                    let mut view = read::CurrentView::new(&w.c, p).unwrap();
                    if messages::list(&w.c, p, ch, &messages::Page::default()).unwrap().is_none() {
                        // no chat to page through: search finds nothing in it, and only the author still opens their
                        // own message by its id (D-453)
                        assert!(here.iter().all(|m| !view.message(m).unwrap()), "{case}");
                        assert!(name == "alice" || here.iter().all(|m| !one(m)), "{case}");
                        continue;
                    }
                    let want: Vec<&String> = here.iter().copied().filter(|m| one(m)).collect();
                    assert_eq!(list(messages::Page::default()).iter().collect::<Vec<_>>(), want, "{case}: a page");
                    for (i, m) in want.iter().enumerate() {
                        let at = place[*m].1;
                        let q = |around: Option<String>, before, after, limit| messages::Page {
                            around,
                            before,
                            after,
                            limit: Some(limit),
                        };
                        let near = &want[i.saturating_sub(1)..want.len().min(i + 2)];
                        assert_eq!(
                            list(q(Some((*m).clone()), None, None, 2)).iter().collect::<Vec<_>>(),
                            near,
                            "{case}"
                        );
                        let older = &want[i.saturating_sub(1)..i];
                        assert_eq!(list(q(None, Some(at), None, 1)).iter().collect::<Vec<_>>(), older, "{case}");
                        let newer = &want[(i + 1).min(want.len())..want.len().min(i + 2)];
                        assert_eq!(list(q(None, None, Some(at), 1)).iter().collect::<Vec<_>>(), newer, "{case}");
                    }
                    let found: Vec<&String> = here.iter().copied().filter(|m| view.message(m).unwrap()).collect();
                    assert_eq!(found, want, "{case}: found as read");
                    for (i, m) in found.iter().enumerate() {
                        let card = view.card(m).unwrap().unwrap();
                        for (after, next) in [(false, i.checked_sub(1)), (true, Some(i + 1))] {
                            let next = next.and_then(|n| found.get(n)).map(|m| m.as_str());
                            // a fresh view: the first one keeps the reverse edges it has found
                            let mut view = read::CurrentView::new(&w.c, p).unwrap();
                            let got = view.neighbor(&card, after).unwrap();
                            let got = got.as_ref().map(|m| m["id"].as_str().unwrap());
                            assert_eq!(got, next, "{case}: the neighbour, after {after}");
                        }
                    }
                    if p.is_device() {
                        *shown.entry((phase, name)).or_default() += want.len();
                    }
                }
            }
        }
    }
    // the world does tell the readers apart, or nothing above was tested
    let count = |phase, name| shown.get(&(phase, name)).copied().unwrap_or(0);
    let total = all.len();
    assert_eq!([count("history", "alice"), count("history", "bob"), count("history", "dave")], [total; 3], "{shown:?}");
    assert!(count("history", "carol") > 0 && count("history", "carol") < count("no history", "bob"), "{shown:?}");
    assert!(count("no history", "bob") < total && count("no history", "alice") == total, "{shown:?}");
    assert_eq!(count("history", "erin"), 0, "{shown:?}");
}
