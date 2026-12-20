//! The positive legacy fast path (IDENTITY_STEP2 §3 and §4, R2a2): `access::identity::
//! uses_legacy_fast_path` holds ONLY for an account with no active remap, the shipped Contains
//! template, no non-Contains acting row, no timed, extra or overridden Contains row, the default
//! fronting layers and access pool, and no `chat_exclude:` pref. Each world below breaks exactly
//! one of those; on every world search's SQL guard (before its `LIMIT`) and the Rust view agree,
//! and the reader's shortcut never shows a chat the full stage 4 hides.

mod common;

use chorus_core::identity;
use chorus_server::access::read::{CurrentView, find_message_sql};
use chorus_server::api_data::Principal;
use common::identity::{World, dm};
use rusqlite::params;
use serde_json::{Value, json};

struct Base {
    w: World,
    a: String,
    scope: String,
    kai: String,
    june: String,
    garden: String,
    garden_group: String,
    general: String,
    messages: Vec<String>,
}

fn end(role: &str, kind: &str, id: &str) -> Value {
    json!({"role": role, "kind": kind, "id": id})
}

/// A system account `a` in a DM with `b`: members Kai and June, the subsystem Garden (the
/// `member_subsystem:` pref) holding June, a private chat kept to Kai, messages under every
/// audience, and Kai fronting.
fn base() -> Base {
    let mut w = World::new();
    w.enable_release_caps();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let scope = format!("account:{a}");
    let (space, general) = dm(&mut w, &a, &b);
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let (garden, garden_group) = w.subsystem_named(&a, "Garden");
    w.group_member(&a, &garden_group, &june);
    let robin = w.member(&b, "Robin");
    let chat = w.private_channel(&a, &space, "Kai", &[&kai]);
    let june_chat = w.private_channel(&a, &space, "Garden", &[&garden]);
    let mut messages = vec![w.say(&a, &space, &general, &[&kai], "violet public")];
    let at = w.at();
    messages.push(w.say_at(
        &a,
        &space,
        &general,
        &[&kai],
        "violet chosen",
        at,
        json!({"visibility": {"mode": "members", "member_ids": [june]}}),
    ));
    let at = w.at();
    messages.push(w.say_at(
        &a,
        &space,
        &general,
        &[&kai],
        "violet aside",
        at,
        json!({"visibility": {"mode": "system_only"}}),
    ));
    messages.push(w.say(&b, &space, &chat, &[&robin], "violet kept"));
    messages.push(w.say(&b, &space, &june_chat, &[&robin], "violet garden"));
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]));
    Base { w, a, scope, kai, june, garden, garden_group, general, messages }
}

fn contains_type(b: &mut Base) -> String {
    let (ty, [v1, v2]) = identity::template_patches(&b.a, "contains").unwrap();
    b.w.push(&b.a, "reltype.set", &b.scope, &ty, v1).unwrap();
    b.w.push(&b.a, "reltype.set", &b.scope, &ty, v2).unwrap();
    ty
}

/// Garden's stable bridge row, with `extra` merged into its payload.
fn bridge(b: &mut Base, extra: Value) {
    let ty = contains_type(b);
    let id = identity::legacy_contains_id(&b.a, &b.garden);
    let mut payload = json!({"form": "v2", "type_id": ty,
                             "ends": [end("from", "member", &b.garden), end("to", "group", &b.garden_group)]});
    for (k, v) in extra.as_object().unwrap() {
        payload[k] = v.clone();
    }
    b.w.push(&b.a, "relationship.set", &b.scope, &id, payload).unwrap();
}

