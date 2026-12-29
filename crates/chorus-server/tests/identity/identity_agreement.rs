//! The resolver against today's server code, on worlds built through the real ingest path.
//!
//! `docs/IDENTITY.md` §2 lists the server functions the resolver replaces. This file loads each
//! account's inputs with `identity_load`, resolves, and compares every answer with the function
//! §2 names — no call site is switched, nothing new is stored, and **a disagreement does not change
//! either side**: it is pinned here with both answers and `// DIFFERENCE n:`, and listed in the
//! pass's report.
//!
//! | Resolver | Today |
//! | --- | --- |
//! | stage 4 `Kept` | `perms::kept_answer` (switched to stage 4 at Batch 1 Site 1; the old `listed_in`/`with_parts` path is gone) |
//! | stage 4 `may_speak` | `perms::private_chat`, reached through `rules::write_decision` |
//! | stage 4 `ChatAccess.visible` | `access::read::CurrentView::channel` |
//! | stage 3 `present[authorship]` into the default speaker | `messages::default_author`, through `messages::send` with no authors |
//! | stage 3 `present[purpose]` | `fronts::purpose_members` (its legacy fallback for an unconfigured account, through `api_data::current_front`) |
//! | stage 3 `present[reading]` | the same pool the client readers read (there is no server readers function) |
//! | stage 3 `present[chat_alerts]`, `present[mentions]` | `activity::fronting` / `fronting_at`, whose body is `purpose_members` else the legacy interval rows |
//!
//! Questions that are asked "now" (`kept`, `may_speak`, `visible`, the default speaker) compare at
//! the newest op's time; the purpose pools also compare at times in the past, which both sides
//! answer by replaying — for a configured account through `fronts::purpose_members(at)` itself. An
//! unconfigured account's legacy fallback is a private query, reachable through `current_front` only
//! at the current moment, so its past times are not compared.
//!
//! The comparison reaches the private functions through their public doors: `rules::write_decision`
//! for `private_chat`, `messages::send` for `default_author`, `fronts::purpose_members` for
//! `fronting`. `activity::fronting`/`fronting_at` are private and cannot be called from an
//! integration test; their body is `purpose_members` with a legacy fallback that reads the live
//! `front_interval` rows, which is the source the legacy branch below uses.
//!
//! # The known differences
//!
//! A difference is recorded with the rule that explains it (the `Diff.known` field, set where the
//! comparison is made, so two causes that look alike from the strings do not merge) and a hand-built
//! test asserts both answers. Anything else fails.
//!
//! 1. A malformed `member_ids` — today's `kept_to` walks it with `json_each`, the resolver reads it
//!    as `Malformed` and hides the chat (§1.2, UI11b).
//! 2. An archived or deleted channel — today's `private_chat` and read view do not refuse on the
//!    channel's flags, the resolver hides it (IAN1 Q5).
//! 3. Nothing fronts and the account has one live member — today's `default_author` falls back to
//!    it, stage 3's authorship pool is empty.
//! 4. (Closed by I3f r2.) A person account with someone fronting — both speak as the person's own
//!    member (D-003 "always the speaker"): the REST default is core's `default_speaker` rule now.
//! 5. A deleted member in the authorship pool — the resolver's stage 3 pool still names it; the
//!    REST default (core's `default_speaker`, D-074) skips a member that cannot speak.

use crate::common;
use chorus_core::identity::access::Kept;

use std::collections::{BTreeMap, BTreeSet};

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::identity::access::{self, SpaceKind};
use chorus_core::identity::expand::Counted;
use chorus_core::identity::{self, Config, Moment};
use chorus_core::op::Op;
use chorus_core::time::TimeSource;
use chorus_server::access::read::CurrentView;
use chorus_server::api_data::Principal;
use chorus_server::{fronts, messages};
use common::identity::{World, dm, internal};
use serde_json::{Value, json};

/// The refusal a kept speaker gets today (the wording §2 says must not change).
const KEPT: &str = "this private chat is kept to some of your members: only they can speak here";
/// D-271's reasons for a write into an archived or deleted chat, a deleted space or an erased parent.
const READ_ONLY_REASONS: [&str; 5] = [
    "This channel was archived",
    "This channel was deleted",
    "This space was deleted",
    "The message this thread belongs to was deleted",
    "This thread's chat can't be found",
];

/// One answer where the two sides differ: the question, each side's answer, and — when the pass
/// already knows this one — the rule that explains it. `None` is a new difference and fails the test.
/// The reason is decided where the comparison is made, which knows the channel's stored state, so
/// two causes that look alike from the strings (a malformed list and a deleted channel both make the
/// resolver refuse a speaker) do not merge.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Diff {
    question: String,
    resolver: String,
    today: String,
    known: Option<&'static str>,
}

// The pinned differences. Neither side is changed by this pass: each is written down here and in
// the pass's report.

/// DIFFERENCE 1: `perms::kept_to` walks a stored `member_ids` with `json_each`, so a shape that is
/// not a list of member ids still yields ids (or none), while the resolver reads any non-list as
/// `Malformed` and hides the chat (§1.2, UI11b).
const MALFORMED_KEPT: &str = "malformed member list: kept_to reads the stored shape as ids, the resolver reads it as malformed and hides the chat";
const MALFORMED_VISIBLE: &str =
    "malformed member list: today reads the stored shape, the resolver reads it as malformed (hidden)";
const MALFORMED_SPEAKER: &str =
    "malformed member list: today lets a speaker through, the resolver refuses every speaker";

