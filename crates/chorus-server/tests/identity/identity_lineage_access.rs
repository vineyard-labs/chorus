//! IDENTITY §4.4, §4.5, §4.11, §5.8 (I3f, D-520, D-523): access through lineage on the server.
//!
//! Exercises every server consumer through the real ingest, read, search, message, blob, and
//! notification paths: D-098 speaking & visibility across all 6 modes, bounded windows, reversals,
//! swaps, chains, and remapped subsystems/parts; `ended` closing D-098 and D-097 chats without
//! mutating `member_ids`; `activity.rs` pings, titles, `reply_as`, `notify_member:` ancestor
//! fallback, and delivery cancellation; `CurrentView` / `search::messages` / `blob::can_read` and
//! `members` message audiences; `chat_exclude:` through lineage; sticky speakers (`autoproxy:`) in
//! `messages::send`; and `identity_cache` equivalence across remap ops and timed bounds.

use crate::common;

use chorus_core::identity::access::{Kept, Speakers};
use chorus_server::access::{blob, identity, read::CurrentView};
use chorus_server::api_data::Principal;
use chorus_server::search::{self, MessageQuery};
use chorus_server::{activity, messages};
use common::identity::{World, dm, internal};
use serde_json::{Value, json};

const D098_REFUSAL: &str = "this private chat is kept to some of your members: only they can speak here";

fn remap_entry(id: &str, from: &[&str], to: &[&str], mode: &str) -> Value {
    json!({
        "id": id,
        "from": from,
        "to": to,
        "mode": mode,
        "past": "keep",
        "counts": "split",
        "handles": "keep",
    })
}

fn create_remap(w: &mut World, account: &str, effective_at: i64, until_at: Option<i64>, entries: Value) -> String {
    let id = w.id();
    let scope = format!("account:{account}");
    let mut payload = json!({
        "effective_at": effective_at,
        "scope": "partial",
        "entries": entries,
    });
    if let Some(u) = until_at {
        payload["until_at"] = json!(u);
    }
    w.op(account, "remap.create", &scope, &id, payload);
    id
}

fn reverse_remap(w: &mut World, account: &str, remap_id: &str, reversed: bool) {
    let scope = format!("account:{account}");
    w.op(account, "remap.reverse", &scope, remap_id, json!({ "reversed": reversed }));
}

#[test]
fn heir_inherits_d098_speaking_across_all_modes_bounds_reversals_swaps_and_subsystems() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let b_self = w.member(&b, "Bravo");
    let wren = w.member(&a, "Wren");
    let ember = w.member(&a, "Ember");
    let moss = w.member(&a, "Moss");
    let fern = w.member(&a, "Fern");
    let sky = w.member(&a, "Sky");
    let cloud = w.member(&a, "Cloud");
    let sleepy = w.member(&a, "Sleepy");
    let mystery = w.member(&a, "Mystery");
    let swap_a = w.member(&a, "SwapA");
    let swap_b = w.member(&a, "SwapB");
    let (garden, garden_group) = w.subsystem_named(&a, "Garden");
    let grove = w.member(&a, "Grove");
    let part_old = w.member(&a, "PartOld");
    let part_new = w.member(&a, "PartNew");
    w.group_member(&a, &garden_group, &part_old);
    let bystander = w.member(&a, "Bystander");

    let (space, _general) = dm(&mut w, &a, &b);
    let ch_rep = w.private_channel(&a, &space, "Rep", &[&wren]);
    let ch_rec = w.private_channel(&a, &space, "Rec", &[&moss]);
    let ch_sh = w.private_channel(&a, &space, "Sh", &[&sky]);
    let ch_dorm = w.private_channel(&a, &space, "Dorm", &[&sleepy]);
    let ch_unk = w.private_channel(&a, &space, "Unk", &[&mystery]);
    let ch_sw_a = w.private_channel(&a, &space, "SwA", &[&swap_a]);
    let ch_sw_b = w.private_channel(&a, &space, "SwB", &[&swap_b]);
    let ch_sub = w.private_channel(&a, &space, "Sub", &[&garden]);

    let t_eff = w.at();
    let r_main = create_remap(
        &mut w,
        &a,
        t_eff,
        None,
        json!([
            remap_entry("e1", &[&wren], &[&ember], "replaced"),
            remap_entry("e2", &[&moss], &[&fern], "recreated"),
            remap_entry("e3", &[&sky], &[&cloud], "shared"),
            remap_entry("e4", &[&sleepy], &[], "dormant"),
            remap_entry("e5", &[&mystery], &[], "unknown"),
            remap_entry("e6", &[&swap_a], &[&swap_b], "replaced"),
            remap_entry("e7", &[&swap_b], &[&swap_a], "replaced"),
            remap_entry("e8", &[&garden], &[&grove], "replaced"),
            remap_entry("e9", &[&part_old], &[&part_new], "replaced"),
        ]),
    );

    let scope = format!("space:{space}");
    let try_refused = |w: &mut World, ch: &str, speaker: &str| {
        let mid = w.id();
        assert_eq!(
            w.refused(&a, "message.send", &scope, &mid, json!({"channel_id": ch, "authors": [speaker], "text": "no"})),
            D098_REFUSAL
        );
    };

    // Replaced & recreated: heir speaks; a write recorded as the original reads as the heir
    // (§4.11, I3f r2), so it stands too; a bystander is refused.
    w.say(&a, &space, &ch_rep, &[&ember], "ember speaks");
    w.say(&a, &space, &ch_rep, &[&wren], "recorded as wren, read as ember");
    try_refused(&mut w, &ch_rep, &bystander);

    w.say(&a, &space, &ch_rec, &[&fern], "fern speaks");
    w.say(&a, &space, &ch_rec, &[&moss], "recorded as moss, read as fern");

    // Shared: both original and heir speak.
    w.say(&a, &space, &ch_sh, &[&sky], "sky speaks");
    w.say(&a, &space, &ch_sh, &[&cloud], "cloud speaks");
    try_refused(&mut w, &ch_sh, &bystander);

    // Dormant & unknown: original still speaks.
    w.say(&a, &space, &ch_dorm, &[&sleepy], "sleepy speaks");
    w.say(&a, &space, &ch_unk, &[&mystery], "mystery speaks");

    // Swap: each takes the other's chat without double-swapping; the chat's policy names the heir
    // alone, and a record of the original reads as that heir.
    w.say(&a, &space, &ch_sw_a, &[&swap_b], "b in a's chat");
    w.say(&a, &space, &ch_sw_b, &[&swap_a], "a in b's chat");
    let now = w.at();
    let p_sw_a = identity::policy(&w.c, &a, &ch_sw_a, now).unwrap();
    assert!(p_sw_a.speakers.allows(Some(&swap_b)) && !p_sw_a.speakers.allows(Some(&swap_a)));

    // Remapped subsystem + remapped part: both heirs speak; the policy no longer names the
    // originals, whose records read as the heirs.
    w.say(&a, &space, &ch_sub, &[&grove], "grove speaks");
    w.say(&a, &space, &ch_sub, &[&part_new], "part_new speaks");
    let p_sub = identity::policy(&w.c, &a, &ch_sub, now).unwrap();
    assert!(!p_sub.speakers.allows(Some(&garden)) && !p_sub.speakers.allows(Some(&part_old)));
    try_refused(&mut w, &ch_sub, &bystander);

    // Thread under a kept chat inherits the lineage policy too.
    let parent = w.say(&b, &space, &ch_rep, &[&b_self], "peer parent");
    let thread = w.channel(&b, &space, "thread", "T", json!({"parent_message_id": parent}));
    w.say(&a, &space, &thread, &[&ember], "ember in thread");
    try_refused(&mut w, &thread, &bystander);

    // Reversal immediately restores original speakers.
    reverse_remap(&mut w, &a, &r_main, true);
    w.say(&a, &space, &ch_rep, &[&wren], "wren back after reverse");
    try_refused(&mut w, &ch_rep, &ember);

    // Bounded remap: active during [t1, t2), inactive before t1 and at/after t2.
    let t1 = w.at() + 100_000;
    let t2 = t1 + 100_000;
    create_remap(&mut w, &a, t1, Some(t2), json!([remap_entry("eb", &[&wren], &[&ember], "replaced")]));
    let p_before = identity::policy(&w.c, &a, &ch_rep, t1 - 1).unwrap();
    assert!(p_before.speakers.allows(Some(&wren)) && !p_before.speakers.allows(Some(&ember)));
    let p_during = identity::policy(&w.c, &a, &ch_rep, t1 + 50_000).unwrap();
    assert!(p_during.speakers.allows(Some(&ember)) && !p_during.speakers.allows(Some(&wren)));
    let p_after = identity::policy(&w.c, &a, &ch_rep, t2).unwrap();
    assert!(p_after.speakers.allows(Some(&wren)) && !p_after.speakers.allows(Some(&ember)));
}