/// Every world: (name, whether the fast path holds, how it differs from the base).
#[allow(clippy::type_complexity)]
fn worlds() -> Vec<(&'static str, bool, Box<dyn Fn(&mut Base)>)> {
    vec![
        ("the base (the pref alone)", true, Box::new(|_| {})),
        (
            "a legacy co-conscious member",
            true,
            Box::new(|b| {
                b.w.legacy_switch(
                    &b.a,
                    json!([
                        common::identity::World::entry("front", &b.kai),
                        common::identity::World::entry("cocon", &b.june)
                    ]),
                );
            }),
        ),
        (
            "a configured front with two fronters",
            true,
            Box::new(|b| {
                let (a, kai, june) = (b.a.clone(), b.kai.clone(), b.june.clone());
                b.w.define(&a, &a, json!({"name": "Body"}));
                b.w.named_switch(
                    &a,
                    &a,
                    json!([
                        common::identity::World::named_entry("front", &june),
                        common::identity::World::named_entry("front", &kai)
                    ]),
                );
            }),
        ),
        ("the Contains template written unchanged", true, Box::new(|b| drop(contains_type(b)))),
        ("a plain stable bridge", true, Box::new(|b| bridge(b, json!({})))),
        (
            "a reversed remap",
            true,
            Box::new(|b| {
                let (rid, t) = (b.w.id(), b.w.at());
                let (kai, june, a, scope) = (b.kai.clone(), b.june.clone(), b.a.clone(), b.scope.clone());
                b.w.op(
                    &a,
                    "remap.create",
                    &scope,
                    &rid,
                    json!({"effective_at": t, "scope": "partial",
                    "entries": [{"id": "e1", "from": [kai], "to": [june], "mode": "replaced", "past": "keep"}]}),
                );
                b.w.op(&a, "remap.reverse", &scope, &rid, json!({"reversed": true}));
            }),
        ),
        (
            "an active remap",
            false,
            Box::new(|b| {
                let (rid, t) = (b.w.id(), b.w.at());
                let (kai, june, a, scope) = (b.kai.clone(), b.june.clone(), b.a.clone(), b.scope.clone());
                b.w.op(
                    &a,
                    "remap.create",
                    &scope,
                    &rid,
                    json!({"effective_at": t, "scope": "partial",
                    "entries": [{"id": "e1", "from": [kai], "to": [june], "mode": "replaced", "past": "keep"}]}),
                );
            }),
        ),
        (
            "an edited Contains template",
            false,
            Box::new(|b| {
                let ty = contains_type(b);
                b.w.push(&b.a, "reltype.set", &b.scope, &ty, json!({"priority": 5})).unwrap();
            }),
        ),
        (
            "a non-Contains acting row (Dual)",
            false,
            Box::new(|b| {
                let (ty, [v1, v2]) = identity::template_patches(&b.a, "dual").unwrap();
                b.w.push(&b.a, "reltype.set", &b.scope, &ty, v1).unwrap();
                b.w.push(&b.a, "reltype.set", &b.scope, &ty, v2).unwrap();
                let row = b.w.id();
                let ends = json!([end("peer", "member", &b.kai), end("peer", "member", &b.june)]);
                b.w.push(&b.a, "relationship.set", &b.scope, &row, json!({"form": "v2", "type_id": ty, "ends": ends}))
                    .unwrap();
            }),
        ),
        ("a timed bridge", false, Box::new(|b| bridge(b, json!({"until_at": common::identity::NOW * 2})))),
        ("an overridden bridge", false, Box::new(|b| bridge(b, json!({"see": "off"})))),
        ("a bridge with its own priority", false, Box::new(|b| bridge(b, json!({"priority": 4})))),
        (
            "an extra Contains row",
            false,
            Box::new(|b| {
                let ty = contains_type(b);
                let row = b.w.id();
                let ends = json!([end("from", "member", &b.kai), end("to", "group", &b.garden_group)]);
                b.w.push(&b.a, "relationship.set", &b.scope, &row, json!({"form": "v2", "type_id": ty, "ends": ends}))
                    .unwrap();
            }),
        ),
        (
            "fronting layers",
            false,
            Box::new(|b| {
                let a = b.a.clone();
                b.w.pref(&a, "identity.fronting_layers", json!(["front", "cocon", "present"]))
            }),
        ),
        (
            "a changed access pool",
            false,
            Box::new(|b| {
                let a = b.a.clone();
                let (kai, june) = (b.kai.clone(), b.june.clone());
                b.w.layer(&a, "quiet", "Quiet", 2);
                b.w.define(&a, &a, json!({"name": "Body", "purpose_layers": {"access": ["quiet"]}}));
                b.w.named_switch(
                    &a,
                    &a,
                    json!([
                        common::identity::World::named_entry("front", &kai),
                        common::identity::World::named_entry("quiet", &june)
                    ]),
                );
            }),
        ),
        (
            "a chat exclusion",
            false,
            Box::new(|b| {
                let (a, general, june) = (b.a.clone(), b.general.clone(), b.june.clone());
                b.w.pref(&a, &format!("chat_exclude:{general}"), json!([june]))
            }),
        ),
        (
            "a cleared chat exclusion",
            false,
            Box::new(|b| {
                let (a, general, june) = (b.a.clone(), b.general.clone(), b.june.clone());
                b.w.pref(&a, &format!("chat_exclude:{general}"), json!([june]));
                b.w.pref(&a, &format!("chat_exclude:{general}"), json!(null));
            }),
        ),
    ]
}

