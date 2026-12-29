//! Fixture for the `identity_consumers_*` tests.
//!
//! `docs/IDENTITY.md` §2 lists every server call site that answers "who counts as whom, where,
//! when" and that a future resolver slice will replace. Those tests pin what the server does
//! today at each of them. This module is the database and op-log they share: an in-memory server
//! database driven through the **real ingest path** (`ingest::accept`), so every test goes
//! through the same validate → permission → project → notification steps the sync and HTTP
//! writes do, and the reads under test are the same functions the routes call.
//!
//! Times: every op gets `NOW + n * 1000` (or a time the caller names), so nothing here sleeps or
//! reads a clock. `due()` advances the notifier to far future time, as the existing tests do.
#![allow(dead_code)]

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::{db, ingest, notifier};
use rusqlite::Connection;
use serde_json::{Value, json};

/// The clock these tests write on: 2026-09-24 or so, well clear of zero.
pub const NOW: i64 = 1_790_000_000_000;

/// What the chat's own rules (`access::write::rules`) say to `op` by `account`, past validation and what the op names: a
/// shape that no device can push any more is still in old history, and they must judge it. A write is judged whole by
/// `ingest::accept`.
pub fn chat_rules(c: &Connection, account: &str, op: &Op) -> Option<String> {
    let denial = chorus_server::access::write::for_tests::write_decision(c, account, op, chorus_server::now_ms());
    denial.unwrap().map(|d| d.message)
}

pub struct World {
    pub c: Connection,
    /// Scratch ids a test creates once and looks up again (a space, a channel).
    pub memo: std::collections::HashMap<String, String>,
    /// Session capabilities stated on pushes: a current device's, every capability of this release
    /// (`sync::ENABLED_CAPS_FOR_RELEASE`). A test of an older device clears or narrows them.
    pub caps: Vec<String>,
    n: u32,
}

impl World {
    pub fn new() -> World {
        let mut c = db::open_memory().unwrap();
        db::migrate(&mut c).unwrap();
        let caps = chorus_core::sync::ENABLED_CAPS_FOR_RELEASE.iter().map(|c| c.to_string()).collect();
        World { c, memo: std::collections::HashMap::new(), caps, n: 0 }
    }

    /// State `ident2` on this world's pushes (for tests that keep writing after a remap).
    pub fn enable_ident2(&mut self) {
        let cap = chorus_core::sync::CAP_IDENT2.to_string();
        if !self.caps.contains(&cap) {
            self.caps.push(cap);
        }
    }

    /// A fresh unique id for anything a test names itself.
    pub fn id(&mut self) -> String {
        self.n += 1;
        new_id(NOW as u64 + u64::from(self.n), [self.n as u8; 10])
    }

    // ─── ops ────────────────────────────────────────────────────────────────

    #[allow(clippy::too_many_arguments)]
    fn op_at(&mut self, who: &str, device: &str, at: i64, kind: &str, scope: &str, entity: &str, payload: Value) -> Op {
        self.op_late(who, device, at, at, kind, scope, entity, payload)
    }

    /// An op written on the device at `at` that reaches the server only at `now` (an offline
    /// device catching up): its `occurred_at` is `at`, and the server judges it at `now`.
    #[allow(clippy::too_many_arguments)]
    pub fn op_late(
        &mut self,
        who: &str,
        device: &str,
        at: i64,
        now: i64,
        kind: &str,
        scope: &str,
        entity: &str,
        payload: Value,
    ) -> Op {
        self.n += 1;
        let o = Op {
            id: new_id(at as u64, [self.n as u8; 10]),
            kind: kind.into(),
            v: 1,
            scope: scope.into(),
            entity_id: Some(entity.into()),
            hlc: Hlc::new(at as u64, 0, self.n),
            device_at: at,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        };
        let s = ingest::Session {
            caps: self.caps.clone(),
            account_id: who.into(),
            device_id: device.into(),
            sample: ClockSample { server_time: now, mono: None, boot_id: None, offset_ms: 0 },
        };
        let (r, new) = ingest::accept(&self.c, &s, o, now, false).unwrap();
        assert!(r.error.is_none(), "{kind} by {who}: {:?}", r.error);
        new.expect("accepted").op
    }