/// DIFFERENCE 2: `private_chat` and the read view do not refuse on the channel's own flags, while the
/// resolver refuses every speaker in an archived or deleted chat (IAN1 Q5, the narrower answer).
const GONE_KEPT: &str = "archived or deleted channel: today still computes a kept set, the resolver hides the chat";
const GONE_VISIBLE: &str = "archived or deleted channel: today still shows it, the resolver hides the chat";
const GONE_SPEAKER: &str = "archived or deleted channel: today still lets the speaker write, the resolver refuses";

/// DIFFERENCE 3: an account with no usable front whose one live member speaks today as a fallback
/// (`default_author`'s last resort); stage 3's authorship pool is empty, so the resolver says nobody.
const LONE_MEMBER: &str = "today's `default_author` falls back to the account's one live member (or a person's self member); stage 3's authorship pool is empty";

/// DIFFERENCE 4: a person account speaks as its own member "always" (D-003, §1.4); today's
/// `default_author` asks what is fronting first and only falls back to the own member. (A primary
/// cannot sit below `front`: `front::normalize` keeps at most one, on the `front` level, so a
/// `co-conscious` primary is not a shape today's data can hold.)
const PERSON_SELF: &str = "a person account speaks as its own member (D-003 `always the speaker`); today's `default_author` prefers whatever is fronting";

/// DIFFERENCE 5 (I3f r2): the REST default is core's `default_speaker` (D-074), which skips a
/// member that cannot speak (deleted); stage 3's authorship pool takes entries as recorded.
const DELETED_FRONTER: &str = "a deleted member fronting: stage 3's pool still names it, today's default (core `default_speaker`, D-074) skips it";

fn joined(ids: &[String]) -> String {
    ids.join(",")
}

/// A `message.send` op naming `member` as its only author, used to ask `rules::write_decision` the
/// speaker question exactly as a device's send would.
fn send_op(space: &str, channel: &str, member: &str, at: i64) -> Op {
    Op {
        id: new_id(at as u64, [0x51; 10]),
        kind: "message.send".into(),
        v: 1,
        scope: format!("space:{space}"),
        entity_id: Some(new_id(at as u64, [0x52; 10])),
        hlc: Hlc::new(at as u64, 0, 7),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"channel_id": channel, "authors": [member], "text": "x", "entities": []}),
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    }
}

fn channel_space(w: &World, channel: &str) -> String {
    w.c.query_row("SELECT space_id FROM channel WHERE id = ?1", [channel], |r| r.get::<_, Option<String>>(0))
        .unwrap()
        .unwrap_or_default()
}

/// Every comparison at `now`: kept, visible, may_speak. Returns the disagreements.
fn differences_now(w: &World, viewer: &str, now: i64) -> Vec<Diff> {
    let loaded = chorus_server::access::identity::load(&w.c, viewer, now).unwrap();
    let moment = Moment { at: now, presence: &loaded.presence, reader: None };
    let counted = identity::resolve(&loaded.config, &moment).counted.value().clone();
    let principal = Principal::owner(viewer);
    let mut view = CurrentView::new(&w.c, &principal).unwrap();
    let mut diffs = Vec::new();
    for (channel, chat) in &loaded.chats {
        let mine = access::chat(&loaded.config, &counted, &loaded.chats, channel, None);
        let malformed = chat.listed.is_err();
        let gone = chat.archived || chat.deleted;
        // D-098's kept set exists in `dm` spaces only (D-155); elsewhere today has no such answer.
        if chat.space == SpaceKind::Dm {
            let today = chorus_server::access::identity::kept(&w.c, viewer, channel, chorus_server::now_ms()).unwrap();
            let ids = match &today {
                Kept::Members(members) => members.as_slice(),
                Kept::Open => &[],
                Kept::Closed => {
                    assert!(!mine.visible, "closed DM {channel} is visible to {viewer}");
                    &[]
                }
            };
            if ids != mine.kept.as_slice() {
                diffs.push(Diff {
                    question: format!("kept:{channel}"),
                    resolver: joined(&mine.kept),
                    today: joined(ids),
                    known: if malformed {
                        Some(MALFORMED_KEPT)
                    } else if gone {
                        Some(GONE_KEPT)
                    } else {
                        None
                    },
                });
            }
        }
        let today_visible = view.channel_visible(channel).unwrap();
        if today_visible != mine.visible {
            diffs.push(Diff {
                question: format!("visible:{channel}"),
                resolver: mine.visible.to_string(),
                today: today_visible.to_string(),
                known: if malformed {
                    Some(MALFORMED_VISIBLE)
                } else if gone {
                    Some(GONE_VISIBLE)
                } else {
                    None
                },
            });
        }
        let space = channel_space(w, channel);
        for member in loaded.config.members.keys() {
            let mine_speaks = access::may_speak(&loaded.config, &counted, &loaded.chats, channel, member);
            let op = send_op(&space, channel, member, now);
            let refused = crate::common::identity::chat_rules(&w.c, viewer, &op);
            // D-098's speaker refusal, or D-271's read-only one for an archived or deleted chain
            // (the same "may not speak" answer, with the reason it is closed)
            if let Some(text) = &refused {
                assert!(
                    text == KEPT || READ_ONLY_REASONS.contains(&text.as_str()),
                    "a refusal for another reason is not this question's: {text}"
                );
            }
            let today_speaks = refused.is_none();
            if today_speaks != mine_speaks {
                diffs.push(Diff {
                    question: format!("may_speak:{channel}:{member}"),
                    resolver: mine_speaks.to_string(),
                    today: today_speaks.to_string(),
                    known: if malformed {
                        Some(MALFORMED_SPEAKER)
                    } else if gone {
                        Some(GONE_SPEAKER)
                    } else {
                        None
                    },
                });
            }
        }
    }
    diffs
}

