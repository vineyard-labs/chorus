//! `docs/IDENTITY.md` §2's server rows for the own-presence readers, pinned as they are today.
//!
//! | call site | what it decides today, and from which inputs |
//! | --- | --- |
//! | `fronts::purpose_members` | one purpose pool of one channel's selected front (`pref authorship_front:<channel>`, Body when unset): `None` for an account with no named fronts; for a configured one, the presence on the purpose's layers — its legacy default (Fronting and Co-conscious) when the purpose is unnamed, nobody when it is explicitly empty, the named custom layers otherwise. Groups and states are never members; a missing or deleted front reaches nobody. Asking for a past time replays only the ops up to it. |
//! | `messages::default_authors` (through `messages::send` without authors) | Core picks the speaker through `access::identity::default_speaker` (D-074, D-103). A person speaks as their self member. Sticky and latched choices precede counted authorship. On an unconfigured account this includes co-conscious members and falls back to a sole live member. `off` or an explicitly empty selection supplies no fallback. |
//! | `api_data::current_front` | the owner's current front: for an unconfigured account the live `front_interval` rows with their `level` and `since`; for a configured one the Body front's effective presence with `layer_id` and `level` only for the original three ids, plus `front_system`. A deleted or unavailable Body front gives an empty front. |
//! | `api_fronts::switches` / `intervals` / `daily` / `reviews` | the owner's own history and stats: unconfigured accounts get the legacy shapes unchanged; a configured one gets its own log (`history: "own"`, `editable: true`, the switch op ids) or the effective one (`"effective"`, `editable: false`, causes), `intervals` defaulting to effective and `switches` to own. A front id from another account is an error, not that account's data. |
//! | `feeds::Fronts::any` | a `fronting:` feed filter: the reader's own posts by members on the exact `front` layer at the post's time (a `cocon` or custom layer never counts); another account's only through what that follow revealed to this reader, and nothing when nothing was revealed. |
//! | `handover::body_intervals` | the Body front's intervals still open at or after `since`, for `chorus_core::handover::delivered_at`: a configured account's effective history with each entry's `layer_id` (retracted switches already gone), else the legacy timeline with its `level` as the layer. |

use crate::common;

use chorus_core::feed;
use chorus_server::api_data::Principal;
use chorus_server::api_fronts::{self, DailyQuery, HistoryView, IntervalQuery, ReviewQuery, Selection, SwitchQuery};
use chorus_server::{api_data, feeds, fronts, handover, messages};
use common::identity::World;
use serde_json::{Value, json};

fn entries(level: &str, member: &str) -> Value {
    json!({"subject_type": "member", "subject_id": member, "level": level})
}

#[test]
fn acting_default_author_uses_the_composers_whole_pool() {
    let mut w = World::new();
    w.enable_release_caps();
    let a = w.account("system", "acting");
    let scope = format!("account:{a}");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let home = common::identity::internal(&mut w, &a);
    let room = w.channel(&a, &home, "text", "general", json!({}));
    let (ty, patches) = chorus_core::identity::template_patches(&a, "dual").unwrap();
    for patch in patches {
        w.push(&a, "reltype.set", &scope, &ty, patch).unwrap();
    }
    let row = w.id();
    let ends = [&kai, &june].map(|id| json!({"role":"peer","kind":"member","id":id}));
    w.push(
        &a,
        "relationship.set",
        &scope,
        &row,
        json!({"form":"v2","type_id":ty,"ends":ends,"present":{"authorship":"both"}}),
    )
    .unwrap();
    w.legacy_switch(&a, json!([entries("cocon", &kai)]));
    let at = w.at();
    let pool = chorus_server::access::identity::present_pool_current(&w.c, &a, &room, "authorship", at).unwrap();
    assert!(pool.iter().any(|e| e.member == june && e.layers.is_empty()));
    let mut composer = chorus_server::access::identity::current_authorship(&w.c, &a, &room, at).unwrap();
    composer.members = vec![june.clone()];
    assert_eq!(chorus_core::speaker::default_speaker(&composer), [june]);
    composer.members.push(kai.clone());
    let sent = messages::send(&w.c, &Principal::owner(&a), &room, &default_input(), at).unwrap().unwrap();
    assert_eq!(sent.payload["authors"], json!(chorus_core::speaker::default_speaker(&composer)));
}

fn default_input() -> messages::MessageIn {
    messages::MessageIn { text: "hi".into(), ..Default::default() }
}