    /// A message written at `at` on a device that had been offline, reaching the server at `now`.
    #[allow(clippy::too_many_arguments)]
    pub fn say_late(
        &mut self,
        writer: &str,
        space: &str,
        channel: &str,
        authors: &[&str],
        text: &str,
        at: i64,
        now: i64,
    ) -> String {
        let id = self.id();
        let scope = format!("space:{space}");
        let payload = json!({"channel_id": channel, "authors": authors, "text": text, "entities": []});
        self.op_late(writer, "phone", at, now, "message.send", &scope, &id, payload);
        id
    }

    /// The next timestamp, one tick past the last op.
    pub fn at(&mut self) -> i64 {
        self.n += 1;
        NOW + i64::from(self.n) * 1000
    }

    /// Push `kind` as `who` from their device and return the accepted op.
    pub fn op(&mut self, who: &str, kind: &str, scope: &str, entity: &str, payload: Value) -> Op {
        let at = self.at();
        self.op_at(who, "phone", at, kind, scope, entity, payload)
    }

    /// Push `kind` as `who`, expecting the server to refuse it, and return the refusal text.
    pub fn refused(&mut self, who: &str, kind: &str, scope: &str, entity: &str, payload: Value) -> String {
        self.refusal(who, kind, scope, entity, payload).1
    }

    /// Push `kind` as `who`, expecting the server to refuse it: the refusal's (code, text).
    pub fn refusal(&mut self, who: &str, kind: &str, scope: &str, entity: &str, payload: Value) -> (String, String) {
        self.n += 1;
        let at = self.at();
        let o = Op {
            id: new_id(at as u64, [0x7e; 10]),
            kind: kind.into(),
            v: 1,
            scope: scope.into(),
            entity_id: Some(entity.into()),
            hlc: Hlc::new(at as u64, 0, self.n),
            device_at: at,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        };
        let s = ingest::Session {
            caps: self.caps.clone(),
            account_id: who.into(),
            device_id: "phone".into(),
            sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
        };
        let (r, new) = ingest::accept(&self.c, &s, o, at, false).unwrap();
        assert!(new.is_none(), "{kind} was accepted");
        let e = r.error.expect("refused");
        (e.code, e.message)
    }

    /// Push `kind` as `who` at the version a device stamps on it (`op::patch_version`: v2 for a v2
    /// relation patch, v3 with an `"inherit"` reset): the accepted op, or the refusal's text.
    pub fn push(&mut self, who: &str, kind: &str, scope: &str, entity: &str, payload: Value) -> Result<Op, String> {
        let at = self.at();
        self.push_at(at, Hlc::new(at as u64, 0, self.n), who, kind, scope, entity, payload)
    }