/// The purpose pools at `at`: the resolver's per-front pool against `fronts::purpose_members` (or,
/// for an unconfigured account, the live `front_interval` rows `api_data::current_front` returns —
/// the source `activity::fronting`/`fronting_at` fall back to).
fn differences_purposes(w: &World, viewer: &str, at: i64, world_now: i64) -> Vec<Diff> {
    let loaded = chorus_server::access::identity::load(&w.c, viewer, at).unwrap();
    let moment = Moment { at, presence: &loaded.presence, reader: None };
    let counted = identity::resolve(&loaded.config, &moment).counted.value().clone();
    let mut diffs = Vec::new();
    for channel in loaded.chats.keys() {
        let front = fronts::channel_front(&w.c, viewer, channel).unwrap();
        let Some(pool) = counted.present.get(&front) else { continue };
        for purpose in ["mentions", "reading", "chat_alerts"] {
            let mine: Vec<String> = pool[purpose].iter().map(|e| e.member.clone()).collect();
            let today = match fronts::purpose_members(&w.c, viewer, channel, purpose, at).unwrap() {
                Some(members) => members,
                // An unconfigured account at the current moment: the live `front_interval` rows.
                // At a past time the legacy fallback is not reachable through a public function, so
                // the comparison stops there rather than inventing an answer (see the header).
                None if at < world_now => continue,
                None => legacy_pool(w, viewer, at, world_now),
            };
            if today != mine {
                diffs.push(Diff {
                    question: format!("purpose:{purpose}:{channel}"),
                    resolver: joined(&mine),
                    today: joined(&today),
                    // No purpose difference is known: the pools are the switch's own input.
                    known: None,
                });
            }
        }
    }
    diffs
}

/// The legacy front's `front`/`co-conscious` members now, from `api_data::current_front` (the rows
/// today's legacy fallback reads). Only the current moment is available there.
fn legacy_pool(w: &World, viewer: &str, _at: i64, _world_now: i64) -> Vec<String> {
    let view = chorus_server::api_data::current_front(&w.c, &Principal::owner(viewer)).unwrap();
    view["front"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["subject_type"] == "member" && matches!(e["level"].as_str(), Some("front" | "cocon")))
        .filter_map(|e| e["subject_id"].as_str().map(str::to_string))
        .collect()
}

/// The newest op's time: the world's "now".
fn now(w: &World) -> i64 {
    w.c.query_row("SELECT max(coalesce(occurred_at, device_at)) FROM op", [], |r| r.get::<_, Option<i64>>(0))
        .unwrap()
        .unwrap_or(0)
}

/// The default speaker, from stage 3's pools alone: the channel's selected front, its authorship
/// pool (primary first, else the first entry; today's `front` layer first for a legacy front, §2's
/// `default_author` rule), with a person account's own member first (§2: "person's self member").
/// Entries are taken as recorded, archived or not — that is exactly what today reads.
fn resolver_speaker(cfg: &Config, counted: &Counted, front: &str) -> Option<String> {
    // A person account speaks as its own member whatever fronts (§2, D-003).
    if let Some(me) = cfg.members.values().find(|m| m.is_self && !m.archived && !m.deleted) {
        return Some(me.id.clone());
    }
    let pool = counted.present.get(front)?.get("authorship")?;
    let primary = pool.iter().find(|e| e.primary);
    if let Some(entry) = primary {
        return Some(entry.member.clone());
    }
    if counted.authorship_layers_unset.contains(front) {
        // Today's legacy rule prefers a member on the `front` layer (§2's `default_author`).
        if let Some(entry) = pool.iter().find(|e| e.layers.iter().any(|l| l == "front")) {
            return Some(entry.member.clone());
        }
    }
    pool.first().map(|e| e.member.clone())
}

/// Today's default author, through the send path (the public door to `messages::default_author`).
fn today_speaker(w: &World, viewer: &str, channel: &str, at: i64) -> Option<String> {
    let input = messages::MessageIn { text: "who speaks?".into(), ..Default::default() };
    match messages::send(&w.c, &Principal::owner(viewer), channel, &input, at) {
        Ok(Some(accepted)) => accepted
            .op
            .payload
            .get("authors")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            .map(str::to_string),
        Ok(None) => None,
        Err(e) => {
            assert!(e.to_string().contains("nobody is fronting"), "send failed for another reason: {e}");
            None
        }
    }
}

fn differences_speaker(w: &World, viewer: &str, channel: &str, now: i64) -> Vec<Diff> {
    let loaded = chorus_server::access::identity::load(&w.c, viewer, now).unwrap();
    let moment = Moment { at: now, presence: &loaded.presence, reader: None };
    let counted = identity::resolve(&loaded.config, &moment).counted.value().clone();
    let front = fronts::channel_front(&w.c, viewer, channel).unwrap();
    let mine = resolver_speaker(&loaded.config, &counted, &front);
    let today = today_speaker(w, viewer, channel, now);
    if mine != today {
        let alive = loaded.config.members.values().filter(|m| !m.archived && !m.deleted).count();
        // Today answered from `default_author`'s last resort (its own members), with nothing in
        // front; or both answered and the front keeps D-080's unconfigured layers, which is the
        // front-layer-versus-pool rule. Anything else is a new difference.
        let known = match (&mine, &today) {
            (None, Some(_)) if alive == 1 => Some(LONE_MEMBER),
            (Some(m), _) if loaded.config.members.get(m).is_some_and(|m| m.is_self) => Some(PERSON_SELF),
            (Some(m), _) if loaded.config.members.get(m).is_some_and(|m| m.deleted) => Some(DELETED_FRONTER),
            _ => None,
        };
        return vec![Diff {
            question: format!("speaker:{channel}"),
            resolver: mine.unwrap_or_else(|| "nobody".into()),
            today: today.unwrap_or_else(|| "nobody".into()),
            known,
        }];
    }
    Vec::new()
}