/// A purpose pool: the legacy default, an explicit empty selection, a custom layer, groups and
/// states, and a past time replaying only the ops up to it.
#[test]
fn a_purpose_pool_is_the_selected_fronts_layers_at_that_time() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let rin = w.member(&a, "Rin");
    let garden = w.group(&a, "Garden", "group");
    w.group_member(&a, &garden, &june);
    let front = w.id();
    let scope = format!("account:{a}");
    w.define(&a, &front, json!({"name": "Chorus"}));
    w.layer(&a, "quiet", "Quiet", 2);
    let first = w.at();
    w.named_switch_at(
        &a,
        &front,
        json!([
            {"subject_type": "member", "subject_id": kai, "layer_id": "front"},
            {"subject_type": "member", "subject_id": june, "layer_id": "cocon"},
            {"subject_type": "member", "subject_id": rin, "layer_id": "present"},
        ]),
        first,
    );
    // The chat reads that front, not Body.
    let id = w.id();
    w.op(&a, "pref.set", &scope, &id, json!({"device": "", "key": "authorship_front:c", "value": front}));
    let pool = |w: &World, channel: &str, purpose: &str, at: i64| {
        fronts::purpose_members(&w.c, &a, channel, purpose, at).unwrap().unwrap()
    };
    assert_eq!(pool(&w, "c", "mentions", first + 1), vec![kai.clone(), june.clone()], "Fronting and Co-conscious");
    assert_eq!(pool(&w, "c", "chat_alerts", first + 1), vec![kai.clone(), june.clone()]);

    // The channel's own selected front, named by the pref.
    let other = w.id();
    w.define(&a, &other, json!({"name": "Other"}));
    w.named_switch_at(&a, &other, json!([{"subject_type": "member", "subject_id": rin, "layer_id": "front"}]), first);
    let id = w.id();
    w.op(&a, "pref.set", &scope, &id, json!({"device": "", "key": "authorship_front:c", "value": other}));
    assert_eq!(pool(&w, "c", "mentions", first + 1), vec![rin.clone()]);

    // An explicit empty selection reaches nobody; a custom layer selection reaches only it.
    w.define(&a, &other, json!({"purpose_layers": {"mentions": [], "reading": ["quiet"]}}));
    let later = w.at();
    assert!(pool(&w, "c", "mentions", later).is_empty());
    w.named_switch_at(&a, &other, json!([{"subject_type": "member", "subject_id": rin, "layer_id": "quiet"}]), later);
    let later2 = w.at();
    assert_eq!(pool(&w, "c", "reading", later2), vec![rin.clone()]);
    assert!(pool(&w, "c", "mentions", later2).is_empty());

    // Groups and states are not members; a deleted front reaches nobody.
    let group_front = w.id();
    w.define(&a, &group_front, json!({"name": "Groupish"}));
    let ghost_state = w.id();
    w.named_switch_at(
        &a,
        &group_front,
        json!([
            {"subject_type": "group", "subject_id": garden, "layer_id": "front"},
            {"subject_type": "state", "subject_id": ghost_state, "layer_id": "front"},
        ]),
        first,
    );
    let id = w.id();
    w.op(&a, "pref.set", &scope, &id, json!({"device": "", "key": "authorship_front:c", "value": group_front}));
    assert!(pool(&w, "c", "mentions", first + 1).is_empty());
    w.define(&a, &group_front, json!({"deleted": true}));
    let now = w.at();
    assert!(pool(&w, "c", "mentions", now).is_empty());

    // A switch taken back and restored: between the two it was not there, though it is now.
    let body = w.legacy_switch(&a, json!([World::entry("front", &kai)]));
    let retracted = w.id();
    w.op(&a, "front.retract", &scope, &retracted, json!({"target_op_id": body.id}));
    let between = w.at();
    let restored = w.id();
    w.op(&a, "front.unretract", &scope, &restored, json!({"target_op_id": body.id}));
    let after = w.at();
    assert!(!pool(&w, "body", "mentions", between).contains(&kai), "the restore came later");
    assert!(pool(&w, "body", "mentions", after).contains(&kai));

    // An account with no named fronts has no pool at all (the callers keep their legacy tables).
    let b = w.account("person", "b");
    assert!(fronts::purpose_members(&w.c, &b, "c", "mentions", first).unwrap().is_none());
}