#[test]
fn ended_member_closes_dm_and_internal_chats_without_mutating_member_ids() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let b_self = w.member(&b, "Bravo");
    let wren = w.member(&a, "Wren");
    let other = w.member(&a, "Other");
    w.legacy_switch(&a, json!([World::entry("front", &wren), World::entry("cocon", &other)]));

    let (space, _general) = dm(&mut w, &a, &b);
    let ch_dm = w.private_channel(&a, &space, "WrenDM", &[&wren]);
    let home = internal(&mut w, &a);
    let ch_int = w.private_channel(&a, &home, "WrenInt", &[&wren]);
    // Even with hide_private = false, an ended member's internal chat is closed for us (§4.5).
    w.pref(&a, "chat.hide_private", json!(false));

    let msg_dm = w.say(&b, &space, &ch_dm, &[&b_self], "hello wren token_secret");
    w.c.execute(
        "INSERT INTO attachment(id, account_id, blob_hash, created_at) VALUES ('att-dm', ?1, 'hash-dm', 0)",
        [&b],
    )
    .unwrap();
    w.c.execute(
        "INSERT INTO item_attachment(owner_type, owner_id, attachment_id, position) VALUES ('message', ?1, 'att-dm', 0)",
        [&msg_dm],
    )
    .unwrap();
    let msg_int = w.say(&a, &home, &ch_int, &[&wren], "private note");

    // Verify notification queued BEFORE ending is cancelled at delivery after ending.
    let queued_before: i64 = w
        .c
        .query_row(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2 AND cancelled_at IS NULL",
            rusqlite::params![&a, &msg_dm],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(queued_before, 1, "peer message queued a ping while wren was live and fronting");

    let t_end = w.at();
    create_remap(&mut w, &a, t_end, None, json!([remap_entry("e_end", &[&wren], &[], "ended")]));
    let now = w.at();

    // 1. Policy is closed for us.
    let pol = identity::policy(&w.c, &a, &ch_dm, now).unwrap();
    assert_eq!((pol.kept, pol.speakers), (Kept::Closed, Speakers::Closed));

    // 2. Writes refused with D-098's exact text for every speaker in our system.
    let scope = format!("space:{space}");
    for sp in [&wren, &other] {
        let mid = w.id();
        assert_eq!(
            w.refused(&a, "message.send", &scope, &mid, json!({"channel_id": ch_dm, "authors": [sp], "text": "hi"})),
            D098_REFUSAL
        );
    }

    // 3. `member_ids` is untouched in SQL, and peer is unaffected.
    let stored_ids: String =
        w.c.query_row("SELECT member_ids FROM channel WHERE id = ?1", [&ch_dm], |r| r.get(0)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&stored_ids).unwrap(), json!([wren]));
    let msg_after = w.say(&b, &space, &ch_dm, &[&b_self], "peer still writes");
    assert!(messages::one(&w.c, &Principal::owner(&b), &msg_after).unwrap().is_some());

    // 4. Queued ping cancelled on delivery, and new peer message queues no ping.
    let pushes = activity::process_due(&w.c, now + 10_000).unwrap();
    assert!(pushes.is_empty(), "queued ping must be cancelled once wren ended");
    let new_notifs: i64 = w
        .c
        .query_row(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
            rusqlite::params![&a, &msg_after],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(new_notifs, 0, "new peer message must queue no ping once wren ended");

    // 5. Hidden across CurrentView, search, REST messages, and blob reads — including internal chat with hide_private=false.
    let pa = Principal::owner(&a);
    let mut cv = CurrentView::new_at(&w.c, &pa, now).unwrap();
    assert!(!cv.channel_visible(&ch_dm).unwrap());
    assert!(!cv.kept_chat_visible(&ch_dm).unwrap());
    assert!(!cv.message(&msg_dm).unwrap());
    assert!(!cv.channel_visible(&ch_int).unwrap(), "ended internal chat hidden even with hide_private=false");
    assert!(!cv.message(&msg_int).unwrap());

    let found = search::messages(&w.c, &pa, &MessageQuery { q: "token_secret".into(), ..Default::default() }).unwrap();
    assert_eq!(found["items"].as_array().unwrap().len(), 0);
    assert!(messages::one(&w.c, &pa, &msg_dm).unwrap().is_none());
    assert!(messages::list(&w.c, &pa, &ch_dm, &messages::Page::default()).unwrap().is_none());
    assert!(
        messages::send(&w.c, &pa, &ch_dm, &messages::MessageIn { text: "rest".into(), ..Default::default() }, now)
            .unwrap()
            .is_none()
    );
    assert!(!blob::can_read(&w.c, &a, "hash-dm", &b).unwrap());
}