// ─── known differences (pinned, never fixed here) ────────────────────────────

/// Run every comparison and say, per question, which known difference it is (or that it is new).
fn classify(diffs: &[Diff]) -> Vec<String> {
    diffs
        .iter()
        .map(|d| match d.known {
            Some(rule) => format!("{} = {} (resolver) vs {} (today): {rule}", d.question, d.resolver, d.today),
            None => format!("NEW DIFFERENCE {} = {} (resolver) vs {} (today)", d.question, d.resolver, d.today),
        })
        .collect()
}

fn assert_only_known(w: &World, viewer: &str, diffs: &[Diff]) {
    let unknown: Vec<Diff> = diffs.iter().filter(|d| d.known.is_none()).cloned().collect();
    assert!(
        unknown.is_empty(),
        "{viewer}: {} disagreement(s) with no known rule:\n{}",
        unknown.len(),
        unknown
            .iter()
            .map(|d| format!("  {} = {} (resolver) vs {} (today)", d.question, d.resolver, d.today))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let _ = w;
}

// ─── hand-built worlds: one per "must not change" clause ─────────────────────

/// D-098 and D-110 in a `dm` space: a chat kept to a subsystem is kept to everyone inside it, to
/// any depth, and speaks only as them; the peer's side is kept to its own members.
#[test]
fn d098_and_d110_recursion_through_a_subsystem_agree() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let (garden, garden_group) = w.subsystem_named(&a, "Garden");
    let (moss, moss_group) = w.subsystem_named(&a, "Moss");
    let fern = w.member(&a, "Fern");
    w.group_member(&a, &garden_group, &moss);
    w.group_member(&a, &moss_group, &fern);
    let chat = w.private_channel(&a, &space, "Garden", &[&garden]);
    let robin = w.member(&b, "Robin");
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": moss, "level": "front"}]));
    w.legacy_switch(&b, json!([{"subject_type": "member", "subject_id": robin, "level": "front"}]));
    let now = w.at();

    let diffs = differences_now(&w, &a, now);
    assert_only_known(&w, &a, &diffs);
    assert!(diffs.is_empty(), "D-110 through two levels must agree today: {diffs:?}");
    // The pool itself, both sides, so a pass cannot hide an empty comparison.
    let Kept::Members(kept) = chorus_server::access::identity::kept(&w.c, &a, &chat, chorus_server::now_ms()).unwrap()
    else {
        panic!("expected a kept chat")
    };
    assert_eq!(kept.as_slice(), [garden, moss, fern]);
}

/// D-155: `member_ids` limits only in `dm` spaces; an internal-space D-097 chat is soft and a shared
/// space's list has no effect at all — the visibility answer must agree in each.
#[test]
fn d155_spaces_agree() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let kai = w.member(&a, "Kai");
    let home = internal(&mut w, &a);
    let soft = w.channel(&a, &home, "member_dm", "Kai", json!({"member_ids": [kai]}));
    let shared = w.space(&a, "shared", "Shared");
    w.join(&a, &shared, &b);
    let open = w.channel(&a, &shared, "text", "general", json!({"member_ids": [kai]}));
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]));
    let now = w.at();

    let diffs = differences_now(&w, &a, now);
    assert!(diffs.is_empty(), "{diffs:?}");
    // The shared space ignores the list today, so an empty front still sees it.
    let principal = Principal::owner(&a);
    let mut view = CurrentView::new(&w.c, &principal).unwrap();
    assert!(view.channel_visible(&open).unwrap());
    w.op(&a, "front.switch", &format!("account:{a}"), &a, json!({"entries": []}));
    let now = w.at();
    let diffs = differences_now(&w, &a, now);
    assert!(diffs.is_empty(), "{diffs:?}");
    let _ = soft;
}

/// Active members only: an archived or deleted part is not inside a subsystem, for both sides.
#[test]
fn inactive_parts_agree() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let (garden, garden_group) = w.subsystem_named(&a, "Garden");
    let archived = w.member(&a, "Archived");
    let deleted = w.member(&a, "Deleted");
    let live = w.member(&a, "Live");
    for m in [&archived, &deleted, &live] {
        w.group_member(&a, &garden_group, m);
    }
    w.archive(&a, &archived);
    w.delete(&a, &deleted);
    let chat = w.private_channel(&a, &space, "Garden", &[&garden]);
    let now = w.at();

    let diffs = differences_now(&w, &a, now);
    assert!(diffs.is_empty(), "{diffs:?}");
    let Kept::Members(kept) = chorus_server::access::identity::kept(&w.c, &a, &chat, chorus_server::now_ms()).unwrap()
    else {
        panic!("expected a kept chat")
    };
    assert_eq!(kept.as_slice(), [garden, live]);
}