/// Who speaks by default, through the send path that asks.
#[test]
fn the_default_author_is_the_fronts_primary_else_the_first_member() {
    let mut w = World::new();
    let a = w.account("person", "a");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let own = common::identity::internal(&mut w, &a);
    let general = w.channel(&a, &own, "text", "general", json!({}));
    let p = Principal::owner(&a);
    let authors = |w: &mut World, room: &str| -> Result<String, String> {
        let at = w.at();
        match messages::send(&w.c, &p, room, &default_input(), at) {
            Ok(Some(op)) => Ok(op.payload["authors"][0].as_str().unwrap_or_default().to_string()),
            Ok(None) => Err("404".into()),
            Err(e) => Err(e.to_string()),
        }
    };
    assert!(authors(&mut w, &general).is_err(), "two live members and nobody fronting: no default");
    w.legacy_switch(&a, json!([entries("cocon", &june)]));
    assert_eq!(authors(&mut w, &general).unwrap(), june, "co-conscious alone supplies the default");
    w.legacy_switch(&a, json!([entries("front", &june), entries("front", &kai)]));
    assert_eq!(authors(&mut w, &general).unwrap(), june, "the first at level front");
    w.legacy_switch(
        &a,
        json!([
            {"subject_type": "member", "subject_id": june, "level": "front", "is_primary": false},
            {"subject_type": "member", "subject_id": kai, "level": "front", "is_primary": true},
        ]),
    );
    assert_eq!(authors(&mut w, &general).unwrap(), kai, "the primary wins");

    // A person's only live member is the default when nobody is fronting.
    let solo = w.account("person", "solo");
    let only = w.member(&solo, "Solo");
    let home = common::identity::internal(&mut w, &solo);
    let room = w.channel(&solo, &home, "text", "general", json!({}));
    let principal = Principal::owner(&solo);
    let at = w.at();
    let op = messages::send(&w.c, &principal, &room, &default_input(), at).unwrap().unwrap();
    assert_eq!(op.payload["authors"][0], json!(only));

    // A configured account's authorship selection decides; an explicit empty one is an error.
    let c = w.account("system", "c");
    let rin = w.member(&c, "Rin");
    let sol = w.member(&c, "Sol");
    let home = common::identity::internal(&mut w, &c);
    let room = w.channel(&c, &home, "text", "general", json!({}));
    w.layer(&c, "quiet", "Quiet", 2);
    w.named_switch(
        &c,
        &c,
        json!([{"subject_type": "member", "subject_id": rin, "layer_id": "front"},
               {"subject_type": "member", "subject_id": sol, "layer_id": "quiet"}]),
    );
    let principal = Principal::owner(&c);
    let at = w.at();
    let op = messages::send(&w.c, &principal, &room, &default_input(), at).unwrap().unwrap();
    assert_eq!(op.payload["authors"][0], json!(rin), "Body defaults to the Fronting layer");
    w.define(&c, &c, json!({"authorship_layers": []}));
    let at = w.at();
    let e = messages::send(&w.c, &principal, &room, &default_input(), at).unwrap_err();
    assert!(e.to_string().contains("nobody is fronting"), "{e}");
}

/// `current_front` in both shapes: the legacy rows with their levels, the named ones with layer ids
/// and `level` only for the original ids, and nothing for a deleted Body.
#[test]
fn current_front_keeps_the_legacy_shape_and_names_layers_otherwise() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let rin = w.member(&a, "Rin");
    let start = w.at();
    w.legacy_switch_at(&a, json!([entries("front", &kai), entries("cocon", &june), entries("present", &rin),]), start);
    let view = api_data::current_front(&w.c, &Principal::owner(&a)).unwrap();
    let levels: Vec<&str> = view["front"].as_array().unwrap().iter().map(|e| e["level"].as_str().unwrap()).collect();
    assert_eq!(levels, vec!["front", "cocon", "present"]);
    assert_eq!(view["front"][0]["name"], json!("Kai"));
    assert_eq!(view["since"], json!(start));
    assert!(view.get("front_system").is_none(), "the legacy answer has no front_system");
    assert!(view["front"][0].get("layer_id").is_none());

    // Configured: layer ids; only the original ids carry the compatibility `level`.
    w.define(&a, &a, json!({"name": "Body"}));
    w.layer(&a, "quiet", "Quiet", 2);
    w.named_switch(
        &a,
        &a,
        json!([{"subject_type": "member", "subject_id": kai, "layer_id": "front"},
               {"subject_type": "member", "subject_id": june, "layer_id": "quiet"}]),
    );
    let view = api_data::current_front(&w.c, &Principal::owner(&a)).unwrap();
    let rows = view["front"].as_array().unwrap();
    assert_eq!(rows[0]["layer_id"], "front");
    assert_eq!(rows[0]["level"], "front");
    assert_eq!(rows[1]["layer_id"], "quiet");
    assert!(rows[1].get("level").is_none(), "a custom layer has no legacy level");
    assert!(view.get("front_system").is_some());

    // A deleted Body reveals an empty front.
    w.define(&a, &a, json!({"deleted": true}));
    let view = api_data::current_front(&w.c, &Principal::owner(&a)).unwrap();
    assert_eq!(view["front"], json!([]));
}