#[test]
fn notifications_follow_lineage_for_dms_mentions_rules_titles_and_reply_as() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let b_self = w.member(&b, "Bravo");
    let wren = w.member(&a, "Wren");
    let ember = w.member(&a, "Ember");
    let other = w.member(&a, "Other");
    let gone = w.member(&a, "Gone");

    let (space, _general) = dm(&mut w, &a, &b);
    let ch_dm = w.private_channel(&a, &space, "WrenDM", &[&wren]);
    let shared = w.space(&a, "shared", "Club");
    w.join(&a, &shared, &b);
    let ch_shared = w.channel(&a, &shared, "text", "general", json!({}));
    let home = internal(&mut w, &a);
    let ch_int = w.channel(&a, &home, "text", "notes", json!({}));

    // Wren had notify_member:wren = { dms: always, mentions: always }; ember has none yet.
    w.pref(&a, &format!("notify_member:{wren}"), json!({"dms": "always", "mentions": "always"}));
    w.pref(&a, "notify_chat", json!({"reply_as_mentioned": true}));
    w.legacy_switch(&a, json!([World::entry("front", &other)]));

    let t_eff = w.at();
    create_remap(
        &mut w,
        &a,
        t_eff,
        None,
        json!([remap_entry("e1", &[&wren], &[&ember], "replaced"), remap_entry("e2", &[&gone], &[], "ended"),]),
    );

    // 1. DM ping inherits wren's dms="always" fallback, titles "· for Ember", and sets reply_as = ember.
    let m1 = w.say(&b, &space, &ch_dm, &[&b_self], "hi ember");
    let payload: Value = serde_json::from_str(
        &w.c.query_row(
            "SELECT payload FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
            rusqlite::params![&a, &m1],
            |r| r.get::<_, String>(0),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(payload["title"].as_str().unwrap().contains("for Ember"), "got title: {}", payload["title"]);
    assert_eq!(payload["reply_as"].as_str(), Some(ember.as_str()));

    // 2. Heir's own notify_member rule wins over original's.
    w.pref(&a, &format!("notify_member:{ember}"), json!({"dms": "never"}));
    let m2 = w.say(&b, &space, &ch_dm, &[&b_self], "quiet now");
    let count_m2: i64 = w
        .c
        .query_row(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
            rusqlite::params![&a, &m2],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count_m2, 0, "ember's own dms=never overrides wren's dms=always");

    // 3. Heir with dms="fronting" pings when wren is recorded as fronting (fronting wren reads as ember).
    w.pref(&a, &format!("notify_member:{ember}"), json!({"dms": "fronting"}));
    w.legacy_switch(&a, json!([World::entry("front", &wren)]));
    let m3 = w.say(&b, &space, &ch_dm, &[&b_self], "fronting wren reads as ember");
    let count_m3: i64 = w
        .c
        .query_row(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
            rusqlite::params![&a, &m3],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count_m3, 1);

    // 4. Shared room @wren sets reply_as = ember; @gone (ended) queues no ping.
    let at = w.at();
    let m_mention_wren = w.say_at(
        &b,
        &shared,
        &ch_shared,
        &[&b_self],
        "hey @wren",
        at,
        json!({"entities": [{"type": "mention", "offset": 4, "length": 5, "target_type": "member", "target_id": wren}]}),
    );
    let mp: Value = serde_json::from_str(
        &w.c.query_row(
            "SELECT payload FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
            rusqlite::params![&a, &m_mention_wren],
            |r| r.get::<_, String>(0),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(mp["reply_as"].as_str(), Some(ember.as_str()), "reply_as_mentioned resolves to heir");

    let at = w.at();
    let m_mention_gone = w.say_at(
        &b,
        &shared,
        &ch_shared,
        &[&b_self],
        "hey @gone",
        at,
        json!({"entities": [{"type": "mention", "offset": 4, "length": 5, "target_type": "member", "target_id": gone}]}),
    );
    let count_gone: i64 = w
        .c
        .query_row(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
            rusqlite::params![&a, &m_mention_gone],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count_gone, 0, "mentioning an ended member stops pinging");

    // 5. Internal space @wren uses ember's rule (falling back to wren's mentions="always"), @gone stops pinging.
    w.legacy_switch(&a, json!([World::entry("front", &other)]));
    let at = w.at();
    let m_int_wren = w.say_at(
        &a,
        &home,
        &ch_int,
        &[&other],
        "note @wren",
        at,
        json!({"entities": [{"type": "mention", "offset": 5, "length": 5, "target_type": "member", "target_id": wren}]}),
    );
    let count_int_wren: i64 = w
        .c
        .query_row(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
            rusqlite::params![&a, &m_int_wren],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count_int_wren, 1);

    let at = w.at();
    let m_int_gone = w.say_at(
        &a,
        &home,
        &ch_int,
        &[&other],
        "note @gone",
        at,
        json!({"entities": [{"type": "mention", "offset": 5, "length": 5, "target_type": "member", "target_id": gone}]}),
    );
    let count_int_gone: i64 = w
        .c
        .query_row(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
            rusqlite::params![&a, &m_int_gone],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count_int_gone, 0);
}

#[test]
fn search_context_cards_blobs_exclusions_and_message_audiences_follow_lineage() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let b_self = w.member(&b, "Bravo");
    let wren = w.member(&a, "Wren");
    let ember = w.member(&a, "Ember");
    let gone = w.member(&a, "Gone");
    let other = w.member(&a, "Other");

    let shared = w.space(&a, "shared", "Room");
    w.join(&a, &shared, &b);
    let ch = w.channel(&a, &shared, "text", "general", json!({}));
    let ch_ex = w.channel(&a, &shared, "text", "excluded", json!({}));

    let m_pub = w.say(&a, &shared, &ch, &[&other], "public anchor");
    let at = w.at();
    let m_wren_aside = w.say_at(
        &a,
        &shared,
        &ch,
        &[&wren],
        "aside_for_wren_kw",
        at,
        json!({"visibility": {"mode": "members", "member_ids": [wren]}}),
    );
    let at = w.at();
    let m_gone_aside = w.say_at(
        &a,
        &shared,
        &ch,
        &[&gone],
        "aside_for_gone_kw",
        at,
        json!({"visibility": {"mode": "members", "member_ids": [gone]}}),
    );
    let m_ex = w.say(&b, &shared, &ch_ex, &[&b_self], "excluded_room_kw");

    w.pref(&a, &format!("chat_exclude:{ch_ex}"), json!([wren, gone]));
    let t_eff = w.at();
    create_remap(
        &mut w,
        &a,
        t_eff,
        None,
        json!([remap_entry("e1", &[&wren], &[&ember], "replaced"), remap_entry("e2", &[&gone], &[], "ended"),]),
    );

    let pa = Principal::owner(&a);

    // Ember fronts: sees wren's aside (in CurrentView, neighbor, and SQL search), never sees gone's aside,
    // and is excluded from ch_ex!
    w.legacy_switch(&a, json!([World::entry("front", &ember)]));
    let now = w.at();
    let mut cv = CurrentView::new_at(&w.c, &pa, now).unwrap();
    assert!(cv.message(&m_wren_aside).unwrap(), "ember reads wren's members aside");
    assert!(!cv.message(&m_gone_aside).unwrap(), "ended member's aside readable by nobody");
    assert!(!cv.channel_visible(&ch_ex).unwrap(), "exclusion on wren follows ember");
    assert!(!cv.message(&m_ex).unwrap());
    let anchor = cv.card(&m_pub).unwrap().unwrap();
    let next = cv.neighbor(&anchor, true).unwrap();
    assert_eq!(next.as_ref().and_then(|v| v["id"].as_str()), Some(m_wren_aside.as_str()));

    let q_wren =
        search::messages(&w.c, &pa, &MessageQuery { q: "aside_for_wren_kw".into(), ..Default::default() }).unwrap();
    assert_eq!(q_wren["items"].as_array().unwrap().len(), 1);
    let q_gone =
        search::messages(&w.c, &pa, &MessageQuery { q: "aside_for_gone_kw".into(), ..Default::default() }).unwrap();
    assert_eq!(q_gone["items"].as_array().unwrap().len(), 0);
    let q_ex =
        search::messages(&w.c, &pa, &MessageQuery { q: "excluded_room_kw".into(), ..Default::default() }).unwrap();
    assert_eq!(q_ex["items"].as_array().unwrap().len(), 0);

    // Exclusion on wren blocks ember from speaking in ch_ex; other can speak (gone's exclusion dropped).
    let scope = format!("space:{shared}");
    let mid = w.id();
    assert!(
        w.refused(&a, "message.send", &scope, &mid, json!({"channel_id": ch_ex, "authors": [ember], "text": "nope"}))
            .contains("closed to some of your members")
    );
    w.say(&a, &shared, &ch_ex, &[&other], "other allowed");

    // Other fronts: ch_ex is visible (gone's exclusion dropped, ember isn't fronting), wren's aside hidden.
    w.legacy_switch(&a, json!([World::entry("front", &other)]));
    let now = w.at();
    let mut cv = CurrentView::new_at(&w.c, &pa, now).unwrap();
    assert!(!cv.message(&m_wren_aside).unwrap());
    assert!(!cv.message(&m_gone_aside).unwrap());
    assert!(cv.channel_visible(&ch_ex).unwrap());
    assert!(cv.message(&m_ex).unwrap());
}

#[test]
fn sticky_speakers_inherit_through_lineage_in_messages_send() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let wren = w.member(&a, "Wren");
    let ember = w.member(&a, "Ember");
    let moss = w.member(&a, "Moss");
    let fern = w.member(&a, "Fern");
    let ivy = w.member(&a, "Ivy");
    let gone = w.member(&a, "Gone");
    let other = w.member(&a, "Other");
    w.legacy_switch(&a, json!([World::entry("front", &other)]));

    let home = internal(&mut w, &a);
    let ch1 = w.channel(&a, &home, "text", "c1", json!({}));
    let ch2 = w.channel(&a, &home, "text", "c2", json!({}));
    let ch3 = w.channel(&a, &home, "text", "c3", json!({}));

    w.pref(&a, &format!("autoproxy:{ch1}"), json!({"mode": "member", "member": wren}));
    w.pref(&a, &format!("autoproxy:{ch2}"), json!({"mode": "member", "member": moss}));
    w.pref(&a, &format!("autoproxy:{ch3}"), json!({"mode": "member", "member": gone}));

    let t_eff = w.at();
    create_remap(
        &mut w,
        &a,
        t_eff,
        None,
        json!([
            remap_entry("e1", &[&wren], &[&ember], "replaced"),
            remap_entry("e2", &[&moss], &[&fern, &ivy], "replaced"),
            remap_entry("e3", &[&gone], &[], "ended"),
        ]),
    );

    let pa = Principal::owner(&a);
    let send_default = |w: &mut World, ch: &str| -> Vec<String> {
        let now = w.at();
        let acc = messages::send(&w.c, &pa, ch, &messages::MessageIn { text: "hi".into(), ..Default::default() }, now)
            .unwrap()
            .expect("accepted");
        acc.op.payload["authors"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
    };

    assert_eq!(send_default(&mut w, &ch1), vec![ember.clone()], "replaced sticky speaker resolves to heir");
    // D-103 (I3f r2, Fox M1, Astra 1): the default is one speaker, the first; a split sticky
    // member speaks as its first heir, never as all of them (authors are permanent, D-227)
    assert_eq!(send_default(&mut w, &ch2), vec![fern.clone()], "split sticky speaker: the first heir only");
    assert_eq!(send_default(&mut w, &ch3), vec![other.clone()], "ended sticky speaker falls back to front");

    // `members` mode with no remap: the first chosen speaker alone, not every room speaker
    let kai = w.member(&a, "Kai");
    let robin = w.member(&a, "Robin");
    let left = w.member(&a, "Left");
    let ch4 = w.channel(&a, &home, "text", "c4", json!({}));
    w.pref(&a, &format!("autoproxy:{ch4}"), json!({"mode": "members", "members": [&robin, &kai]}));
    assert_eq!(send_default(&mut w, &ch4), vec![robin.clone()], "members mode: the first chosen speaker");
    // an unavailable first choice (deleted) gives way to the next one we may write as
    let ch5 = w.channel(&a, &home, "text", "c5", json!({}));
    w.pref(&a, &format!("autoproxy:{ch5}"), json!({"mode": "members", "members": [&left, &kai]}));
    w.delete(&a, &left);
    assert_eq!(send_default(&mut w, &ch5), vec![kai.clone()], "members mode: the first we may write as");
    // `members` naming a remapped member speaks as its heir, once
    let ch6 = w.channel(&a, &home, "text", "c6", json!({}));
    w.pref(&a, &format!("autoproxy:{ch6}"), json!({"mode": "members", "members": [&moss, &kai]}));
    assert_eq!(send_default(&mut w, &ch6), vec![fern.clone()], "members mode through lineage");
    // `off` names nobody (D-074): the API asks for authors instead of guessing
    let ch7 = w.channel(&a, &home, "text", "c7", json!({}));
    w.pref(&a, &format!("autoproxy:{ch7}"), json!({"mode": "off"}));
    let now = w.at();
    let e = messages::send(&w.c, &pa, &ch7, &messages::MessageIn { text: "hi".into(), ..Default::default() }, now)
        .unwrap_err();
    assert!(e.to_string().contains("say who writes it"), "{e}");
    // `latch`: the authors of our latest message here, read through lineage
    let ch8 = w.channel(&a, &home, "text", "c8", json!({}));
    w.say(&a, &home, &ch8, &[&wren], "before");
    w.pref(&a, &format!("autoproxy:{ch8}"), json!({"mode": "latch"}));
    assert_eq!(send_default(&mut w, &ch8), vec![ember], "latch through lineage");
    // I3f r3 (Astra r2 2): an ended first choice (its member row still live) gives way to the next
    // choice with a live heir; the front speaks only once every choice is exhausted (D-103)
    let ch9 = w.channel(&a, &home, "text", "c9", json!({}));
    w.pref(&a, &format!("autoproxy:{ch9}"), json!({"mode": "members", "members": [&gone, &kai]}));
    assert_eq!(send_default(&mut w, &ch9), vec![kai.clone()], "members mode: the next choice, not the front");
    let ch10 = w.channel(&a, &home, "text", "c10", json!({}));
    w.pref(&a, &format!("autoproxy:{ch10}"), json!({"mode": "members", "members": [&gone]}));
    assert_eq!(send_default(&mut w, &ch10), vec![other.clone()], "every choice exhausted: the front");
    // a swapped choice is read through lineage once: SwapA's choice speaks as SwapB
    let (swap_a, swap_b) = (w.member(&a, "SwapA"), w.member(&a, "SwapB"));
    let t = w.at();
    create_remap(
        &mut w,
        &a,
        t,
        None,
        json!([
            remap_entry("sa", &[&swap_a], &[&swap_b], "replaced"),
            remap_entry("sb", &[&swap_b], &[&swap_a], "replaced"),
        ]),
    );
    let ch11 = w.channel(&a, &home, "text", "c11", json!({}));
    w.pref(&a, &format!("autoproxy:{ch11}"), json!({"mode": "members", "members": [&swap_a, &kai]}));
    assert_eq!(send_default(&mut w, &ch11), vec![swap_b], "a swapped choice is mapped once");
}

/// I3f r2 (Fox H1, Astra 2): a recorded speaker is read through lineage (`Current` at the write's
/// `now`, §4.11) before the D-098 and D-264 speaker rules judge it. The heir edits and un-reacts the
/// old member's records, an unsynced device's old-id send is the heir's, a live choice after a swap
/// is not mapped a second time, and a hard exclusion follows the excluded member onto every heir.
#[test]
fn recorded_speakers_read_through_lineage_for_edits_reactions_old_ids_swaps_and_exclusions() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let b_self = w.member(&b, "Bravo");
    let wren = w.member(&a, "Wren");
    let ember = w.member(&a, "Ember");
    let other = w.member(&a, "Other");
    let gone = w.member(&a, "Gone");
    let swap_a = w.member(&a, "SwapA");
    let swap_b = w.member(&a, "SwapB");

    let (space, _general) = dm(&mut w, &a, &b);
    let scope = format!("space:{space}");
    let ch = w.private_channel(&a, &space, "Kept", &[&wren, &gone]);
    let ch_swap = w.private_channel(&a, &space, "SwapKept", &[&swap_a]);
    let shared = w.space(&a, "shared", "Room");
    w.join(&a, &shared, &b);
    let shared_scope = format!("space:{shared}");
    let ch_ex = w.channel(&a, &shared, "text", "excluded", json!({}));
    w.pref(&a, &format!("chat_exclude:{ch_ex}"), json!([wren]));

    // before the remap: Wren writes and reacts in the kept chat
    let old = w.say(&a, &space, &ch, &[&wren], "before the remap");
    let react = w.id();
    let reaction = json!({"target_type": "message", "target_id": old, "emoji": "✨", "member_id": wren});
    w.op(&a, "reaction.add", &scope, &react, reaction.clone());
    let peer = w.say(&b, &space, &ch, &[&b_self], "peer");

    let t = w.at();
    create_remap(
        &mut w,
        &a,
        t,
        None,
        json!([
            remap_entry("e1", &[&wren], &[&ember], "replaced"),
            remap_entry("e2", &[&gone], &[], "ended"),
            remap_entry("e3", &[&swap_a], &[&swap_b], "replaced"),
            remap_entry("e4", &[&swap_b], &[&swap_a], "replaced"),
        ]),
    );

    // the heir edits the message recorded as Wren (the fold keeps the creating op's authors, D-227)
    w.op(&a, "message.edit", &scope, &old, json!({"text": "edited by the heir", "entities": []}));
    // and removes the reaction recorded as Wren
    w.op(&a, "reaction.remove", &scope, &react, reaction);
    // a device that had not seen the remap sends as Wren: stored unchanged, read as Ember (§4.11)
    let offline = w.id();
    w.op(&a, "message.send", &scope, &offline, json!({"channel_id": ch, "authors": [wren], "text": "offline"}));
    // a reaction from that device, as Wren, on the peer's message
    let r2 = w.id();
    w.op(
        &a,
        "reaction.add",
        &scope,
        &r2,
        json!({"target_type": "message", "target_id": peer, "emoji": "✨", "member_id": wren}),
    );
    // the heir speaks as itself; a member outside the kept set and the ended one still cannot
    w.say(&a, &space, &ch, &[&ember], "ember");
    for speaker in [&other, &gone] {
        let mid = w.id();
        assert_eq!(
            w.refused(&a, "message.send", &scope, &mid, json!({"channel_id": ch, "authors": [speaker], "text": "no"})),
            D098_REFUSAL
        );
    }
    // a segment by a member outside the kept set is refused even beside an allowed author
    let mid = w.id();
    assert_eq!(
        w.refused(
            &a,
            "message.send",
            &scope,
            &mid,
            json!({"channel_id": ch, "authors": [wren, other], "text": "ab",
                   "segments": [{"offset": 0, "length": 1, "authors": [wren]}, {"offset": 1, "length": 1, "authors": [other]}]})
        ),
        D098_REFUSAL
    );

    // a swap: the live choice (SwapB, who now holds SwapA's chat) is not mapped a second time,
    // and an old device's SwapA reads as SwapB
    w.say(&a, &space, &ch_swap, &[&swap_b], "live choice after the swap");
    w.say(&a, &space, &ch_swap, &[&swap_a], "old device after the swap");

    // Astra 2: Wren is excluded from a shared room; the exclusion moved to Ember, and an offline
    // send recorded as Wren reads as Ember, so it is refused too; Other still speaks
    for speaker in [&wren, &ember] {
        let mid = w.id();
        assert!(
            w.refused(
                &a,
                "message.send",
                &shared_scope,
                &mid,
                json!({"channel_id": ch_ex, "authors": [speaker], "text": "no"})
            )
            .contains("closed to some of your members"),
            "{speaker} is excluded through lineage"
        );
    }
    w.say(&a, &shared, &ch_ex, &[&other], "other speaks");
}

/// I3f r2 (Astra 3): `@front` after a swap is read through lineage once. A fronts, A ↔ B swap:
/// `@front` is B now, under B's own rule; resolving it twice would read A's rule instead.
#[test]
fn front_mentions_after_a_swap_resolve_once_under_the_heirs_rule() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let swap_a = w.member(&a, "SwapA");
    let swap_b = w.member(&a, "SwapB");
    let writer = w.member(&a, "Writer");
    let home = internal(&mut w, &a);
    let room = w.channel(&a, &home, "text", "notes", json!({}));
    w.legacy_switch(&a, json!([World::entry("front", &swap_a)]));
    let t = w.at();
    create_remap(
        &mut w,
        &a,
        t,
        None,
        json!([
            remap_entry("e1", &[&swap_a], &[&swap_b], "replaced"),
            remap_entry("e2", &[&swap_b], &[&swap_a], "replaced"),
        ]),
    );
    let pings = |w: &mut World| -> i64 {
        let at = w.at();
        let m = w.say_at(&a, &home, &room, &[&writer], "@front", at, json!({"entities": [World::mention_front(None)]}));
        w.count(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
            &[&a, &m],
        )
    };
    // `@front` is SwapB (SwapA reads as SwapB): SwapB's own rule says never
    w.pref(&a, &format!("notify_member:{swap_a}"), json!({"mentions": "always"}));
    w.pref(&a, &format!("notify_member:{swap_b}"), json!({"mentions": "never"}));
    assert_eq!(pings(&mut w), 0, "a muted heir must not ring through the other side of the swap");
    // and the other way round
    w.pref(&a, &format!("notify_member:{swap_a}"), json!({"mentions": "never"}));
    w.pref(&a, &format!("notify_member:{swap_b}"), json!({"mentions": "always"}));
    assert_eq!(pings(&mut w), 1, "the heir's own rule rings");
}

