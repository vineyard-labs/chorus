//! ACCESS-core-cap / D-442: the device-side stage-4 resolver counts thread levels exactly as the
//! server's ancestry walk does. Root channel = depth 0; a thread at depth 32 is answered as its root
//! allows; a chain one level deeper answers `too_deep` (stage 4's hidden answer), both in `chat`
//! (no composer) and in `server_chat_policy`/`may_speak`. The same files' JSON fixtures live in
//! `fixtures/identity/access/depth.json`; the 5,000-level chain is too large for JSON and lives
//! here.

use std::collections::BTreeMap;

use chorus_core::front_projection::Current;
use chorus_core::front_system::System;
use chorus_core::identity::access::{self, ChannelKind, Chat, ChatPolicy, Kept, SpaceKind, Speakers};
use chorus_core::identity::{self, Config, Moment, Reason};
use serde_json::json;

fn config() -> Config {
    serde_json::from_value(json!({
        "account_id": "acct",
        "members": { "moss": { "id": "moss" } },
        "prefs": { "chat_exclude": {} }
    }))
    .expect("a minimal config")
}

/// A chain of `levels` nested threads under one shared-space root channel. `t1` is the deepest
/// thread (depth `levels`), `t<levels>` is the top thread, and `r` is the root channel.
fn chain(levels: usize) -> BTreeMap<String, Chat> {
    let mut chats = BTreeMap::new();
    chats.insert(
        "r".to_string(),
        Chat { id: "r".to_string(), kind: ChannelKind::Text, space: SpaceKind::Shared, ..Default::default() },
    );
    for i in 1..=levels {
        let parent = if i == levels { "r".to_string() } else { format!("t{}", i + 1) };
        chats.insert(
            format!("t{i}"),
            Chat {
                id: format!("t{i}"),
                kind: ChannelKind::Thread,
                space: SpaceKind::Shared,
                thread_parent_channel: Some(parent),
                ..Default::default()
            },
        );
    }
    chats
}

/// A config whose `chat_exclude:` rows are `(channel, member)` pairs; the members are ours.
fn config_excluding(pairs: &[(&str, &str)]) -> Config {
    let mut exclude = serde_json::Map::new();
    for (channel, member) in pairs {
        exclude.insert((*channel).to_string(), json!([member]));
    }
    serde_json::from_value(json!({
        "account_id": "acct",
        "members": { "moss": { "id": "moss" }, "fern": { "id": "fern" } },
        "prefs": { "chat_exclude": exclude }
    }))
    .expect("a config with exclusions")
}

fn resolved(cfg: &Config) -> identity::Resolution {
    let system = System::default();
    let presence = Current { system: system.clone(), resolved: system.resolve() };
    let moment = Moment { at: 100, presence: &presence, reader: None };
    let resolution = identity::resolve(cfg, &moment);
    assert!(resolution.counted.is_settled(), "stage 3 must settle at once");
    resolution
}

fn thread_parents(why: &[Reason]) -> usize {
    why.iter().filter(|r| matches!(r, Reason::Default { rule: "thread_parent" })).count()
}

#[test]
fn a_chain_at_the_cap_is_answered_as_its_root_allows() {
    let cfg = config();
    let resolution = resolved(&cfg);
    let counted = resolution.counted.value();
    let chats = chain(access::MAX_THREAD_DEPTH);

    let answer = access::chat(&cfg, counted, &chats, "t1", None);
    assert!(answer.visible, "depth 32 is visible: {:?}", answer.why);
    assert_eq!(thread_parents(&answer.why), access::MAX_THREAD_DEPTH, "one hop per thread level: {:?}", answer.why);
    assert_eq!(answer.why.last(), Some(&Reason::Default { rule: "shared_space" }), "{:?}", answer.why);
    assert!(answer.kept.is_empty() && answer.speakers.is_empty());
    assert!(access::may_speak(&cfg, counted, &chats, "t1", "moss"), "depth 32 keeps the composer");
    assert_eq!(
        access::server_chat_policy(&cfg, counted, &chats, "t1"),
        ChatPolicy { kept: Kept::Open, speakers: Speakers::Open }
    );
}