/// Malformed stored membership: today's `kept_to` fails open, the resolver fails closed. This is the
/// known difference, pinned with both answers (DIFFERENCE 1).
#[test]
fn malformed_membership_is_the_known_difference() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    // An unlisted member: the old code's empty kept list let anyone speak (Astra 1); the switched
    // site must refuse them too.
    let rin = w.member(&a, "Rin");
    // An object whose value is a member id: `json_each` walks the values, so today keeps the chat
    // to Kai; the resolver cannot read the shape and hides the chat.
    w.c.execute(
        "UPDATE channel SET member_ids = ?2 WHERE id = ?1",
        rusqlite::params![general, json!({"x": kai}).to_string()],
    )
    .unwrap();
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]));
    let now = w.at();

    let diffs = differences_now(&w, &a, now);
    // DIFFERENCE 1, closed by the switch: `kept_answer` and `private_chat` now answer from stage 4, so
    // the malformed chat is kept to nobody (UI11b) and every speaker is refused.
    assert_eq!(
        chorus_server::access::identity::kept(&w.c, &a, &general, chorus_server::now_ms()).unwrap(),
        Kept::Closed
    );
    let op = send_op(&space, &general, &kai, now);
    let why = crate::common::identity::chat_rules(&w.c, &a, &op);
    assert_eq!(why.as_deref(), Some(KEPT), "UI11b: the switched site refuses the listed speaker");
    let op = send_op(&space, &general, &rin, now);
    let why = crate::common::identity::chat_rules(&w.c, &a, &op);
    assert_eq!(why.as_deref(), Some(KEPT), "UI11b/Astra 1: an unlisted speaker is refused too");
    assert!(diffs.is_empty(), "the switch closed the difference: {diffs:?}");
    assert_only_known(&w, &a, &diffs);
    let loaded = chorus_server::access::identity::load(&w.c, &a, now).unwrap();
    let moment = Moment { at: now, presence: &loaded.presence, reader: None };
    let counted = identity::resolve(&loaded.config, &moment).counted.value().clone();
    let mine = access::chat(&loaded.config, &counted, &loaded.chats, &general, None);
    assert!(!mine.visible && mine.kept.is_empty() && mine.speakers.is_empty());
    let _ = space;
}

/// Archived and deleted channels: today's `perms::kept_to` / `private_chat` and the read view do not
/// refuse on the channel's own flags, while the resolver hides the chat and refuses every speaker
/// (IAN1 Q5, the narrower answer). DIFFERENCE 2, with both answers.
#[test]
fn an_archived_or_deleted_channel_is_the_known_difference() {
    for archived in [true, false] {
        let mut w = World::new();
        let a = w.account("system", "a");
        let b = w.account("person", "b");
        let (space, _general) = dm(&mut w, &a, &b);
        let kai = w.member(&a, "Kai");
        let rin = w.member(&a, "Rin");
        let scope = format!("space:{space}");
        let chat = w.private_channel(&a, &space, "Kept", &[kai.as_str()]);
        if archived {
            w.op(&a, "channel.archive", &scope, &chat, json!({}));
        } else {
            w.op(&a, "channel.delete", &scope, &chat, json!({}));
        }
        w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]));
        let now = w.at();

        let diffs = differences_now(&w, &a, now);
        // DIFFERENCE 2, closed by the switch: an archived or deleted chat is kept to nobody and
        // refuses its speakers, as the resolver says.
        assert_eq!(
            chorus_server::access::identity::kept(&w.c, &a, &chat, chorus_server::now_ms()).unwrap(),
            Kept::Closed
        );
        // D-271: read-only for everyone, with the reason
        let reason = if archived { "This channel was archived" } else { "This channel was deleted" };
        let op = send_op(&space, &chat, &kai, now);
        let why = crate::common::identity::chat_rules(&w.c, &a, &op);
        assert_eq!(why.as_deref(), Some(reason), "archived={archived}: the switched site refuses the listed speaker");
        let op = send_op(&space, &chat, &rin, now);
        let why = crate::common::identity::chat_rules(&w.c, &a, &op);
        assert_eq!(why.as_deref(), Some(reason), "archived={archived}: Astra 1, an unlisted speaker is refused too");
        assert!(diffs.is_empty(), "archived={archived}: the switch closed the difference: {diffs:?}");
        // The resolver: the chat is hidden, so nothing speaks into it.
        let loaded = chorus_server::access::identity::load(&w.c, &a, now).unwrap();
        let moment = Moment { at: now, presence: &loaded.presence, reader: None };
        let counted = identity::resolve(&loaded.config, &moment).counted.value().clone();
        let mine = access::chat(&loaded.config, &counted, &loaded.chats, &chat, None);
        assert!(!mine.visible && mine.speakers.is_empty(), "archived={archived}: {mine:?}");
        assert_only_known(&w, &a, &diffs);
    }
}

/// A person account with someone fronting: the resolver and the REST default both speak as the
/// person's own member (D-003 "always the speaker"; DIFFERENCE 4, closed by I3f r2: the REST default
/// is core's `default_speaker` rule).
#[test]
fn a_person_account_speaks_as_its_own_member_over_the_fronting_one() {
    let mut w = World::new();
    let b = w.account("person", "b");
    let at = w.at();
    chorus_server::auth::ensure_self_member(&w.c, &b, "Robin", at).unwrap();
    let robin =
        w.c.query_row("SELECT id FROM member WHERE account_id = ?1 AND is_self", [&b], |r| r.get::<_, String>(0))
            .unwrap();
    let rin = w.member(&b, "Rin");
    let home = internal(&mut w, &b);
    let room = w.channel(&b, &home, "text", "own", json!({}));
    w.legacy_switch(&b, json!([{"subject_type": "member", "subject_id": rin, "level": "front"}]));
    let now = w.at();

    let diffs = differences_speaker(&w, &b, &room, now);
    assert!(diffs.is_empty(), "{diffs:?}");
    assert_eq!(today_speaker(&w, &b, &room, now).as_deref(), Some(robin.as_str()), "the person's own member");
    let _ = rin;
}