/// I3f r2 (Astra 4, IDENTITY §5.8): an offline DM is judged at its written time as one decision:
/// the kept set, who fronted and the `notify_member:` rules, all read at the message's time, across
/// a remap's start and across a bounded remap's `until_at`. The current policy only suppresses (a
/// closed chat). A configured account's front is its pool at that time (here Other has taken it
/// since); a legacy account keeps IDENTITY §2's compatibility rule (the rows open now, Wren still
/// fronting), read through lineage at the message's time like the rest.
#[test]
fn an_offline_dm_is_judged_at_its_written_time_across_remap_boundaries() {
    for configured in [false, true] {
        for bounded in [false, true] {
            let label = format!("configured={configured} bounded={bounded}");
            let mut w = World::new();
            w.enable_ident2();
            let a = w.account("system", "alpha");
            let b = w.account("person", "bravo");
            let b_self = w.member(&b, "Bravo");
            let wren = w.member(&a, "Wren");
            let ember = w.member(&a, "Ember");
            let other = w.member(&a, "Other");
            // a configured account's front moves on to Other after the message is written; a
            // legacy one stays on Wren (its fallback reads the rows open now)
            let switch_to = |w: &mut World, m: &str, at: i64| {
                if configured {
                    w.named_switch_at(&a, &a, json!([World::named_entry("front", m)]), at);
                } else if m == wren {
                    w.legacy_switch_at(&a, json!([World::entry("front", m)]), at);
                }
            };
            if configured {
                w.define(&a, &a, json!({"name": "Body"}));
            }
            let t = w.at();
            switch_to(&mut w, &wren, t);
            let (space, _general) = dm(&mut w, &a, &b);
            let ch = w.private_channel(&a, &space, "Kept", &[&wren]);
            let (written, now) = if bounded {
                // written while Wren reads as Ember, delivered after `until_at`
                let t1 = w.at();
                let t2 = t1 + 50_000;
                create_remap(&mut w, &a, t1, Some(t2), json!([remap_entry("e", &[&wren], &[&ember], "replaced")]));
                let written = w.at();
                switch_to(&mut w, &other, t2 + 5_000);
                (written, t2 + 10_000)
            } else {
                // written before Wren → Ember, delivered after it
                let written = w.at();
                let t1 = w.at();
                create_remap(&mut w, &a, t1, None, json!([remap_entry("e", &[&wren], &[&ember], "replaced")]));
                let sw = w.at();
                switch_to(&mut w, &other, sw);
                (written, w.at())
            };
            let m = w.say_late(&b, &space, &ch, &[&b_self], "offline", written, now);
            let n = w.count(
                "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND kind = 'member_dm'
                   AND json_extract(payload, '$.message_id') = ?2",
                &[&a, &m],
            );
            assert_eq!(n, 1, "{label}: the kept member fronted when it was written");
        }
    }
}