/// The full stage 4 for `channel`: the account's chats and resolution at `at`, no shortcut.
fn stage4_visible(w: &World, account: &str, channel: &str, at: i64) -> bool {
    let loaded = chorus_server::access::identity::load(&w.c, account, at).unwrap();
    let moment = identity::Moment { at, presence: &loaded.presence, reader: None };
    let resolution = identity::resolve(&loaded.config, &moment);
    identity::access::chat(&loaded.config, resolution.counted.value(), &loaded.chats, channel, None).visible
}

#[test]
fn legacy_fast_path_matches_rust_before_limit_on_counterexamples() {
    for (name, fast, change) in worlds() {
        let mut b = base();
        change(&mut b);
        let at = b.w.at();
        let (w, a) = (&b.w, b.a.as_str());
        assert_eq!(
            chorus_server::access::identity::uses_legacy_fast_path(&w.c, a, at).unwrap(),
            fast,
            "{name}: uses_legacy_fast_path"
        );
        // search's SQL guard, before its LIMIT, and the Rust view agree on every message
        let p = Principal::owner(a);
        let mut v = CurrentView::new_at(&w.c, &p, at).unwrap();
        let (channels, front, cutoffs) = v.selection().unwrap();
        let sql = format!(
            "SELECT m.id, CASE WHEN {} THEN 1 ELSE 0 END FROM message m ORDER BY m.id",
            find_message_sql("?1", "?2", "?3", "?4", "?5")
        );
        let rows: Vec<(String, bool)> =
            w.c.prepare(&sql)
                .unwrap()
                .query_map(params![a, channels, front, cutoffs, 0i64], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
        assert!(rows.len() >= b.messages.len(), "{name}: every message is judged");
        for (id, sql_ok) in rows {
            assert_eq!(sql_ok, v.message(&id).unwrap(), "{name}: SQL and Rust on {id}");
        }
        // the reader's shortcut never shows a chat the full stage 4 hides
        let channel_ids: Vec<String> =
            w.c.prepare("SELECT DISTINCT channel_id FROM message")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
        for channel in &channel_ids {
            if v.channel_visible(channel).unwrap() {
                assert!(stage4_visible(w, a, channel, at), "{name}: {channel} is shown, but stage 4 hides it");
            }
        }
        if !fast {
            continue;
        }
        // R2a2 review M1: on every fast world every consumer's two arms agree, and the reader's
        // shortcut agrees with full stage 4 in both directions.
        for channel in &channel_ids {
            for purpose in ["mentions", "chat_alerts", "authorship"] {
                assert_eq!(
                    chorus_server::access::identity::present_pool(&w.c, a, channel, purpose, at).unwrap(),
                    chorus_server::access::identity::PurposePool::Legacy,
                    "{name}: {channel} {purpose} takes the legacy arm"
                );
            }
            // @front mentions: current pool = legacy raw ids read through lineage once
            let current = chorus_server::access::identity::present_pool_current(&w.c, a, channel, "mentions", at)
                .unwrap()
                .into_iter()
                .map(|e| e.member)
                .collect::<Vec<_>>();
            let raw = chorus_server::activity::legacy_mentions_raw(&w.c, a, channel, at).unwrap();
            let legacy = chorus_server::access::identity::resolve_current(&w.c, a, &raw, at).unwrap();
            assert_eq!(current, legacy, "{name}: {channel} mentions pool");
            // chat alerts: current pool = legacy raw ids read through lineage once
            let current = chorus_server::access::identity::present_pool_current(&w.c, a, channel, "chat_alerts", at)
                .unwrap()
                .into_iter()
                .map(|e| e.member)
                .collect::<Vec<_>>();
            let raw = chorus_server::activity::legacy_chat_alerts_raw(&w.c, a, channel, at).unwrap();
            let legacy = chorus_server::access::identity::resolve_current(&w.c, a, &raw, at).unwrap();
            assert_eq!(current, legacy, "{name}: {channel} chat_alerts pool");
            // Compare the actual default. The counted fallback also retains non-front layers
            // on unconfigured accounts, so its candidate list can be longer.
            let (legacy_fronters, configured) =
                chorus_server::messages::legacy_authorship_fronters(&w.c, a, channel).unwrap();
            let legacy: Vec<(String, bool, String)> = legacy_fronters
                .iter()
                .map(|f| {
                    let ids = chorus_server::access::identity::resolve_current(
                        &w.c,
                        a,
                        std::slice::from_ref(&f.member_id),
                        at,
                    )
                    .unwrap();
                    assert_eq!(ids.len(), 1, "{name}: {channel} one current heir on a fast world");
                    (ids[0].clone(), f.is_primary, f.level.clone())
                })
                .collect();
            use chorus_core::speaker::{Fronter, SpeakerContext, default_speaker};
            let mut pool = chorus_server::access::identity::current_authorship(&w.c, a, channel, at).unwrap();
            let mut before = SpeakerContext::default();
            let recorded: Vec<_> = legacy
                .into_iter()
                .map(|(member_id, is_primary, level)| Fronter { member_id, is_primary, level })
                .collect();
            pool.members = pool
                .eligible_fronting
                .as_ref()
                .unwrap_or(&pool.fronting)
                .iter()
                .chain(&recorded)
                .map(|f| f.member_id.clone())
                .collect();
            before.members = pool.members.clone();
            if configured {
                before.eligible_fronting = Some(recorded);
            } else {
                before.fronting = recorded;
            }
            assert_eq!(default_speaker(&pool), default_speaker(&before), "{name}: {channel} default author");
            // ChatReader::visible returns None on the fast path; forced off, full stage 4 equals the
            // effective visibility the shortcut stands for, in both directions.
            let space: String =
                w.c.query_row("SELECT space_id FROM channel WHERE id = ?1", [channel], |r| r.get(0)).unwrap();
            let mut reader = chorus_server::access::identity::ChatReader::new(a, at);
            assert_eq!(reader.visible(&w.c, channel, &space, &[]).unwrap(), None, "{name}: {channel} shortcut");
            let mut full_reader = chorus_server::access::identity::ChatReader::new(a, at);
            let full = full_reader.visible_without_shortcut(&w.c, channel, &space).unwrap();
            let effective = v.channel_visible(channel).unwrap();
            assert_eq!(full, effective, "{name}: {channel} full stage 4 equals the shortcut's effective answer");
        }
    }
}

#[test]
fn a_presence_condition_changes_the_shortcut_when_the_front_switches() {
    use chorus_server::access::identity::{ChatReader, uses_legacy_fast_path};
    let mut b = base();
    let ty = b.w.id();
    b.w.push(&b.a, "reltype.set", &b.scope, &ty, json!({"name":"Allies","is_symmetric":true})).unwrap();
    b.w.push(&b.a, "reltype.set", &b.scope, &ty, json!({"see":"both"})).unwrap();
    let row = b.w.id();
    b.w.push(
        &b.a,
        "relationship.set",
        &b.scope,
        &row,
        json!({
            "form":"v2", "type_id":ty, "ends":[end("peer","member",&b.kai),end("peer","member",&b.june)],
            "condition":{"present":{"who":{"member":b.june}}}
        }),
    )
    .unwrap();
    let space: String =
        b.w.c.query_row("SELECT space_id FROM channel WHERE id=?1", [&b.general], |r| r.get(0)).unwrap();
    for (member, fast) in [(&b.kai, true), (&b.june, false), (&b.kai, true)] {
        b.w.legacy_switch(&b.a, json!([{"subject_type":"member","subject_id":member,"level":"front"}]));
        let at = b.w.at();
        for _ in 0..2 {
            assert_eq!(uses_legacy_fast_path(&b.w.c, &b.a, at).unwrap(), fast);
            let mut reader = ChatReader::new(&b.a, at);
            let answer = reader.visible(&b.w.c, &b.general, &space, &[]).unwrap();
            let full = reader.visible_without_shortcut(&b.w.c, &b.general, &space).unwrap();
            assert_eq!(answer, (!fast).then_some(full));
            assert_eq!(full, stage4_visible(&b.w, &b.a, &b.general, at));
        }
    }
}