/// Nothing fronts and the account has one live member: today's `default_author` falls back to it,
/// while stage 3's authorship pool is empty (DIFFERENCE 3, with both answers).
#[test]
fn a_lone_member_speaks_today_but_not_from_stage_3() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let solo = w.member(&a, "Solo");
    let home = internal(&mut w, &a);
    let room = w.channel(&a, &home, "text", "own", json!({}));
    let now = w.at();

    let diffs = differences_speaker(&w, &a, &room, now);
    // DIFFERENCE 3: both answers.
    assert_eq!(diffs.len(), 1, "{diffs:?}");
    assert_eq!(diffs[0].known, Some(LONE_MEMBER));
    assert_eq!(diffs[0].resolver, "nobody");
    assert_eq!(diffs[0].today, solo);
}

/// D-085 legacy defaults: an account with no named fronts keeps the `front`/`co-conscious` pools for
/// every purpose, and its default speaker is the primary `front` member.
#[test]
fn legacy_defaults_agree() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let rin = w.member(&a, "Rin");
    w.legacy_switch(
        &a,
        json!([
            {"subject_type": "member", "subject_id": kai, "level": "front", "is_primary": true},
            {"subject_type": "member", "subject_id": june, "level": "cocon"},
            {"subject_type": "member", "subject_id": rin, "level": "present"}
        ]),
    );
    let now = w.at();

    let diffs = differences_purposes(&w, &a, now, now);
    assert!(diffs.is_empty(), "{diffs:?}");
    let pool = fronts::purpose_members(&w.c, &a, &space_channel(&w, &space), "mentions", now).unwrap();
    assert!(pool.is_none(), "an unconfigured account has no named-front pool");
    // The speaker: the primary `front` member, both sides.
    let home = internal(&mut w, &a);
    let room = w.channel(&a, &home, "text", "own", json!({}));
    let now = w.at();
    assert_eq!(differences_speaker(&w, &a, &room, now), Vec::new());
}

fn space_channel(w: &World, space: &str) -> String {
    w.c.query_row("SELECT id FROM channel WHERE space_id = ?1 LIMIT 1", [space], |r| r.get(0)).unwrap()
}

/// An explicit empty authorship pool selects nobody today, and the resolver agrees.
#[test]
fn an_explicit_empty_authorship_pool_selects_nobody() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let home = internal(&mut w, &a);
    let room = w.channel(&a, &home, "text", "own", json!({}));
    w.define(&a, &a, json!({"name": "Body", "authorship_layers": []}));
    w.named_switch(&a, &a, json!([{"subject_type": "member", "subject_id": kai, "layer_id": "front"}]));
    let now = w.at();

    let diffs = differences_speaker(&w, &a, &room, now);
    assert!(diffs.is_empty(), "{diffs:?}");
    assert_eq!(today_speaker(&w, &a, &room, now), None, "nobody speaks into an empty pool");
}

/// A configured front: the authorship pool follows the chosen layers, and `default_author` picks the
/// primary else the first — both sides agree.
#[test]
fn configured_authorship_layers_agree() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let home = internal(&mut w, &a);
    let room = w.channel(&a, &home, "text", "own", json!({}));
    w.define(&a, &a, json!({"name": "Body", "authorship_layers": ["quiet"], "purpose_layers": {"mentions": []}}));
    w.layer(&a, "quiet", "Quiet", 2);
    w.named_switch(
        &a,
        &a,
        json!([
            {"subject_type": "member", "subject_id": kai, "layer_id": "front"},
            {"subject_type": "member", "subject_id": june, "layer_id": "quiet"}
        ]),
    );
    let now = w.at();
    assert_eq!(differences_speaker(&w, &a, &room, now), Vec::new());
    assert_eq!(today_speaker(&w, &a, &room, now), Some(june.clone()), "the `quiet` pool's only member");
    let diffs = differences_purposes(&w, &a, now, now);
    assert!(diffs.is_empty(), "{diffs:?}");
    assert!(fronts::purpose_members(&w.c, &a, &room, "mentions", now).unwrap().unwrap().is_empty());
}

/// A person account speaks as its own member, with nobody fronting.
#[test]
fn a_person_account_speaks_as_its_member() {
    let mut w = World::new();
    let b = w.account("person", "b");
    let at = w.at();
    chorus_server::auth::ensure_self_member(&w.c, &b, "Robin", at).unwrap();
    let me =
        w.c.query_row("SELECT id FROM member WHERE account_id = ?1 AND is_self", [&b], |r| r.get::<_, String>(0))
            .unwrap();
    let home = internal(&mut w, &b);
    let room = w.channel(&b, &home, "text", "own", json!({}));
    let now = w.at();

    let diffs = differences_speaker(&w, &b, &room, now);
    assert!(diffs.is_empty(), "{diffs:?}");
    assert_eq!(today_speaker(&w, &b, &room, now), Some(me));
}

/// Never Read as: a D-098 chat stays hidden while its kept member is absent, even for a reader set
/// to that member; and D-097's internal chat does open for "read as". Search takes no reader, so the
/// comparison is the no-reader answer on both sides.
#[test]
fn never_by_read_as_for_a_dm_chat() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, _general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let chat = w.private_channel(&a, &space, "Kai", &[kai.as_str()]);
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": june, "level": "front"}]));
    let now = w.at();

    let diffs = differences_now(&w, &a, now);
    assert!(diffs.is_empty(), "{diffs:?}");
    let loaded = chorus_server::access::identity::load(&w.c, &a, now).unwrap();
    let moment = Moment { at: now, presence: &loaded.presence, reader: Some(&kai) };
    let counted = identity::resolve(&loaded.config, &moment).counted.value().clone();
    assert!(!access::chat(&loaded.config, &counted, &loaded.chats, &chat, Some(&kai)).visible);
}