/// I3f r3 (Astra r2 3): a message written while its chat was closed for us (the only kept member
/// ended, bounded, no maintainer) and synced after `until_at` queues no member DM, though the chat
/// is kept to that member again now: the decision at the message's time does not borrow today's
/// kept list.
#[test]
fn a_message_written_inside_a_bounded_ending_queues_no_member_dm_after_it() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let b_self = w.member(&b, "Bravo");
    let wren = w.member(&a, "Wren");
    w.pref(&a, &format!("notify_member:{wren}"), json!({"dms": "always"}));
    let (space, _general) = dm(&mut w, &a, &b);
    let ch = w.private_channel(&a, &space, "Kept", &[&wren]);
    let t1 = w.at();
    let t2 = t1 + 50_000;
    create_remap(&mut w, &a, t1, Some(t2), json!([remap_entry("end", &[&wren], &[], "ended")]));
    let written = w.at();
    let count = |w: &World, m: &String| {
        w.count(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1
               AND json_extract(payload, '$.message_id') = ?2",
            &[&a, &m],
        )
    };
    let inside = w.say_late(&b, &space, &ch, &[&b_self], "written while closed", written, t2 + 10_000);
    assert_eq!(count(&w, &inside), 0, "closed at its time: no alert, not today's kept member's");
    // the control: one written after the ending, under the same rule, pings
    let after = w.say_late(&b, &space, &ch, &[&b_self], "written after", t2 + 11_000, t2 + 12_000);
    assert_eq!(count(&w, &after), 1, "kept to Wren again: Wren's always rule pings");
}

/// I3f r2 (Astra 5): "reply as the mentioned member" in an open room is chosen again at delivery,
/// from the original mention and authors through the same helper as at enqueue: a member replaced
/// before delivery is replied as by its heir, an ended one by nobody, a reversal gives it back.
#[test]
fn a_queued_inline_reply_speaker_is_chosen_again_at_delivery() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let b_self = w.member(&b, "Bravo");
    let wren = w.member(&a, "Wren");
    let ember = w.member(&a, "Ember");
    let other = w.member(&a, "Other");
    let shared = w.space(&a, "shared", "Club");
    w.join(&a, &shared, &b);
    let ch = w.channel(&a, &shared, "text", "general", json!({}));
    w.pref(&a, "notify_chat", json!({"reply_as_mentioned": true}));
    w.legacy_switch(&a, json!([World::entry("front", &other)]));

    let mention = |w: &mut World, members: &[&str]| -> String {
        let at = w.at();
        let entities: Vec<Value> = members.iter().map(|m| World::mention(m)).collect();
        w.say_at(&b, &shared, &ch, &[&b_self], "hey", at, json!({ "entities": entities }))
    };
    let reply_as = |w: &World, m: &str| -> Option<String> {
        let raw: String = w
            .c
            .query_row(
                "SELECT payload FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
                rusqlite::params![&a, m],
                |r| r.get(0),
            )
            .unwrap();
        serde_json::from_str::<Value>(&raw).unwrap()["reply_as"].as_str().map(str::to_string)
    };

    // queued as Wren, Wren → Ember before delivery: Ember replies
    let m1 = mention(&mut w, &[&wren]);
    assert_eq!(reply_as(&w, &m1).as_deref(), Some(wren.as_str()));
    let t = w.at();
    let r1 = create_remap(&mut w, &a, t, None, json!([remap_entry("e1", &[&wren], &[&ember], "replaced")]));
    let now = w.at();
    activity::process_due(&w.c, now).unwrap();
    assert_eq!(reply_as(&w, &m1).as_deref(), Some(ember.as_str()), "the heir replies");

    // queued as Ember (Wren read through lineage), then Ember ended: nobody to reply as
    let m2 = mention(&mut w, &[&wren]);
    assert_eq!(reply_as(&w, &m2).as_deref(), Some(ember.as_str()));
    let t = w.at();
    let r2 = create_remap(&mut w, &a, t, None, json!([remap_entry("e2", &[&ember], &[], "ended")]));
    let now = w.at();
    activity::process_due(&w.c, now).unwrap();
    assert_eq!(reply_as(&w, &m2), None, "an ended member replies as nobody");

    // queued while both remaps apply (Wren has no heir, so Other, named second, replies), then
    // both reversed: Wren, named first, replies again
    let m3 = mention(&mut w, &[&wren, &other]);
    assert_eq!(reply_as(&w, &m3).as_deref(), Some(other.as_str()));
    reverse_remap(&mut w, &a, &r2, true);
    reverse_remap(&mut w, &a, &r1, true);
    let now = w.at();
    activity::process_due(&w.c, now).unwrap();
    assert_eq!(reply_as(&w, &m3).as_deref(), Some(wren.as_str()), "a reversal gives the reply back");
}