    /// [`World::push`] with a clock of the caller's, so that a write can arrive after a newer one.
    pub fn push_hlc(
        &mut self,
        who: &str,
        kind: &str,
        scope: &str,
        entity: &str,
        payload: Value,
        hlc: Hlc,
    ) -> Result<Op, String> {
        let at = self.at();
        self.push_at(at, hlc, who, kind, scope, entity, payload)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_at(
        &mut self,
        at: i64,
        hlc: Hlc,
        who: &str,
        kind: &str,
        scope: &str,
        entity: &str,
        payload: Value,
    ) -> Result<Op, String> {
        let o = Op {
            id: new_id(at as u64, [self.n as u8; 10]),
            kind: kind.into(),
            v: chorus_core::op::patch_version(kind, &payload),
            scope: scope.into(),
            entity_id: Some(entity.into()),
            hlc,
            device_at: at,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        };
        let s = ingest::Session {
            caps: self.caps.clone(),
            account_id: who.into(),
            device_id: "phone".into(),
            sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
        };
        match ingest::accept(&self.c, &s, o, at, false).unwrap() {
            (_, Some(new)) => Ok(new.op),
            (r, None) => Err(r.error.map(|e| e.message).unwrap_or_default()),
        }
    }

    /// State every capability of this release (`sync::ENABLED_CAPS_FOR_RELEASE`) on this world's
    /// pushes, as a current device does.
    pub fn enable_release_caps(&mut self) {
        for cap in chorus_core::sync::ENABLED_CAPS_FOR_RELEASE {
            if !self.caps.iter().any(|c| c == cap) {
                self.caps.push(cap.to_string());
            }
        }
    }

    /// An op the server writes on the account's behalf (`follow.request`, special channels).
    pub fn server_op(&mut self, who: &str, kind: &str, scope: &str, entity: &str, payload: Value) -> Op {
        let at = self.at();
        ingest::server_op(&self.c, who, kind, scope, Some(entity), payload, at).unwrap().op
    }

    // ─── accounts and members ───────────────────────────────────────────────

    pub fn account(&mut self, kind: &str, handle: &str) -> String {
        let id = self.id();
        self.c
            .execute(
                "INSERT INTO account(id, kind, handle, created_at) VALUES (?1, ?2, ?3, 0)",
                [id.as_str(), kind, handle],
            )
            .unwrap();
        chorus_server::access::scope::grant(&self.c, &id, &format!("account:{id}")).unwrap();
        id
    }

    fn acct(&self, account: &str) -> String {
        format!("account:{account}")
    }

    pub fn member(&mut self, account: &str, name: &str) -> String {
        self.member_with(account, json!({"name": name}))
    }

    pub fn member_with(&mut self, account: &str, payload: Value) -> String {
        let id = self.id();
        let scope = self.acct(account);
        self.op(account, "member.create", &scope, &id, payload);
        id
    }

    pub fn archive(&mut self, account: &str, member: &str) {
        let scope = self.acct(account);
        self.op(account, "member.archive", &scope, member, json!({}));
    }

    pub fn delete(&mut self, account: &str, member: &str) {
        let scope = self.acct(account);
        self.op(account, "member.delete", &scope, member, json!({}));
    }

    pub fn group(&mut self, account: &str, name: &str, kind: &str) -> String {
        let id = self.id();
        let scope = self.acct(account);
        self.op(account, "group.create", &scope, &id, json!({"name": name, "kind": kind, "can_front": false}));
        id
    }

    pub fn group_member(&mut self, account: &str, group: &str, member: &str) {
        let scope = self.acct(account);
        self.op(account, "group.add_member", &scope, group, json!({"member_id": member}));
    }

    /// D-092: `member` is a subsystem whose parts are the present members of `group`.
    pub fn subsystem(&mut self, account: &str, member: &str, group: &str) {
        let scope = self.acct(account);
        let id = self.id();
        self.op(
            account,
            "pref.set",
            &scope,
            &id,
            json!({"device": "", "key": format!("member_subsystem:{member}"), "value": group}),
        );
    }

    pub fn subsystem_named(&mut self, account: &str, name: &str) -> (String, String) {
        let member = self.member(account, name);
        let group = self.group(account, name, "subsystem");
        self.subsystem(account, &member, &group);
        (member, group)
    }

    pub fn pref(&mut self, account: &str, key: &str, value: Value) {
        let scope = self.acct(account);
        let id = self.id();
        self.op(account, "pref.set", &scope, &id, json!({"device": "", "key": key, "value": value}));
    }

    /// A member's visibility and part audiences (`profiles::Viewer`).
    pub fn visible(&mut self, account: &str, member: &str, visibility: Value, parts: Value) {
        let scope = self.acct(account);
        self.op(account, "member.set", &scope, member, json!({"visibility": visibility, "field_visibility": parts}));
    }

    // ─── spaces, channels, messages ─────────────────────────────────────────

    /// A space owned by `owner`, who joins it; returns its id.
    pub fn space(&mut self, owner: &str, kind: &str, name: &str) -> String {
        let id = self.id();
        let scope = format!("space:{id}");
        chorus_server::access::scope::grant(&self.c, owner, &scope).unwrap();
        self.op(owner, "space.create", &scope, &id, json!({"kind": kind, "name": name}));
        self.op(owner, "space.join", &scope, &id, json!({"account_id": owner}));
        id
    }

    /// Bring another account into a space (the server grants it the scope, as `space.join` does).
    pub fn join(&mut self, writer: &str, space: &str, account: &str) {
        let scope = format!("space:{space}");
        chorus_server::access::scope::grant(&self.c, account, &scope).unwrap();
        self.op(writer, "space.join", &scope, space, json!({"account_id": account}));
    }

    pub fn channel(&mut self, writer: &str, space: &str, kind: &str, name: &str, mut extra: Value) -> String {
        let id = self.id();
        let scope = format!("space:{space}");
        extra["space_id"] = json!(space);
        extra["kind"] = json!(kind);
        extra["name"] = json!(name);
        self.op(writer, "channel.create", &scope, &id, extra);
        id
    }

    /// A private chat (D-098) kept to `member_ids`, in a DM space.
    pub fn private_channel(&mut self, writer: &str, space: &str, name: &str, member_ids: &[&str]) -> String {
        self.channel(writer, space, "member_dm", name, json!({"member_ids": member_ids}))
    }

    pub fn say(&mut self, writer: &str, space: &str, channel: &str, authors: &[&str], text: &str) -> String {
        let at = self.at();
        self.say_at(writer, space, channel, authors, text, at, json!({}))
    }

    /// A message written at `at` (its `occurred_at`), which is what `@front` and the fronting
    /// rules read.
    #[allow(clippy::too_many_arguments)]
    pub fn say_at(
        &mut self,
        writer: &str,
        space: &str,
        channel: &str,
        authors: &[&str],
        text: &str,
        at: i64,
        mut extra: Value,
    ) -> String {
        let id = self.id();
        let scope = format!("space:{space}");
        extra["channel_id"] = json!(channel);
        extra["authors"] = json!(authors);
        extra["text"] = json!(text);
        extra["entities"] = json!(extra.get("entities").cloned().unwrap_or(json!([])));
        self.op_at(writer, "phone", at, "message.send", &scope, &id, extra);
        id
    }

    pub fn mention(member: &str) -> Value {
        json!({"type": "mention", "target_type": "member", "target_id": member, "offset": 0, "length": 1})
    }

    /// A post written at `at`, by `authors` of `account`, readable by the server.
    pub fn post_at(&mut self, account: &str, authors: &[&str], text: &str, at: i64) -> String {
        let id = self.id();
        let scope = self.acct(account);
        let payload = json!({
            "kind": "entry",
            "text": text,
            "authors": authors,
            "visibility": {"mode": "server"},
        });
        self.op_at(account, "phone", at, "post.create", &scope, &id, payload);
        id
    }

    pub fn mention_group(group: &str) -> Value {
        json!({"type": "mention", "target_type": "group", "target_id": group, "offset": 0, "length": 1})
    }

    /// `@front`: at the time the message was written, in `account` (None: the author's).
    pub fn mention_front(account: Option<&str>) -> Value {
        match account {
            Some(a) => json!({"type": "mention", "target_type": "front", "target_id": a, "offset": 0, "length": 1}),
            None => json!({"type": "mention", "target_type": "front", "offset": 0, "length": 1}),
        }
    }

    // ─── fronts ─────────────────────────────────────────────────────────────

    /// A legacy switch: the unconfigured account's `front.switch` with `front`/`cocon`/`present`
    /// levels (the shape every account wrote before D-080).
    pub fn legacy_switch(&mut self, account: &str, entries: Value) -> Op {
        let scope = self.acct(account);
        let id = self.id();
        self.op(account, "front.switch", &scope, &id, json!({"entries": entries}))
    }

    /// A legacy switch written at `at`, so a message can be compared against it.
    pub fn legacy_switch_at(&mut self, account: &str, entries: Value, at: i64) -> Op {
        let scope = self.acct(account);
        let id = self.id();
        let entity = account.to_string();
        let _ = id;
        self.op_at(account, "phone", at, "front.switch", &scope, &entity, json!({"entries": entries}))
    }

    pub fn entry(level: &str, member: &str) -> Value {
        json!({"subject_type": "member", "subject_id": member, "level": level})
    }

    pub fn entry_primary(level: &str, member: &str) -> Value {
        json!({"subject_type": "member", "subject_id": member, "level": level, "is_primary": true})
    }

    /// Declare a named front (D-080). `front` is usually the account itself (Body).
    pub fn define(&mut self, account: &str, front: &str, payload: Value) {
        let scope = self.acct(account);
        self.op(account, "front.define", &scope, front, payload);
    }

    pub fn layer(&mut self, account: &str, layer_id: &str, name: &str, level: i32) {
        let scope = self.acct(account);
        let entity = account.to_string();
        self.op(account, "front.layer", &scope, &entity, json!({"layer_id": layer_id, "name": name, "level": level}));
    }

    /// A named switch (`front.change`, action `switch`) with `layer_id` entries.
    pub fn named_switch(&mut self, account: &str, front: &str, entries: Value) -> Op {
        let scope = self.acct(account);
        self.op(account, "front.change", &scope, front, json!({"action": "switch", "entries": entries}))
    }

    /// A named switch written at `at`.
    pub fn named_switch_at(&mut self, account: &str, front: &str, entries: Value, at: i64) -> Op {
        let scope = self.acct(account);
        self.op_at(account, "phone", at, "front.change", &scope, front, json!({"action": "switch", "entries": entries}))
    }

    pub fn named_entry(layer: &str, member: &str) -> Value {
        json!({"subject_type": "member", "subject_id": member, "layer_id": layer})
    }

    pub fn named_entry_primary(layer: &str, member: &str) -> Value {
        json!({"subject_type": "member", "subject_id": member, "layer_id": layer, "is_primary": true})
    }

    // ─── follows, buckets ───────────────────────────────────────────────────

    /// An active follow: `follower` follows `target` (both directions are separate calls).
    pub fn follow(&mut self, follower: &str, target: &str) -> String {
        let id = self.id();
        let scope = self.acct(target);
        self.server_op(
            target,
            "follow.request",
            &scope,
            &id,
            json!({"follower_account_id": follower, "target_account_id": target}),
        );
        self.server_op(target, "follow.accept", &scope, &id, json!({}));
        id
    }

    pub fn bucket(&mut self, owner: &str, name: &str, ceiling: Value) -> String {
        let id = self.id();
        let scope = self.acct(owner);
        self.op(owner, "bucket.set", &scope, &id, json!({"name": name, "ceiling": ceiling}));
        id
    }

    pub fn bucket_assign(&mut self, owner: &str, bucket: &str, follower: &str) {
        let scope = self.acct(owner);
        self.op(owner, "bucket.assign", &scope, bucket, json!({"follower_account_id": follower}));
    }

    /// The account's follower ceiling (what followers may see of its front).
    pub fn ceiling(&mut self, account: &str, ceiling: Value) {
        self.pref(account, "follow_ceiling", ceiling);
    }

    // ─── notifications ──────────────────────────────────────────────────────

    /// Run the notifier as the jobs loop does, far enough in the future that every planned
    /// reveal is due. Nothing sleeps: the tests name the time.
    pub fn due(&self) -> notifier::Processed {
        notifier::process_due(&self.c, NOW + 86_400_000).unwrap()
    }

    /// Notifications queued for `account` of `kind` (any state), newest last.
    pub fn queued(&self, account: &str, kind: &str) -> Vec<Value> {
        let mut st = self
            .c
            .prepare("SELECT payload FROM notification WHERE recipient_account_id = ?1 AND kind = ?2 ORDER BY created_at, id")
            .unwrap();
        let rows: Vec<String> = st.query_map([account, kind], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        rows.iter().map(|p| serde_json::from_str(p).unwrap()).collect()
    }

    /// The payload of the one notification of `kind` the last op queued, if any.
    pub fn last_of_kind(&self, account: &str, kind: &str) -> Option<Value> {
        self.queued(account, kind).pop()
    }

    pub fn count(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> i64 {
        self.c.query_row(sql, args, |r| r.get(0)).unwrap()
    }
}

/// A DM space between two accounts, with the DM's ordinary channel; the shape D-098 chats live in.
pub fn dm(w: &mut World, a: &str, b: &str) -> (String, String) {
    let space = w.space(a, "dm", "dm");
    w.join(a, &space, b);
    let general = w.channel(a, &space, "text", "dm", json!({}));
    (space, general)
}

/// An internal space owned by one account (where its own member DMs and special channels live).
pub fn internal(w: &mut World, owner: &str) -> String {
    w.space(owner, "internal", "Home")
}