// ─── a seeded random world ───────────────────────────────────────────────────

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    fn pick<T: Clone>(&mut self, v: &[T]) -> Option<T> {
        if v.is_empty() { None } else { Some(v[self.below(v.len() as u64) as usize].clone()) }
    }
}

/// One generated world: accounts, members, nested subsystems, prefs, spaces and channels, switches.
struct Generated {
    w: World,
    owners: Vec<String>,
    rooms: BTreeMap<String, String>,
}

fn generate(seed: u64) -> Generated {
    let mut rng = Rng(seed | 1);
    let mut w = World::new();
    let mut owners = Vec::new();
    let mut rooms = BTreeMap::new();
    let count = 1 + rng.below(2);
    for n in 0..count {
        let person = rng.chance(30);
        let a = w.account(if person { "person" } else { "system" }, &format!("a{n}"));
        let mut members = Vec::new();
        for m in 0..(1 + rng.below(5)) {
            members.push(w.member(&a, &format!("M{m}")));
        }
        // Nested subsystems up to four deep, sometimes an ordinary group.
        let mut previous: Option<String> = None;
        for depth in 0..(1 + rng.below(4)) {
            let (sub, group) = w.subsystem_named(&a, &format!("S{depth}"));
            if rng.chance(20) {
                let plain = w.group(&a, "Plain", "group");
                let _ = plain;
                w.subsystem(&a, &sub, &group);
            }
            if let Some(parent) = &previous {
                w.group_member(&a, parent, &sub);
            }
            for _ in 0..rng.below(3) {
                if let Some(m) = rng.pick(&members) {
                    w.group_member(&a, &group, &m);
                }
            }
            previous = Some(group);
        }
        if rng.chance(15) {
            w.pref(&a, "member_subsystem:unused", Value::Null);
        }
        // Archived and deleted members.
        if person {
            // The server refuses to archive a person's self member; give the account one.
            let at = w.at();
            chorus_server::auth::ensure_self_member(&w.c, &a, "Self", at).unwrap();
        } else {
            for m in &members {
                if rng.chance(12) {
                    w.archive(&a, m);
                } else if rng.chance(6) {
                    w.delete(&a, m);
                }
            }
        }
        // A legacy or a configured front, with a switch.
        if rng.chance(50) {
            if let Some(m) = rng.pick(&members) {
                let primary = rng.chance(40);
                w.legacy_switch(
                    &a,
                    json!([{"subject_type": "member", "subject_id": m, "level": "front", "is_primary": primary}]),
                );
            }
        } else {
            w.define(&a, &a, json!({"name": "Body"}));
            if rng.chance(30) {
                w.define(&a, &a, json!({"authorship_layers": []}));
            }
            w.layer(&a, "quiet", "Quiet", 2);
            let entries: Vec<Value> = members
                .iter()
                .take(1 + rng.below(3) as usize)
                .map(|m| {
                    json!({"subject_type": "member", "subject_id": m,
                           "layer_id": if rng.chance(50) { "front" } else { "quiet" }})
                })
                .collect();
            let entries = if rng.chance(25) { json!([]) } else { json!(entries) };
            w.named_switch(&a, &a, entries);
        }
        // A DM with another account, a shared space, and the internal rooms.
        let b = w.account("person", &format!("b{n}"));
        let (space, general) = dm(&mut w, &a, &b);
        let shared = w.space(&a, "shared", "Shared");
        w.join(&a, &shared, &b);
        let shared_general = w.channel(&a, &shared, "text", "general", json!({}));
        let home = internal(&mut w, &a);
        let room = w.channel(&a, &home, "text", "own", json!({}));
        rooms.insert(a.clone(), room);
        // Private chats kept to a member, a subsystem or nobody.
        let mut listed: Vec<String> = Vec::new();
        if let Some(m) = rng.pick(&members) {
            listed.push(m);
        }
        if rng.chance(40)
            && let Some(m) = rng.pick(&members)
        {
            listed.push(m);
        }
        w.private_channel(&a, &space, "Kept", &listed.iter().map(String::as_str).collect::<Vec<_>>());
        w.private_channel(&a, &shared, "KeptShared", &listed.iter().map(String::as_str).collect::<Vec<_>>());
        // A malformed stored list, sometimes.
        if rng.chance(15) {
            let bad = w.private_channel(&a, &space, "Bad", &[]);
            w.c.execute("UPDATE channel SET member_ids = ?2 WHERE id = ?1", rusqlite::params![bad, r#"{"a": 1}"#])
                .unwrap();
        }
        // A deleted channel and a thread.
        if rng.chance(20) {
            let gone = w.channel(&a, &space, "text", "Gone", json!({}));
            w.op(&a, "channel.delete", &format!("space:{space}"), &gone, json!({}));
        }
        let message = w.say(&a, &space, &general, &[], "hello");
        w.channel(&a, &space, "thread", "Thread", json!({"parent_message_id": message}));
        let _ = shared_general;
        owners.push(a);
    }
    Generated { w, owners, rooms }
}

/// Two hundred seeded worlds; each account is compared now and at a time before its last switch.
#[test]
fn seeded_worlds_agree_difference_for_difference() {
    let mut seen: BTreeMap<&'static str, usize> = BTreeMap::new();
    let record = |diffs: &[Diff], seen: &mut BTreeMap<&'static str, usize>| {
        for d in diffs {
            if let Some(rule) = d.known {
                *seen.entry(rule).or_default() += 1;
            }
        }
    };
    for seed in 1..=200u64 {
        let Generated { w, owners, rooms } = generate(seed);
        let now = now(&w);
        for owner in &owners {
            let diffs = differences_now(&w, owner, now);
            let unknown: Vec<&Diff> = diffs.iter().filter(|d| d.known.is_none()).collect();
            assert!(unknown.is_empty(), "seed {seed}: {owner}: new difference(s):\n{}", classify(&diffs).join("\n"));
            record(&diffs, &mut seen);
            let diffs = differences_purposes(&w, owner, now, now);
            let unknown: Vec<&Diff> = diffs.iter().filter(|d| d.known.is_none()).collect();
            assert!(
                unknown.is_empty(),
                "seed {seed}: {owner}: purpose difference(s):\n{}",
                classify(&diffs).join("\n")
            );
            record(&diffs, &mut seen);
            if let Some(room) = rooms.get(owner) {
                let diffs = differences_speaker(&w, owner, room, now);
                let unknown: Vec<&Diff> = diffs.iter().filter(|d| d.known.is_none()).collect();
                assert!(
                    unknown.is_empty(),
                    "seed {seed}: {owner}: speaker difference(s):\n{}",
                    classify(&diffs).join("\n")
                );
                record(&diffs, &mut seen);
            }
        }
        // A time before the newest op: the pools answer by replaying.
        let earlier = now - 60_000;
        if earlier > 0 {
            for owner in &owners {
                let diffs = differences_purposes(&w, owner, earlier, now);
                let unknown: Vec<&Diff> = diffs.iter().filter(|d| d.known.is_none()).collect();
                assert!(
                    unknown.is_empty(),
                    "seed {seed}: {owner}: purpose difference(s) at {earlier}:\n{}",
                    classify(&diffs).join("\n")
                );
                record(&diffs, &mut seen);
            }
        }
    }
    for (rule, count) in &seen {
        eprintln!("known difference seen {count} time(s): {rule}");
    }
    // After Batch 1 Site 2 the malformed and gone-channel categories are switched to the resolver
    // and no longer differ, so the sweep no longer sees them; the remaining known differences (the
    // speaker ones, until Site 3) are still counted above and any new one fails the sweep. This
    // guard used to assert the malformed category appeared; it is removed rather than inverted,
    // because "no difference" is now the correct result for that question.
}

#[test]
fn the_generated_worlds_cover_the_shapes() {
    // A guard on the generator: the clauses the brief asks for must actually appear.
    let mut saw = BTreeSet::new();
    for seed in 1..=200u64 {
        let Generated { w, .. } = generate(seed);
        if w.c
            .query_row("SELECT EXISTS(SELECT 1 FROM pref WHERE key LIKE 'member_subsystem:%')", [], |r| {
                r.get::<_, bool>(0)
            })
            .unwrap()
        {
            saw.insert("pref");
        }
        if w.c
            .query_row("SELECT EXISTS(SELECT 1 FROM member GROUP BY account_id HAVING count(*) > 1)", [], |r| {
                r.get::<_, bool>(0)
            })
            .unwrap_or(false)
        {
            saw.insert("several members");
        }
        if w.c
            .query_row("SELECT EXISTS(SELECT 1 FROM channel WHERE member_ids = '{\"a\": 1}')", [], |r| {
                r.get::<_, bool>(0)
            })
            .unwrap()
        {
            saw.insert("malformed list");
        }
        if w.c
            .query_row("SELECT EXISTS(SELECT 1 FROM channel WHERE deleted_at IS NOT NULL)", [], |r| r.get::<_, bool>(0))
            .unwrap()
        {
            saw.insert("deleted channel");
        }
        if w.c
            .query_row("SELECT EXISTS(SELECT 1 FROM member_group WHERE kind = 'subsystem')", [], |r| {
                r.get::<_, bool>(0)
            })
            .unwrap()
        {
            saw.insert("subsystem");
        }
        if w.c
            .query_row("SELECT EXISTS(SELECT 1 FROM member WHERE archived_at IS NOT NULL)", [], |r| r.get::<_, bool>(0))
            .unwrap()
        {
            saw.insert("archived member");
        }
        if w.c.query_row("SELECT EXISTS(SELECT 1 FROM front_system_cache)", [], |r| r.get::<_, bool>(0)).unwrap() {
            saw.insert("configured front");
        }
        if w.c.query_row("SELECT EXISTS(SELECT 1 FROM front_interval)", [], |r| r.get::<_, bool>(0)).unwrap() {
            saw.insert("legacy front");
        }
        if w.c
            .query_row("SELECT EXISTS(SELECT 1 FROM account WHERE kind = 'person')", [], |r| r.get::<_, bool>(0))
            .unwrap()
        {
            saw.insert("person account");
        }
        if w.c
            .query_row("SELECT EXISTS(SELECT 1 FROM channel WHERE kind = 'thread')", [], |r| r.get::<_, bool>(0))
            .unwrap()
        {
            saw.insert("thread");
        }
    }
    for shape in [
        "pref",
        "several members",
        "malformed list",
        "deleted channel",
        "subsystem",
        "archived member",
        "configured front",
        "legacy front",
        "person account",
        "thread",
    ] {
        assert!(saw.contains(shape), "the generator never produced {shape}");
    }
}