/// I3f r3 (Astra r2 4, IDENTITY §4.4): a mention suggests a reply member only when it maps to
/// exactly one active heir that is not an author and may speak. A split into two such heirs
/// suggests nobody; a single heir is suggested; a split where one heir is archived suggests the
/// other. (Author exclusion needs one of our members to write the message, and our own messages
/// queue us nothing; core's unit test covers it.)
#[test]
fn reply_as_needs_one_unique_eligible_heir_per_mention() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let b_self = w.member(&b, "Bravo");
    let (moss, fern, ivy) = (w.member(&a, "Moss"), w.member(&a, "Fern"), w.member(&a, "Ivy"));
    let (sky, cloud, rain) = (w.member(&a, "Sky"), w.member(&a, "Cloud"), w.member(&a, "Rain"));
    let (wren, ember, ash) = (w.member(&a, "Wren"), w.member(&a, "Ember"), w.member(&a, "Ash"));
    let other = w.member(&a, "Other");
    let shared = w.space(&a, "shared", "Club");
    w.join(&a, &shared, &b);
    let ch = w.channel(&a, &shared, "text", "general", json!({}));
    w.pref(&a, "notify_chat", json!({"reply_as_mentioned": true}));
    w.legacy_switch(&a, json!([World::entry("front", &other)]));
    let t = w.at();
    create_remap(
        &mut w,
        &a,
        t,
        None,
        json!([
            remap_entry("two", &[&moss], &[&fern, &ivy], "replaced"),
            remap_entry("one", &[&sky], &[&rain], "replaced"),
            remap_entry("archived", &[&wren], &[&ember, &ash], "replaced"),
        ]),
    );
    w.archive(&a, &ash);
    use rusqlite::OptionalExtension;
    let reply_as = |w: &mut World, writer: &str, authors: &[&str], mentioned: &str| -> Option<String> {
        let at = w.at();
        let entities = json!([World::mention(mentioned)]);
        let m = w.say_at(writer, &shared, &ch, authors, "hey", at, json!({ "entities": entities }));
        let raw: Option<String> = w
            .c
            .query_row(
                "SELECT payload FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
                rusqlite::params![&a, &m],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        let payload: Value = serde_json::from_str(raw.as_deref()?).unwrap();
        payload["reply_as"].as_str().map(str::to_string)
    };
    assert_eq!(reply_as(&mut w, &b, &[&b_self], &moss), None, "two eligible heirs: no suggestion");
    assert_eq!(reply_as(&mut w, &b, &[&b_self], &sky), Some(rain), "one eligible heir is suggested");
    // a split whose heirs include an archived one: Cloud mentioned directly is the only active heir
    assert_eq!(reply_as(&mut w, &b, &[&b_self], &cloud), Some(cloud), "unremapped: the member itself");
    assert_eq!(reply_as(&mut w, &b, &[&b_self], &wren), Some(ember), "an archived heir is not eligible");
}

/// I3f r3 (Astra r2 5): at delivery the reply-as suggestion of an open chat is derived only from
/// the original message while `reply_as_mentioned` is on, and cleared when it is turned off: the
/// queued id is never resolved again (under a swap A ↔ B that would turn B back into A).
#[test]
fn reply_as_at_delivery_follows_the_pref_and_the_original_mention_only() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let b_self = w.member(&b, "Bravo");
    let (swap_a, swap_b) = (w.member(&a, "SwapA"), w.member(&a, "SwapB"));
    let other = w.member(&a, "Other");
    let shared = w.space(&a, "shared", "Club");
    w.join(&a, &shared, &b);
    let ch = w.channel(&a, &shared, "text", "general", json!({}));
    w.pref(&a, "notify_chat", json!({"reply_as_mentioned": true}));
    w.legacy_switch(&a, json!([World::entry("front", &other)]));
    let t = w.at();
    create_remap(
        &mut w,
        &a,
        t,
        None,
        json!([
            remap_entry("sa", &[&swap_a], &[&swap_b], "replaced"),
            remap_entry("sb", &[&swap_b], &[&swap_a], "replaced"),
        ]),
    );
    let mention = |w: &mut World| -> String {
        let at = w.at();
        w.say_at(&b, &shared, &ch, &[&b_self], "hey", at, json!({ "entities": [World::mention(&swap_a)] }))
    };
    let reply_as = |w: &World, m: &str| -> Option<String> {
        let raw: String = w
            .c
            .query_row(
                "SELECT payload FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
                rusqlite::params![&a, m],
                |r| r.get(0),
            )
            .unwrap();
        serde_json::from_str::<Value>(&raw).unwrap()["reply_as"].as_str().map(str::to_string)
    };
    // on throughout: SwapA's mention reads as SwapB when queued and still at delivery
    let m1 = mention(&mut w);
    assert_eq!(reply_as(&w, &m1).as_deref(), Some(swap_b.as_str()), "SwapA's mention reads as SwapB");
    let now = w.at();
    activity::process_due(&w.c, now).unwrap();
    assert_eq!(reply_as(&w, &m1).as_deref(), Some(swap_b.as_str()), "still SwapB at delivery, not mapped back");
    // queued while on, turned off before delivery: no suggestion
    let m2 = mention(&mut w);
    assert_eq!(reply_as(&w, &m2).as_deref(), Some(swap_b.as_str()));
    w.pref(&a, "notify_chat", json!({"reply_as_mentioned": false}));
    let now = w.at();
    activity::process_due(&w.c, now).unwrap();
    assert_eq!(reply_as(&w, &m2), None, "turned off while queued: no suggestion");
}

/// I3f r3 (Astra r2 6): one notification decision asks SQL for an account's remaps once, not once
/// per mention target: a group mention reaching 3 or 12 of our members (none with a rule of its
/// own, so each falls back through lineage) costs the same few probes.
#[test]
fn a_group_mention_asks_for_remaps_once_per_account_not_per_target() {
    use chorus_server::access::identity::lineage_probes_on_this_thread;
    let probes = |n: usize| -> u64 {
        let mut w = World::new();
        w.enable_ident2();
        let a = w.account("system", "alpha");
        let b = w.account("person", "bravo");
        let b_self = w.member(&b, "Bravo");
        let group = w.group(&a, "Choir", "group");
        for i in 0..n {
            let m = w.member(&a, &format!("Singer{i}"));
            w.group_member(&a, &group, &m);
        }
        let shared = w.space(&a, "shared", "Club");
        w.join(&a, &shared, &b);
        let ch = w.channel(&a, &shared, "text", "general", json!({}));
        let at = w.at();
        let before = lineage_probes_on_this_thread();
        let entities = json!({ "entities": [World::mention_group(&group)] });
        let m = w.say_at(&b, &shared, &ch, &[&b_self], "all of you", at, entities);
        let after = lineage_probes_on_this_thread();
        let queued = w.count(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
            &[&a, &m],
        );
        assert_eq!(queued, 1, "the group mention reaches alpha");
        after - before
    };
    let (few, many) = (probes(3), probes(12));
    assert_eq!(few, many, "probes do not grow with the targets ({few} for 3, {many} for 12)");
    assert!(many <= 4, "a handful per decision, got {many}");
}