/// `api_fronts`: unconfigured accounts keep the legacy answers; a configured one has its own
/// (editable) log and the effective one, and another account's front id is an error.
#[test]
fn the_front_history_reads_are_own_or_effective_and_never_another_accounts() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("system", "b");
    let kai = w.member(&a, "Kai");
    let p = Principal::owner(&a);
    // Unconfigured: the legacy shapes, unchanged (the `switch` and `front_interval` rows).
    let switch = w.legacy_switch(&a, json!([entries("cocon", &kai)]));
    let legacy = api_fronts::switches(&w.c, &p, &SwitchQuery::default()).unwrap();
    assert!(legacy.get("history").is_none(), "no named-model field on a legacy answer");
    assert_eq!(legacy["items"][0]["id"], json!(switch.id));
    assert!(legacy["items"][0].get("resulting_front").is_some());
    let legacy = api_fronts::intervals(&w.c, &p, &IntervalQuery::default()).unwrap();
    assert!(legacy.get("history").is_none());
    assert_eq!(legacy["items"][0]["level"], "cocon");
    assert!(legacy["items"][0].get("layer_id").is_none());

    // Configured: own by default, with the switch's own id and `editable`.
    w.define(&a, &a, json!({"name": "Body"}));
    let first = w.at();
    let switch =
        w.named_switch_at(&a, &a, json!([{"subject_type": "member", "subject_id": kai, "layer_id": "front"}]), first);
    let own = api_fronts::switches(&w.c, &p, &SwitchQuery::default()).unwrap();
    assert_eq!(own["history"], "own");
    assert_eq!(own["items"][0]["id"], json!(switch.id));
    assert_eq!(own["items"][0]["editable"], json!(true));
    let effective = api_fronts::intervals(&w.c, &p, &IntervalQuery::default()).unwrap();
    assert_eq!(effective["history"], "effective", "intervals default to the effective history");
    let front = effective["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["subject_id"] == json!(kai) && i["layer_id"] == "front")
        .cloned()
        .expect("the named switch's interval");
    assert_eq!(front["level"], "front", "the compatibility level for an original id");
    let saved = api_fronts::intervals(
        &w.c,
        &p,
        &IntervalQuery {
            selection: Selection { front: Some(a.clone()), history: Some(HistoryView::Own) },
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(saved["history"], "own");
    assert!(
        saved["items"].as_array().unwrap().iter().any(|i| i["subject_id"] == json!(kai) && i["layer_id"] == "front"),
        "the own history still names the layer"
    );

    // Daily totals: a fresh configured account, one switch, one local day, clipped at `now`.
    let c = w.account("system", "c");
    let sol = w.member(&c, "Sol");
    w.define(&c, &c, json!({"name": "Body"}));
    let at = w.at();
    w.named_switch_at(&c, &c, json!([{"subject_type": "member", "subject_id": sol, "layer_id": "front"}]), at);
    let pc = Principal::owner(&c);
    let day = chorus_core::front::civil_date(at.div_euclid(86_400_000));
    let daily = api_fronts::daily(
        &w.c,
        &pc,
        &DailyQuery { from: Some(day.clone()), to: Some(day), tz: Some(0), ..Default::default() },
        at + 60_000,
    )
    .unwrap();
    assert_eq!(daily["items"][0]["seconds"], 60);
    assert_eq!(daily["items"][0]["layer_id"], "front");
    // Reviews: a single switch has no open card.
    assert_eq!(
        api_fronts::reviews(&w.c, &p, &ReviewQuery { open: Some(1), ..Default::default() }).unwrap()["items"],
        json!([])
    );
    // Another account's front id is an error, not its data.
    let foreign = api_fronts::switches(
        &w.c,
        &p,
        &SwitchQuery { selection: Selection { front: Some(b.clone()), history: None }, ..Default::default() },
    );
    assert!(foreign.is_err(), "another account's front id is refused");
}

/// The webhook `front.switch` event carries the **owner's own** current front, in the same shape as
/// `GET /front` (the sync fan-out calls this; nothing here is a follower view).
#[test]
fn a_front_webhook_carries_the_owners_own_current_front() {
    let mut w = World::new();
    let a = w.account("system", "lanterns");
    let kai = w.member(&a, "Kai");
    let p = Principal::owner(&a);
    let at = w.at();
    chorus_server::webhooks::create(&w.c, &p, "http://10.0.0.1/hook", &["front.switch".into()], at).unwrap();
    let op = w.legacy_switch(&a, json!([entries("front", &kai)]));
    let deliveries = chorus_server::webhooks::deliveries_for(&w.c, std::slice::from_ref(&op), at).unwrap();
    assert_eq!(deliveries.len(), 1);
    let body: Value = serde_json::from_str(&deliveries[0].body).unwrap();
    assert_eq!(body["event"], "front.switch");
    assert_eq!(body["data"]["front"][0]["subject_id"], json!(kai));
    assert_eq!(body["data"]["front"][0]["level"], "front");
    assert!(body["data"]["front"][0].get("layer_id").is_none(), "the legacy shape");
    // The webhook is the owner's own: another account's front op is not its event.
    let b = w.account("person", "b");
    let other = w.member(&b, "Robin");
    let theirs = w.legacy_switch(&b, json!([entries("front", &other)]));
    assert!(chorus_server::webhooks::deliveries_for(&w.c, &[theirs], at).unwrap().is_empty());
    let _ = op;
}

/// A `fronting:` feed filter counts the exact `front` layer only, and another account's front
/// nothing until something was revealed to this reader.
#[test]
fn a_fronting_feed_counts_the_front_layer_only() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let kai = w.member(&a, "Kai");
    let scope = format!("account:{a}");
    let ast = feed::parse("fronting:true").unwrap();
    let id = w.id();
    w.op(
        &a,
        "feed.set",
        &scope,
        &id,
        json!({"name": "here", "query": "fronting:true", "query_ast": ast, "visibility": {"mode": "server"}}),
    );
    let feed_id = id;
    let items = |w: &World, who: &str| -> Vec<String> {
        let p = Principal::owner(who);
        let out = feeds::items(&w.c, &p, &feed_id, &Default::default()).unwrap().unwrap();
        let mut ids: Vec<String> =
            out["items"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().into()).collect();
        ids.sort();
        ids
    };
    // Kai fronting: the post counts.
    let fronted = w.at();
    w.legacy_switch_at(&a, json!([entries("front", &kai)]), fronted);
    let at = w.at();
    let here = w.post_at(&a, &[&kai], "violet here", at);
    assert_eq!(items(&w, &a), vec![here.clone()]);
    // Co-conscious: not fronting for this filter.
    let coconscious = w.at();
    w.legacy_switch_at(&a, json!([entries("cocon", &kai)]), coconscious);
    let at = w.at();
    w.post_at(&a, &[&kai], "violet there", at);
    assert_eq!(items(&w, &a), vec![here.clone()], "a cocon layer is not fronting");
    // Another account can read the feed but learns nothing before a reveal.
    w.follow(&b, &a);
    assert!(items(&w, &b).is_empty(), "a follower's feed learns nothing before a reveal");
}

/// `body_intervals`: the legacy timeline with its levels, a configured one with layer ids, and a
/// retracted switch gone from it.
#[test]
fn body_intervals_are_the_effective_history_with_its_layers() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let first = w.at();
    w.legacy_switch_at(&a, json!([entries("front", &kai)]), first);
    let second = w.at();
    w.legacy_switch_at(&a, json!([entries("cocon", &june)]), second);
    let intervals = handover::body_intervals(&w.c, &a, 0).unwrap();
    assert_eq!(intervals.len(), 2);
    let kai_span = intervals.iter().find(|i| i.subject_id == kai).expect("Kai's interval");
    let june_span = intervals.iter().find(|i| i.subject_id == june).expect("June's interval");
    assert_eq!(kai_span.layer, "front");
    assert_eq!(june_span.layer, "cocon");
    assert_eq!(kai_span.end_at, Some(second), "the next switch closed Kai's interval");
    // Only what is still open at or after `since`.
    assert_eq!(handover::body_intervals(&w.c, &a, second).unwrap().len(), 1);

    // Configured: the effective history of Body, by layer id; a retracted switch is gone.
    w.define(&a, &a, json!({"name": "Body"}));
    w.layer(&a, "quiet", "Quiet", 2);
    let rin = w.member(&a, "Rin");
    let retracted = w.named_switch(&a, &a, json!([{"subject_type": "member", "subject_id": rin, "layer_id": "quiet"}]));
    w.named_switch(&a, &a, json!([{"subject_type": "member", "subject_id": june, "layer_id": "front"}]));
    w.op(&a, "front.change", &format!("account:{a}"), &a, json!({"action": "retract", "target_op_id": retracted.id}));
    let intervals = handover::body_intervals(&w.c, &a, 0).unwrap();
    assert!(intervals.iter().all(|i| i.subject_id != rin), "a retracted switch is not in the effective history");
    assert!(intervals.iter().any(|i| i.subject_id == june && i.layer == "front"));
}