#[test]
fn a_chain_past_the_cap_is_closed_for_too_deep() {
    let cfg = config();
    let resolution = resolved(&cfg);
    let counted = resolution.counted.value();
    let chats = chain(access::MAX_THREAD_DEPTH + 1);

    let answer = access::chat(&cfg, counted, &chats, "t1", None);
    assert!(!answer.visible, "depth 33 fails closed: {:?}", answer.why);
    assert!(answer.kept.is_empty() && answer.speakers.is_empty());
    assert_eq!(answer.why, vec![Reason::Default { rule: "too_deep" }]);
    assert!(!access::may_speak(&cfg, counted, &chats, "t1", "moss"), "no composer past the cap");
    assert_eq!(
        access::server_chat_policy(&cfg, counted, &chats, "t1"),
        ChatPolicy { kept: Kept::Closed, speakers: Speakers::Closed }
    );
}

/// The server checks cycles before the cap, so a cycle at depth 32 is a cycle (`ClosedCycle`) and a
/// cycle that only completes past depth 32 is `too_deep`; core must answer in that order too.
#[test]
fn a_cycle_inside_the_cap_is_still_a_closed_cycle() {
    let cfg = config();
    let resolution = resolved(&cfg);
    let counted = resolution.counted.value();

    let mut inside = chain(access::MAX_THREAD_DEPTH);
    inside.get_mut(&format!("t{}", access::MAX_THREAD_DEPTH)).unwrap().thread_parent_channel = Some("t1".into());
    let answer = access::chat(&cfg, counted, &inside, "t1", None);
    assert!(!answer.visible);
    assert_eq!(thread_parents(&answer.why), access::MAX_THREAD_DEPTH);
    assert!(matches!(answer.why.last(), Some(Reason::ClosedCycle { .. })), "{:?}", answer.why);

    let mut beyond = chain(access::MAX_THREAD_DEPTH + 1);
    beyond.get_mut(&format!("t{}", access::MAX_THREAD_DEPTH + 1)).unwrap().thread_parent_channel = Some("t1".into());
    let answer = access::chat(&cfg, counted, &beyond, "t1", None);
    assert_eq!(answer.why, vec![Reason::Default { rule: "too_deep" }], "the cap comes before a longer cycle");
}

/// §5.7 reads `chat_exclude:` from the channel and every thread parent up to the root channel; the
/// walk stops where the depth cap stops (D-442), so a row further up never widens the answer of a
/// chain the resolver already refuses. A depth-32 chain still reads its root channel's row.
#[test]
fn exclusions_walk_at_most_the_cap_of_parents() {
    let resolution = resolved(&config());
    let counted = resolution.counted.value();

    let at_cap = chain(access::MAX_THREAD_DEPTH);
    let cfg = config_excluding(&[("r", "fern")]);
    assert_eq!(access::exclusions(&cfg, counted, &at_cap, "t1"), vec!["fern".to_string()]);

    // t1 -> t2 (hop 1) ... -> t33 (hop 32); the root `r` is hop 40 and `t34` is hop 33.
    let beyond = chain(access::MAX_THREAD_DEPTH + 8);
    let cfg = config_excluding(&[("t33", "moss"), ("t34", "fern"), ("r", "fern")]);
    assert_eq!(
        access::exclusions(&cfg, counted, &beyond, "t1"),
        vec!["moss".to_string()],
        "hop 32 is read, hops 33 and 40 are past the cap"
    );
}

/// A chain thousands deep is already in some stores; the resolver must answer `too_deep` (as the
/// server does) on a small stack, and `exclusions` must stay bounded with it. Too large for JSON.
#[test]
fn a_five_thousand_level_chain_answers_too_deep_on_a_small_stack() {
    let worker = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let cfg = config_excluding(&[("r", "fern")]);
            let resolution = resolved(&cfg);
            let counted = resolution.counted.value();
            let chats = chain(5_000);

            let answer = access::chat(&cfg, counted, &chats, "t1", None);
            assert_eq!(answer.why, vec![Reason::Default { rule: "too_deep" }]);
            assert!(!answer.visible && answer.speakers.is_empty());
            assert!(!access::may_speak(&cfg, counted, &chats, "t1", "fern"));
            assert_eq!(access::exclusions(&cfg, counted, &chats, "t1"), Vec::<String>::new());
            assert_eq!(
                access::server_chat_policy(&cfg, counted, &chats, "t1"),
                ChatPolicy { kept: Kept::Closed, speakers: Speakers::Closed }
            );
        })
        .expect("spawn a small-stack worker");
    worker.join().expect("a 5,000-level chain must not overflow the stack");
}