/// I3f r2 (F8): a REST send decides everything at its own `now`, the reply target too. A chat kept
/// to Wren while Wren → Ember applies (until a bound that is long past by the wall clock): Ember
/// fronts, so at the send's `now` the chat and the message to reply to are there for us; by the
/// wall clock the remap is over, Wren is back and not fronting, and the chat is not.
#[test]
fn a_reply_target_is_judged_at_the_sends_now_not_the_wall_clock() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let b_self = w.member(&b, "Bravo");
    let wren = w.member(&a, "Wren");
    let ember = w.member(&a, "Ember");
    w.legacy_switch(&a, json!([World::entry("front", &ember)]));
    let (space, _general) = dm(&mut w, &a, &b);
    let ch = w.private_channel(&a, &space, "WrenDM", &[&wren]);
    let t = w.at();
    create_remap(&mut w, &a, t, Some(t + 3_600_000), json!([remap_entry("e1", &[&wren], &[&ember], "replaced")]));
    let target = w.say(&b, &space, &ch, &[&b_self], "for wren");
    let now = w.at();

    let pa = Principal::owner(&a);
    assert!(CurrentView::new_at(&w.c, &pa, now).unwrap().kept_chat_visible(&ch).unwrap());
    assert!(!CurrentView::new(&w.c, &pa).unwrap().kept_chat_visible(&ch).unwrap(), "over by the wall clock");
    let input = messages::MessageIn {
        text: "back to you".into(),
        authors: Some(vec![ember.clone()]),
        reply_to: Some(target.clone()),
        ..Default::default()
    };
    let sent = messages::send(&w.c, &pa, &ch, &input, now);
    assert!(matches!(sent, Ok(Some(_))), "the reply is judged when it is sent: {sent:?}");
}

/// The access reference's `find` (D-445) over this database's log: the definition REST and search
/// must agree with.
fn reference_find(w: &World, account: &str, message: &str, now: i64) -> bool {
    use chorus_core::access::reference as r;
    let ops = chorus_server::oplog::applied_after(&w.c, 0, usize::MAX).unwrap();
    let mut facts = r::Facts::default();
    let mut st = w.c.prepare("SELECT id, kind FROM account").unwrap();
    let rows = st.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))).unwrap();
    for (id, kind) in rows.map(Result::unwrap) {
        facts.accounts.insert(id.clone(), r::AccountRecord { id, kind, exists: true, ..Default::default() });
    }
    let world = r::World::from_log(&ops, &facts);
    r::can(&world, &r::Subject::owner(account, false), r::Action::Find, &r::Object::Message(message.into()), now)
        .is_allowed()
}

/// I3f r3 (Astra r2 1): the front handed to the kept-chat predicate is the account's access pool on
/// every path. With `identity.fronting_layers` = ["front"], a member who is only co-conscious keeps
/// no chat open, whether or not the account has ever had a remap (an unrelated remap, created and
/// reversed, used to switch REST and search between two fronts).
#[test]
fn the_kept_chat_front_is_the_access_pool_before_during_and_after_an_unrelated_remap() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let b_self = w.member(&b, "Bravo");
    let wren = w.member(&a, "Wren");
    let other = w.member(&a, "Other");
    let (x1, x2) = (w.member(&a, "X1"), w.member(&a, "X2"));
    w.pref(&a, "identity.fronting_layers", json!(["front"]));
    w.legacy_switch(&a, json!([World::entry("front", &other), World::entry("cocon", &wren)]));
    let (space, _) = dm(&mut w, &a, &b);
    let ch = w.private_channel(&a, &space, "WrenDM", &[&wren]);
    let msg = w.say(&b, &space, &ch, &[&b_self], "pool_parity_kw for wren");
    let pa = Principal::owner(&a);
    let answers = |w: &mut World| {
        let now = w.at();
        let mut view = CurrentView::new_at(&w.c, &pa, now).unwrap();
        let rest = (view.kept_chat_visible(&ch).unwrap(), view.message(&msg).unwrap());
        let found =
            search::messages(&w.c, &pa, &MessageQuery { q: "pool_parity_kw".into(), ..Default::default() }).unwrap();
        let search = !found["items"].as_array().unwrap().is_empty();
        (rest, search, reference_find(w, &a, &msg, now))
    };
    let hidden = ((false, false), false, false);
    assert_eq!(answers(&mut w), hidden, "before any remap");
    let t = w.at();
    let rid = create_remap(&mut w, &a, t, None, json!([remap_entry("u", &[&x1], &[&x2], "replaced")]));
    assert_eq!(answers(&mut w), hidden, "during an unrelated remap");
    reverse_remap(&mut w, &a, &rid, true);
    assert_eq!(answers(&mut w), hidden, "after it is reversed");
}

/// I3f r2 (F9): kept-chat access through a merge (two members → one), a split beyond the sticky
/// speaker (one → two: both heirs see and speak, either fronting opens it), and the reversal of an
/// `ended` remap, which gives the closed chat back.
#[test]
fn merged_split_and_reversed_ended_remaps_carry_kept_chat_access() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let ash = w.member(&a, "Ash");
    let birch = w.member(&a, "Birch");
    let cedar = w.member(&a, "Cedar");
    let dune = w.member(&a, "Dune");
    let elm = w.member(&a, "Elm");
    let fir = w.member(&a, "Fir");
    let gone = w.member(&a, "Gone");
    let (space, _) = dm(&mut w, &a, &b);
    let ch_ash = w.private_channel(&a, &space, "AshDM", &[&ash]);
    let ch_birch = w.private_channel(&a, &space, "BirchDM", &[&birch]);
    let ch_dune = w.private_channel(&a, &space, "DuneDM", &[&dune]);
    let ch_gone = w.private_channel(&a, &space, "GoneDM", &[&gone]);
    let t = w.at();
    create_remap(
        &mut w,
        &a,
        t,
        None,
        json!([
            remap_entry("merge", &[&ash, &birch], &[&cedar], "replaced"),
            remap_entry("split", &[&dune], &[&elm, &fir], "replaced"),
        ]),
    );
    let t = w.at();
    let ended = create_remap(&mut w, &a, t, None, json!([remap_entry("end", &[&gone], &[], "ended")]));
    let pa = Principal::owner(&a);
    let kept_to = |w: &World, ch: &str, now: i64| match identity::policy(&w.c, &a, ch, now).unwrap().kept {
        Kept::Members(m) => Some(m.as_slice().to_vec()),
        _ => None,
    };
    let send_as = |w: &mut World, ch: &str, who: &str| -> bool {
        let now = w.at();
        let input =
            messages::MessageIn { text: "hi".into(), authors: Some(vec![who.to_string()]), ..Default::default() };
        matches!(messages::send(&w.c, &pa, ch, &input, now), Ok(Some(_)))
    };
    let shown = |w: &mut World, ch: &str| -> bool {
        let now = w.at();
        let mut view = CurrentView::new_at(&w.c, &pa, now).unwrap();
        view.channel_visible(ch).unwrap() && view.kept_chat_visible(ch).unwrap()
    };

    // merged: Cedar holds both old chats and speaks in each
    w.legacy_switch(&a, json!([World::entry("front", &cedar)]));
    for ch in [&ch_ash, &ch_birch] {
        let now = w.at();
        assert_eq!(kept_to(&w, ch, now), Some(vec![cedar.clone()]));
        assert!(shown(&mut w, ch), "the merged heir sees each chat");
        assert!(send_as(&mut w, ch, &cedar), "and speaks in it");
    }
    assert!(!shown(&mut w, &ch_dune), "Cedar does not hold Dune's chat");

    // split beyond the sticky speaker: either heir fronting opens it, and both speak
    for (fronting, other) in [(&elm, &fir), (&fir, &elm)] {
        w.legacy_switch(&a, json!([World::entry("front", fronting)]));
        assert!(shown(&mut w, &ch_dune), "a split heir fronting opens the chat");
        assert!(send_as(&mut w, &ch_dune, fronting) && send_as(&mut w, &ch_dune, other), "both heirs speak");
        // a write recorded as Dune reads as its heirs (§4.11), so it stands; a bystander does not
        assert!(send_as(&mut w, &ch_dune, &dune));
        assert!(!send_as(&mut w, &ch_dune, &cedar), "Cedar is not Dune's heir");
        // with no author named, the default speaker is an heir the chat allows
        let now = w.at();
        let input = messages::MessageIn { text: "default".into(), ..Default::default() };
        let sent = messages::send(&w.c, &pa, &ch_dune, &input, now).unwrap().expect("sent");
        let author = sent.op.payload["authors"][0].as_str().unwrap_or_default().to_string();
        assert!(author == *elm || author == *fir, "default speaker {author} is a split heir");
    }

    // ended, then reversed: closed for us, then Gone's again
    w.legacy_switch(&a, json!([World::entry("front", &gone)]));
    let now = w.at();
    assert_eq!(identity::policy(&w.c, &a, &ch_gone, now).unwrap().kept, Kept::Closed);
    assert!(!shown(&mut w, &ch_gone));
    reverse_remap(&mut w, &a, &ended, true);
    let now = w.at();
    assert_eq!(kept_to(&w, &ch_gone, now), Some(vec![gone.clone()]));
    assert!(shown(&mut w, &ch_gone), "the reversal reopens the chat");
    assert!(send_as(&mut w, &ch_gone, &gone), "and Gone speaks there again");
}

/// I3f r2 (F6): an account with remaps pays for them once per remap revision on a thread, not per
/// message, per recipient or per request: a run of mentions fanned out reads the remap rows at most
/// once, a new revision (a reversal) once more, and a second `CurrentView` loads no `Config`.
#[test]
fn remaps_are_read_once_per_revision_and_views_use_the_warm_identity() {
    use chorus_server::access::identity::{lineage_loads_on_this_thread, loads_on_this_thread};
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let b_self = w.member(&b, "Bravo");
    let wren = w.member(&a, "Wren");
    let ember = w.member(&a, "Ember");
    let shared = w.space(&a, "shared", "Club");
    w.join(&a, &shared, &b);
    let room = w.channel(&a, &shared, "text", "general", json!({}));
    w.legacy_switch(&a, json!([World::entry("front", &ember)]));
    let (space, _) = dm(&mut w, &a, &b);
    let kept = w.private_channel(&a, &space, "WrenDM", &[&wren]);
    let t = w.at();
    let r1 = create_remap(&mut w, &a, t, None, json!([remap_entry("e1", &[&wren], &[&ember], "replaced")]));

    let mention = |w: &mut World| {
        let at = w.at();
        w.say_at(&b, &shared, &room, &[&b_self], "hey", at, json!({"entities": [World::mention(&wren)]}));
    };
    mention(&mut w);
    let before = lineage_loads_on_this_thread();
    for _ in 0..5 {
        mention(&mut w);
    }
    assert_eq!(lineage_loads_on_this_thread() - before, 0, "a warm revision is never read again");
    reverse_remap(&mut w, &a, &r1, true);
    let before = lineage_loads_on_this_thread();
    for _ in 0..5 {
        mention(&mut w);
    }
    assert!(lineage_loads_on_this_thread() - before <= 1, "a new revision is read once");

    let t = w.at();
    create_remap(&mut w, &a, t, None, json!([remap_entry("e2", &[&wren], &[&ember], "replaced")]));
    let pa = Principal::owner(&a);
    let now = w.at();
    let mut first = CurrentView::new_at(&w.c, &pa, now).unwrap();
    assert!(first.channel_visible(&kept).unwrap() && first.kept_chat_visible(&kept).unwrap(), "Ember holds it");
    let loads = (loads_on_this_thread(), lineage_loads_on_this_thread());
    let mut second = CurrentView::new_at(&w.c, &pa, now + 1).unwrap();
    assert!(second.channel_visible(&kept).unwrap() && second.kept_chat_visible(&kept).unwrap());
    assert_eq!((loads_on_this_thread(), lineage_loads_on_this_thread()), loads, "the second view loads nothing");
}

#[test]
fn identity_cache_stays_equal_to_cold_resolve_across_remaps_and_bounds() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let b = w.account("person", "bravo");
    let wren = w.member(&a, "Wren");
    let ember = w.member(&a, "Ember");
    let (space, _general) = dm(&mut w, &a, &b);
    let ch = w.private_channel(&a, &space, "Kept", &[&wren]);

    let check = |w: &World, at: i64, label: &str| {
        let cached = identity::policy(&w.c, &a, &ch, at).unwrap();
        let cold = identity::resolved(&w.c, &a, at, &ch).unwrap();
        assert_eq!(cached, cold, "cache disagreed with cold resolve at {label}");
        cached
    };

    let t0 = w.at();
    let p0 = check(&w, t0, "before any remap");
    assert!(p0.speakers.allows(Some(&wren)) && !p0.speakers.allows(Some(&ember)));

    // Bounded remap [t1, t2)
    let t1 = t0 + 100_000;
    let t2 = t1 + 100_000;
    let rm = create_remap(&mut w, &a, t1, Some(t2), json!([remap_entry("e1", &[&wren], &[&ember], "replaced")]));

    // Query before, during, and after the bounded window (and repeat in reverse order to exercise cache bounds!).
    for (at, expect_ember, label) in [
        (t1 - 1, false, "before t1"),
        (t1 + 10, true, "during [t1, t2)"),
        (t2, false, "at t2"),
        (t1 + 50, true, "during again"),
        (t1 - 10, false, "before again"),
    ] {
        let pol = check(&w, at, label);
        assert_eq!(pol.speakers.allows(Some(&ember)), expect_ember, "{label}");
        assert_eq!(pol.speakers.allows(Some(&wren)), !expect_ember, "{label}");
    }

    // Reverse, verify cache invalidates immediately.
    reverse_remap(&mut w, &a, &rm, true);
    let p_rev = check(&w, t1 + 10, "after reverse");
    assert!(p_rev.speakers.allows(Some(&wren)) && !p_rev.speakers.allows(Some(&ember)));

    // Un-reverse, verify cache invalidates again.
    reverse_remap(&mut w, &a, &rm, false);
    let p_unrev = check(&w, t1 + 10, "after un-reverse");
    assert!(p_unrev.speakers.allows(Some(&ember)) && !p_unrev.speakers.allows(Some(&wren)));
}

/// I3f r3 carry-over: when two merged ancestors carry conflicting `notify_member:` rules and the
/// heir has none of its own, `member_notify_rule` picks the first applicable ancestor in core's
/// `lineage::ancestors` order (from/entry order inside one remap, most-recent remap first across
/// remaps); once the heir sets its own rule, the heir wins over every ancestor.
#[test]
fn competing_merged_ancestor_notify_rules_follow_core_order_until_heir_overrides() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "alpha");
    let writer = w.member(&a, "Writer");
    let anc_first = w.member(&a, "AncFirst");
    let anc_second = w.member(&a, "AncSecond");
    let heir = w.member(&a, "Heir");
    let home = internal(&mut w, &a);
    let room = w.channel(&a, &home, "text", "notes", json!({}));

    w.legacy_switch(&a, json!([World::entry("front", &heir)]));
    w.pref(&a, &format!("notify_member:{anc_first}"), json!({"mentions": "never"}));
    w.pref(&a, &format!("notify_member:{anc_second}"), json!({"mentions": "always"}));

    let t = w.at();
    create_remap(&mut w, &a, t, None, json!([remap_entry("e1", &[&anc_first, &anc_second], &[&heir], "replaced")]));

    let ping = |w: &mut World| -> i64 {
        let at = w.at();
        let m = w.say_at(&a, &home, &room, &[&writer], "@front", at, json!({"entities": [World::mention_front(None)]}));
        w.count(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
            &[&a, &m],
        )
    };

    let at = w.at();
    assert_eq!(identity::member_notify_rule(&w.c, &a, &heir, "mentions", at).unwrap(), "never");
    assert_eq!(ping(&mut w), 0, "first merged ancestor in core order (`never`) wins over second (`always`)");

    // Reverse the conflicting values on the ancestors: now the first in core order is `always`.
    w.pref(&a, &format!("notify_member:{anc_first}"), json!({"mentions": "always"}));
    w.pref(&a, &format!("notify_member:{anc_second}"), json!({"mentions": "never"}));
    let at = w.at();
    assert_eq!(identity::member_notify_rule(&w.c, &a, &heir, "mentions", at).unwrap(), "always");
    assert_eq!(ping(&mut w), 1, "first merged ancestor in core order (`always`) wins over second (`never`)");

    // Once the heir sets its own rule, it overrides every merged ancestor.
    w.pref(&a, &format!("notify_member:{heir}"), json!({"mentions": "never"}));
    let at = w.at();
    assert_eq!(identity::member_notify_rule(&w.c, &a, &heir, "mentions", at).unwrap(), "never");
    assert_eq!(ping(&mut w), 0, "heir's own rule overrides competing merged ancestors");
}
