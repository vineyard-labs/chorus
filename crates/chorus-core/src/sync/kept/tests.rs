//! A lost chat is kept, hidden and never deleted (D-453): whole devices ([`Replica`], saved and opened
//! again as both hosts do it) against the reference server ([`super::super::mem_access`]). The same
//! ground at random is `tests/suite/converge.rs`; the cases both hosts run are `fixtures/sync/`.

use super::*;
use crate::hlc::Hlc;
use crate::replica::{DeviceNow, NewOp, Replica};
use serde_json::{Value, json};

mod screens;
mod shared;

const SPACE: &str = "space:01a0c27d-1e3f-7abc-8def-0123456789ab";
const CHAT: &str = "01a0c27d-1e3f-7abc-8def-00000000000c";
const OTHER: &str = "01a0c27d-1e3f-7abc-8def-00000000000d";
const T0: i64 = 1_790_000_000_000;

fn id(n: u32) -> String {
    format!("01a0c27d-1e3f-7abc-8def-{n:012x}")
}

/// What a host's storage holds, in the text it holds it as.
#[derive(Clone, Default)]
struct Disk {
    rows: BTreeMap<String, String>,
    meta: Option<String>,
    hlc: Hlc,
}

struct Device {
    name: &'static str,
    r: Replica,
    disk: Disk,
    /// What the server sent it that it has not read yet.
    inbox: Vec<Frame>,
    /// The files it was told to upload again: both hosts ask after every `welcome` and `caught`.
    files: BTreeSet<String>,
}

struct World {
    server: MemServer,
    devices: Vec<Device>,
    now: i64,
    next: u32,
    /// What the phone was given and what it did, for the shared cases.
    steps: Option<Vec<Value>>,
}

impl World {
    /// `me` (the account that loses chats) on `phone`, and `friend` on `friend`, both in one space.
    fn new() -> World {
        let mut server = MemServer::new("srv");
        for (device, account) in [("phone", "me"), ("friend", "them")] {
            server.devices.insert(device.into(), account.into());
            server.grant(account, SPACE);
        }
        let devices = [("phone", 1), ("friend", 2)]
            .map(|(name, node)| {
                let mut r = Replica::new(name, node);
                r.set_caps(vec![CAP_ACCESS1.into()]);
                Device { name, r, disk: Disk::default(), inbox: Vec::new(), files: BTreeSet::new() }
            })
            .into_iter()
            .collect();
        let mut w = World { server, devices, now: T0, next: 100, steps: None };
        w.connect("phone");
        w.connect("friend");
        for chat in [CHAT, OTHER] {
            w.write("friend", "channel.create", chat, json!({"space_id": &SPACE[6..], "kind": "text", "name": "c"}));
        }
        w
    }

    fn dev(&mut self, name: &str) -> &mut Device {
        self.devices.iter_mut().find(|d| d.name == name).unwrap()
    }

    fn save(&mut self, name: &str) {
        let d = self.dev(name);
        let ch = d.r.take_record_changes();
        for row in &ch.ops {
            d.disk.rows.insert(row.id.clone(), serde_json::to_string(row).unwrap());
        }
        for id in &ch.removed {
            d.disk.rows.remove(id);
        }
        if let Some(meta) = &ch.meta {
            d.disk.meta = Some(serde_json::to_string(meta).unwrap());
        }
        d.disk.hlc = ch.hlc_last;
    }

    /// The app is closed and opened again from what is saved (a restart, another tab taking over).
    fn restart(&mut self, name: &str) {
        self.server.disconnect(name);
        let d = self.dev(name);
        let rows: Vec<Op> = d.disk.rows.values().map(|r| serde_json::from_str(r).unwrap()).collect();
        let meta = d.disk.meta.as_ref().map(|m| serde_json::from_str(m).unwrap());
        let window = d.r.engine.window;
        d.inbox.clear();
        d.r = Replica::restore(name, d.r.clock.node, meta, rows, Some(d.disk.hlc));
        d.r.set_caps(vec![CAP_ACCESS1.into()]);
        d.r.set_window(window);
        self.step(name, || json!({"open": {"again": true}}));
    }

    fn step(&mut self, name: &str, step: impl FnOnce() -> Value) {
        if let Some(steps) = self.steps.as_mut().filter(|_| name == "phone") {
            steps.push(step());
        }
    }

    fn deliver(&mut self, out: Vec<(String, Frame)>) {
        for (device, f) in out {
            self.dev(&device).inbox.push(f);
        }
    }

    fn send(&mut self, name: &str, frames: Vec<Frame>) {
        for f in frames {
            let out = self.server.on_frame(name, f, self.now);
            self.deliver(out);
        }
    }

    fn hello(&mut self, name: &str) {
        let clock = ClockReading { wall: self.now, mono: None, boot_id: None };
        self.step(name, || json!({"open": {"clock": &clock}}));
        let f = self.dev(name).r.connect(clock, "t");
        self.send(name, vec![f]);
    }

    fn connect(&mut self, name: &str) {
        self.hello(name);
        self.settle();
    }

    fn disconnect(&mut self, name: &str) {
        self.server.disconnect(name);
        self.step(name, || json!({"closed": true}));
        let d = self.dev(name);
        d.r.disconnect();
        d.inbox.clear();
    }

    /// One frame read by `name`, and saved.
    fn read(&mut self, name: &str) -> bool {
        self.now += 1;
        let now = self.now;
        let d = self.dev(name);
        if d.inbox.is_empty() {
            return false;
        }
        let mut f = d.inbox.remove(0);
        if let Frame::Welcome { enabled_caps, .. } = &mut f {
            // no part of this, and it changes with a release
            enabled_caps.clear();
        }
        let frame = serde_json::to_value(&f).unwrap();
        let asks = matches!(f, Frame::Welcome { .. } | Frame::Caught { .. });
        let out = d.r.on_frame(f, now);
        if asks {
            d.files.extend(d.r.restoring_blobs());
        }
        self.step(name, || json!({"frame": frame, "now": now, "out": &out}));
        self.save(name);
        self.send(name, out);
        true
    }

    fn settle(&mut self) {
        for _ in 0..2000 {
            let names: Vec<&str> = self.devices.iter().map(|d| d.name).collect();
            if !names.iter().fold(false, |moved, name| self.read(name) | moved) {
                return;
            }
        }
        panic!("no end to it");
    }

    /// Write an op, and let it arrive where it can.
    fn write(&mut self, name: &str, kind: &str, entity: &str, payload: Value) -> String {
        self.now += 1;
        self.next += 1;
        let (now, n) = (self.now, self.next);
        let new = NewOp {
            kind: kind.into(),
            scope: SPACE.into(),
            entity_id: Some(entity.into()),
            payload,
            member_id: None,
            user_time: None,
        };
        let device = DeviceNow { now, tz_offset_min: 0, mono: None, boot_id: None };
        let mut random = [0u8; 10];
        random[6..].copy_from_slice(&n.to_be_bytes());
        let written = json!({"kind": kind, "scope": SPACE, "entity_id": entity, "payload": &new.payload, "member_id": null, "user_time": null});
        let (op, out) = self.dev(name).r.create(new, &device, random).unwrap();
        self.step(
            name,
            || json!({"create": written, "device": {"now": now, "tz_offset_min": 0}, "random": random, "out": &out}),
        );
        self.save(name);
        self.send(name, out);
        self.settle();
        op.id
    }

    fn say(&mut self, name: &str, chat: &str, text: &str) -> String {
        self.next += 1;
        let message = id(self.next);
        self.write(name, "message.send", &message, sent(chat, text));
        message
    }

    /// `me` loses `chat` or gets it back.
    fn view(&mut self, chat: &str, on: bool) {
        self.now += 1;
        let out = self.server.set_view("me", SPACE, chat, on, self.now);
        self.deliver(out);
    }

    fn lose(&mut self, chat: &str) {
        self.view(chat, false);
        self.settle();
    }

    fn regain(&mut self, chat: &str) {
        self.view(chat, true);
        self.settle();
    }

    /// The whole space goes, or comes back.
    fn space(&mut self, on: bool) {
        let out = self.server.set_access("me", SPACE, on);
        self.deliver(out);
        self.settle();
    }

    /// A backup from when the log had `keep` ops; everybody connects again.
    fn restore_server(&mut self, keep: usize) {
        self.server.restore(keep);
        for name in ["phone", "friend"] {
            self.disconnect(name);
        }
    }

    /// The texts in view on the phone.
    fn shown(&mut self) -> Vec<String> {
        let p = self.dev("phone").r.projection();
        let rows = p.rows.get("message").into_iter().flat_map(|t| t.keys());
        let mut v: Vec<String> =
            rows.filter_map(|m| p.row("message", m)?.fields.get("text")?.as_str().map(str::to_string)).collect();
        v.sort();
        v
    }

    /// Everything the phone holds, hidden or not, by what it says: from the disk, which a restart sees.
    fn held(&mut self) -> Vec<String> {
        let d = self.dev("phone");
        let mut v: Vec<String> = d
            .disk
            .rows
            .values()
            .map(|r| serde_json::from_str::<Value>(r).unwrap())
            .filter(|o| o["kind"] == "message.send")
            .filter_map(|o| o["payload"]["text"].as_str().map(str::to_string))
            .collect();
        v.sort();
        v
    }

    /// The digests of both ends agree, on the live phone and after it is opened again.
    fn agree(&mut self) {
        let window = self.dev("phone").r.engine.window;
        let server = self.server.digest_for("me", SPACE, window);
        let live = self.dev("phone").r.store.digest(SPACE);
        assert_eq!(live, server, "live");
        assert!(self.dev("phone").r.engine.repairing().is_empty());
        let disk = self.dev("phone").disk.clone();
        let rows: Vec<Op> = disk.rows.values().map(|r| serde_json::from_str(r).unwrap()).collect();
        let meta = disk.meta.map(|m| serde_json::from_str(&m).unwrap());
        let again = Replica::restore("phone", 1, meta, rows, Some(disk.hlc));
        assert_eq!(again.store.digest(SPACE), server, "opened again");
        assert_eq!(again.store.kept, self.dev("phone").r.store.kept, "opened again");
        assert_eq!(again.store.ops, self.dev("phone").r.store.ops, "opened again");
    }
}

fn sent(chat: &str, text: &str) -> Value {
    json!({"channel_id": chat, "authors": [], "text": text, "entities": []})
}

/// A space with words of both people in the chat that goes and in one that stays.
fn talk() -> World {
    let mut w = World::new();
    w.say("phone", CHAT, "mine");
    w.say("friend", CHAT, "theirs");
    w.say("friend", OTHER, "elsewhere");
    w
}

const ALL: [&str; 3] = ["elsewhere", "mine", "theirs"];

#[test]
fn a_lost_chat_is_hidden_and_nothing_of_it_is_deleted() {
    for own_still_sent in [false, true] {
        let mut w = talk();
        w.server.chats.own_still_sent = own_still_sent;
        assert_eq!(w.shown(), ALL);
        w.lose(CHAT);
        assert_eq!(w.shown(), ["elsewhere"]);
        assert_eq!(w.held(), ALL);
        w.agree();
        // its name goes from the list with it
        assert!(!w.dev("phone").r.projection().canonical().to_string().contains(CHAT));
        w.restart("phone");
        assert_eq!(w.shown(), ["elsewhere"], "after a restart");
        w.connect("phone");
        w.agree();
        // written while it was away
        w.say("friend", CHAT, "meanwhile");
        assert_eq!(w.held(), ALL, "and nothing new of it comes");
        w.regain(CHAT);
        assert_eq!(w.shown(), ["elsewhere", "meanwhile", "mine", "theirs"]);
        assert!(w.dev("phone").r.store.kept.is_empty());
        w.agree();
    }
}

/// A repair, a check, the space gone, a restart, the socket lost: in every order of three, with the app closed after
/// every single frame.
#[test]
fn no_order_of_what_can_happen_loses_a_word() {
    type Step = (&'static str, fn(&mut World));
    let steps: [Step; 7] = [
        ("repair", |w| {
            let digest = Digest { count: 1, xor: [7; 16] };
            w.dev("phone").inbox.push(Frame::Caught { scope: SPACE.into(), to: 0, digest });
            w.settle();
        }),
        ("check", |w| {
            let out = w.dev("phone").r.recheck();
            w.send("phone", out);
            w.settle();
        }),
        ("space gone", |w| w.space(false)),
        ("space back", |w| w.space(true)),
        ("restart", |w| {
            w.restart("phone");
            w.connect("phone");
        }),
        ("server restored", |w| {
            w.restore_server(3);
            w.connect("phone");
            w.connect("friend");
        }),
        ("cut off in a repair", |w| {
            let digest = Digest { count: 1, xor: [7; 16] };
            w.dev("phone").inbox.push(Frame::Caught { scope: SPACE.into(), to: 0, digest });
            w.read("phone");
            w.read("phone");
            w.restart("phone");
            w.connect("phone");
        }),
    ];
    for a in 0..steps.len() {
        for b in 0..steps.len() {
            for c in 0..steps.len() {
                let name = format!("{}, {}, {}", steps[a].0, steps[b].0, steps[c].0);
                let mut w = talk();
                w.lose(CHAT);
                for i in [a, b, c] {
                    steps[i].1(&mut w);
                    let held = w.held();
                    assert!(held.contains(&"mine".into()) && held.contains(&"theirs".into()), "{name}: {held:?}");
                    assert!(!w.shown().iter().any(|t| t == "mine" || t == "theirs"), "{name}");
                }
                w.space(true);
                w.regain(CHAT);
                assert_eq!(w.shown(), ALL, "{name}");
                assert!(w.dev("phone").r.store.kept.is_empty(), "{name}");
                w.agree();
            }
        }
    }
}

/// Only this device still has the words: the server was put back to before them, and the friend is away.
/// Its own go back; the friend's wait, hidden, for the friend's device or the server to have them.
#[test]
fn a_restored_server_gets_back_what_only_a_hidden_chat_held() {
    for restart in [false, true] {
        let mut w = talk();
        w.lose(CHAT);
        w.restore_server(2);
        w.connect("phone");
        assert!(!w.server.log.iter().any(|o| o.payload["channel_id"] == CHAT), "nothing goes to a chat it can't view");
        assert_eq!(w.held(), ALL);
        if restart {
            w.restart("phone");
            w.connect("phone");
        }
        w.regain(CHAT);
        assert_eq!(w.shown(), ["elsewhere", "mine"]);
        assert_eq!(w.held(), ALL);
        w.agree();
        w.connect("friend");
        assert_eq!(w.shown(), ALL);
        let on_server = w.server.log.iter().filter(|o| o.payload["channel_id"] == CHAT).count();
        assert_eq!(on_server, 2, "as they were written");
        let theirs = w.server.log.iter().find(|o| o.payload["text"] == "theirs").unwrap();
        assert_eq!(theirs.account_id.as_deref(), Some("them"));
        assert!(w.dev("phone").r.store.kept.is_empty() && w.dev("phone").r.sync_issues().is_empty());
        w.agree();
    }
}

/// The backup is from before the chat was lost, so the restored server never says "back": its whole
/// list, in the welcome, does not name the chat.
#[test]
fn a_restore_to_before_the_loss_brings_the_chat_back() {
    let mut w = talk();
    w.lose(CHAT);
    w.restore_server(4);
    w.server.chats = Default::default();
    w.connect("phone");
    w.connect("friend");
    assert_eq!(w.shown(), ALL);
    assert!(w.dev("phone").r.store.kept.is_empty() && w.dev("phone").r.store.access.is_empty());
    w.agree();
}

/// The operator erased a message: while the chat was away, or before, and the device never heard.
#[test]
fn what_was_erased_never_comes_back_into_view() {
    for (restart, own_still_sent) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut w = talk();
        w.server.chats.own_still_sent = own_still_sent;
        w.lose(CHAT);
        for text in ["mine", "theirs"] {
            let op = w.server.log.iter().find(|o| o.payload["text"] == text).unwrap().id.clone();
            w.server.purge(&op);
        }
        w.say("friend", OTHER, "later");
        if restart {
            w.restart("phone");
            w.connect("phone");
        }
        w.view(CHAT, true);
        // after every single frame, until all of it is there
        while w.read("phone") {
            assert!(!w.shown().iter().any(|t| t == "mine" || t == "theirs"));
        }
        w.settle();
        assert_eq!(w.shown(), ["elsewhere", "later"]);
        assert_eq!(w.held(), ["elsewhere", "later"], "and the kept copies are gone from the disk");
        w.agree();
    }
}

/// An erased op the server still sends while the chat is hidden (an own one, until B4) replaces the
/// kept copy at once.
#[test]
fn an_erasure_that_arrives_reaches_the_hidden_copy() {
    let mut w = talk();
    w.server.chats.own_still_sent = true;
    w.lose(CHAT);
    let op = w.server.log.iter().find(|o| o.payload["text"] == "mine").unwrap().id.clone();
    w.server.purge(&op);
    let copy = w.server.log.iter().find(|o| o.id == op).unwrap().clone();
    w.dev("phone").inbox.push(Frame::Ops { scope: SPACE.into(), to: copy.seq.unwrap(), ops: vec![copy] });
    w.settle();
    assert_eq!(w.held(), ["elsewhere", "theirs"]);
    assert_eq!(w.shown(), ["elsewhere"]);
    w.agree();
}

/// D-454: the guest rejoins without history. The floor excludes the old send, even
/// after reopening the device and reconciling against a backup without it.
#[test]
fn a_new_history_floor_does_not_erase_old_words() {
    let mut w = World::new();
    w.say("friend", CHAT, "before");
    w.lose(CHAT);
    w.server.chats.history_from.insert(("me".into(), CHAT.into()), w.now);
    w.regain(CHAT);
    w.say("friend", CHAT, "after");
    assert_eq!(w.shown(), ["after"]);
    assert_eq!(w.held(), ["after", "before"]);
    w.agree();
    w.restart("phone");
    assert_eq!(w.shown(), ["after"]);
    assert_eq!(w.held(), ["after", "before"]);
    w.restore_server(2);
    w.connect("phone");
    assert_eq!(w.shown(), ["after"]);
    assert_eq!(w.held(), ["after", "before"]);
    w.agree();
}

/// Lost while a repair is under way, and back before it ends: at every frame of the repair.
#[test]
fn lost_and_back_at_any_moment_of_a_repair() {
    for lost_at in 0..5 {
        for back_at in lost_at..6 {
            let mut w = talk();
            let digest = Digest { count: 1, xor: [7; 16] };
            w.dev("phone").inbox.push(Frame::Caught { scope: SPACE.into(), to: 0, digest });
            for at in 0..6 {
                if at == lost_at {
                    w.view(CHAT, false);
                }
                if at == back_at {
                    w.view(CHAT, true);
                }
                w.read("phone");
                assert_eq!(w.held(), ALL, "lost at {lost_at}, back at {back_at}, frame {at}");
            }
            w.settle();
            assert_eq!(w.shown(), ALL, "lost at {lost_at}, back at {back_at}");
            assert!(w.dev("phone").r.store.kept.is_empty());
            w.agree();
        }
    }
}

/// A `caught` from before the chat came back may still be on its way: agreeing with it lets go of nothing.
#[test]
fn a_digest_from_before_the_chat_came_back_lets_go_of_nothing() {
    let mut w = talk();
    w.lose(CHAT);
    let digest = w.server.digest_for("me", SPACE, None);
    let stale = Frame::Caught { scope: SPACE.into(), to: 0, digest };
    let back = AccessNotice { channel: CHAT.into(), space: SPACE[6..].into(), state: "back".into(), since: w.now + 5 };
    let d = w.dev("phone");
    let AccessNotice { channel, space, state, since } = back;
    let _ = d.r.on_frame(Frame::Access { channel, space, state, since }, since);
    let _ = d.r.on_frame(stale, since);
    assert_eq!(d.r.store.kept.len(), 3);
}

#[test]
fn notices_count_by_their_time_not_their_order() {
    let frame = |state: &str, since: i64| Frame::Access {
        channel: CHAT.into(),
        space: SPACE[6..].into(),
        state: state.into(),
        since,
    };
    // (notices, whether the chat is hidden after them)
    for (notices, hidden) in [
        (vec![("gone", 5), ("gone", 5)], true),
        (vec![("back", 9), ("gone", 5)], false),
        (vec![("gone", 9), ("back", 5)], true),
        (vec![("gone", 5), ("back", 9), ("gone", 5)], false),
        (vec![("back", 5), ("gone", 9), ("back", 5)], true),
        (vec![("sideways", 5)], false),
        (vec![("gone", 5), ("sideways", 6)], true),
        (vec![("gone", 5), ("back", 5)], true),
        (vec![("back", 5), ("gone", 5)], false),
    ] {
        let mut w = talk();
        let (now, last) = (w.now, notices.last().cloned().unwrap());
        for (state, since) in &notices {
            let out = w.dev("phone").r.on_frame(frame(state, now + since), now);
            // the server (which sends everything here) answers what it asks for
            w.send("phone", out);
            w.settle();
        }
        assert_eq!(w.shown() == ["elsewhere"], hidden, "{notices:?}");
        // the last one once more changes nothing and saves nothing
        w.save("phone");
        let d = w.dev("phone");
        d.r.on_frame(frame(last.0, now + last.1), now);
        let ch = d.r.take_record_changes();
        assert!(ch.ops.is_empty() && ch.removed.is_empty() && ch.meta.is_none(), "{notices:?}");
        assert_eq!(w.held(), ALL);
    }
}

#[test]
fn a_notice_of_a_chat_never_held_harms_nothing() {
    let mut w = talk();
    let before = w.dev("phone").r.store.ops.clone();
    w.lose(&id(7));
    assert_eq!(w.dev("phone").r.store.ops, before);
    w.agree();
    w.regain(&id(7));
    assert_eq!(w.shown(), ALL);
    w.agree();
}

/// Threads at any depth go with the chat, unnamed; what other chats show stays.
#[test]
fn threads_reactions_and_files_go_with_the_chat() {
    for threads_unnamed in [true, false] {
        everything_goes_with_the_chat(threads_unnamed);
    }
}

fn everything_goes_with_the_chat(threads_unnamed: bool) {
    let mut w = talk();
    w.server.chats.threads_unnamed = threads_unnamed;
    let space = &SPACE[6..];
    let top = w.say("friend", CHAT, "top");
    // a thread may have the id of the message it hangs under
    let thread = json!({"space_id": space, "kind": "thread", "name": "t", "parent_message_id": top});
    w.write("friend", "channel.create", &top, thread);
    let deep = w.say("phone", &top, "deep");
    let nested = json!({"space_id": space, "kind": "thread", "name": "u", "parent_message_id": deep});
    w.write("friend", "channel.create", &id(9), nested);
    w.say("friend", &id(9), "deeper");
    w.write(
        "friend",
        "reaction.add",
        &deep,
        json!({"target_type": "message", "target_id": deep, "emoji": "x", "member_id": ""}),
    );
    for (n, text) in [(20, "only there"), (21, "in both")] {
        let file = json!({"blob_hash": "00".repeat(32), "filename": text, "mime": "image/png", "size": 1});
        w.write("friend", "attachment.create", &id(n), file);
    }
    let carry = |chat: &str, files: Value| {
        let mut p = sent(chat, "files");
        p["attachments"] = files;
        p
    };
    w.write("friend", "message.send", &id(30), carry(&id(9), json!([id(20), id(21)])));
    w.write("friend", "message.send", &id(31), carry(OTHER, json!([id(21)])));
    let before = w.dev("phone").r.projection().canonical();
    let ops = w.dev("phone").r.store.ops.len();

    w.lose(CHAT);
    assert_eq!(w.shown(), ["elsewhere", "files"]);
    let files = w.dev("phone").r.projection().canonical().to_string();
    assert!(files.contains("in both") && !files.contains("only there"));
    assert_eq!(w.dev("phone").r.store.ops.len() + w.dev("phone").r.store.kept.len(), ops);
    w.agree();
    // the file of both chats stays in view when a repair brings it again
    let digest = Digest { count: 1, xor: [7; 16] };
    w.dev("phone").inbox.push(Frame::Caught { scope: SPACE.into(), to: 0, digest });
    w.settle();
    assert_eq!(w.dev("phone").r.projection().canonical().to_string(), files);
    w.restart("phone");
    w.connect("phone");
    w.agree();
    w.regain(CHAT);
    assert_eq!(w.dev("phone").r.projection().canonical(), before);
    w.agree();

    // the thread alone: the message it hangs under stays, though they share an id
    w.lose(&top);
    assert_eq!(w.shown(), ["elsewhere", "files", "mine", "theirs", "top"]);
    w.agree();
    // and with the chat gone and back, the thread stays away until it is given back itself
    w.lose(CHAT);
    w.regain(CHAT);
    assert_eq!(w.shown(), ["elsewhere", "files", "mine", "theirs", "top"]);
    assert!(w.held().contains(&"deeper".to_string()));
    w.agree();
    w.regain(&top);
    assert_eq!(w.dev("phone").r.projection().canonical(), before);
    w.agree();
}

/// The device knows an edit, a thread and a file, and not the message they belong to; that comes only after
/// its chat was lost (one's own words, which the server still sends).
#[test]
fn what_belongs_to_a_message_that_comes_late_is_kept_with_it() {
    let mut w = talk();
    w.server.chats.own_still_sent = true;
    let file = json!({"blob_hash": "00".repeat(32), "filename": "f", "mime": "image/png", "size": 1});
    w.write("friend", "attachment.create", &id(20), file);
    let mut late = sent(CHAT, "late");
    late["attachments"] = json!([id(20)]);
    let op = w.write("phone", "message.send", &id(40), late);
    let thread = json!({"space_id": &SPACE[6..], "kind": "thread", "name": "t", "parent_message_id": id(40)});
    w.write("friend", "channel.create", &id(41), thread);
    w.say("friend", &id(41), "in the thread");
    w.write("friend", "message.pin", &id(40), json!({}));
    let all = w.dev("phone").r.store.ops.len();
    let before = w.dev("phone").r.projection().canonical();
    // as if it had never had the message
    w.dev("phone").r.store.remove_row(op);
    w.save("phone");

    w.lose(CHAT);
    assert_eq!(w.shown(), ["elsewhere"]);
    let phone = &w.dev("phone").r.store;
    assert_eq!(phone.ops.len() + phone.kept.len(), all);
    w.agree();
    w.regain(CHAT);
    assert_eq!(w.dev("phone").r.projection().canonical(), before);
    w.agree();
}

/// A file hidden with a lost message shows when a message in view carries it, and is counted all along.
#[test]
fn a_hidden_file_shows_with_the_first_message_in_view_that_carries_it() {
    for own_still_sent in [false, true] {
        let mut w = talk();
        w.server.chats.own_still_sent = own_still_sent;
        let file = json!({"blob_hash": "00".repeat(32), "filename": "the file", "mime": "image/png", "size": 1});
        w.write("phone", "attachment.create", &id(20), file);
        let carry = |chat: &str| {
            let mut p = sent(chat, "look");
            p["attachments"] = json!([id(20)]);
            p
        };
        w.write("phone", "message.send", &id(40), carry(CHAT));
        w.lose(CHAT);
        let seen = |w: &mut World| w.dev("phone").r.projection().canonical().to_string().contains("the file");
        assert!(!seen(&mut w));
        w.agree();
        w.write("friend", "message.send", &id(41), carry(OTHER));
        // a server that did not count it does now, and the next check brings it
        let out = w.dev("phone").r.recheck();
        w.send("phone", out);
        w.settle();
        assert!(seen(&mut w), "own words still sent: {own_still_sent}");
        w.agree();
    }
}

/// The message that kept a file in view is swept, and the server does not send the file any more either: the
/// hidden message still has it.
#[test]
fn a_file_of_a_hidden_message_outlives_the_one_in_view() {
    let mut w = talk();
    let file = json!({"blob_hash": "00".repeat(32), "filename": "f", "mime": "image/png", "size": 1});
    let file = w.write("friend", "attachment.create", &id(20), file);
    let mut both = Vec::new();
    for (n, chat) in [(40, CHAT), (41, OTHER)] {
        let mut p = sent(chat, "look");
        p["attachments"] = json!([id(20)]);
        both.push(w.write("friend", "message.send", &id(n), p));
    }
    w.lose(CHAT);
    let store = &mut w.dev("phone").r.store;
    assert!(store.ops.contains_key(&file) && store.kept.contains_key(&both[0]));
    let keep = store.ops.keys().filter(|id| **id != file && **id != both[1]).cloned().collect();
    store.evict(SPACE, &keep);
    assert!(!store.settle_kept(SPACE, None));
    assert!(!store.holds(&both[1]));
    assert!(store.kept.contains_key(&both[0]) && store.kept.contains_key(&file));
}

/// Hidden copies go to a restored server while another space is being repaired: that repair ends too.
#[test]
fn a_repair_elsewhere_ends_though_restore_copies_came_between() {
    let elsewhere = "space:01a0c27d-1e3f-7abc-8def-0123456789ac";
    for at in 0..12 {
        let mut w = talk();
        w.server.grant("me", elsewhere);
        w.lose(CHAT);
        w.restore_server(2);
        w.connect("phone");
        w.view(CHAT, true);
        for _ in 0..at {
            w.read("phone");
        }
        let digest = Digest { count: 1, xor: [7; 16] };
        w.dev("phone").inbox.insert(0, Frame::Caught { scope: elsewhere.into(), to: 0, digest });
        w.settle();
        assert!(w.dev("phone").r.engine.repairing().is_empty(), "at {at}");
        w.connect("friend");
        assert_eq!(w.shown(), ALL, "at {at}");
        w.agree();
    }
}

/// The device was away when it lost the whole space: the welcome names the chats and no longer the space.
#[test]
fn a_space_lost_while_away_keeps_its_named_chats() {
    let mut w = talk();
    // the account still has its own scope: a saved row of a scope it lost is dropped at a start, but not these
    w.server.grant("me", "account:me");
    w.disconnect("phone");
    w.view(CHAT, false);
    w.view(OTHER, false);
    w.space(false);
    w.connect("phone");
    assert!(w.shown().is_empty());
    assert_eq!(w.dev("phone").r.store.scopes, ["account:me"]);
    assert_eq!(w.held(), ALL);
    w.restart("phone");
    w.connect("phone");
    assert_eq!(w.held(), ALL);
    w.disconnect("phone");
    w.space(true);
    w.view(CHAT, true);
    w.view(OTHER, true);
    w.connect("phone");
    assert_eq!(w.shown(), ALL);
    assert!(w.dev("phone").r.store.kept.is_empty());
    w.agree();
}

/// Words written into the chat stay in the outbox, out of view, and the server answers them.
#[test]
fn unsent_words_stay_in_the_outbox_and_are_answered() {
    let mut w = talk();
    w.disconnect("phone");
    w.say("phone", CHAT, "unsent");
    assert!(w.shown().contains(&"unsent".to_string()));
    // the friend's side goes on; the notice comes with the next welcome
    w.view(CHAT, false);
    w.hello("phone");
    w.read("phone");
    assert_eq!(w.dev("phone").r.pending_count(), 1);
    assert_eq!(w.shown(), ["elsewhere"], "out of view with the chat");
    w.settle();
    let issues = w.dev("phone").r.sync_issues();
    assert_eq!((issues.len(), issues[0].code.as_str()), (1, "forbidden"));
    assert_eq!(issues[0].payload["text"], "unsent", "its text can still be read and copied");
    w.agree();
}

/// Accepted in the moment the chat went: the ack lands on a hidden chat.
#[test]
fn words_accepted_as_the_chat_went_are_kept_hidden() {
    let mut w = talk();
    let message = id(50);
    let now = w.now;
    let device = DeviceNow { now, tz_offset_min: 0, mono: None, boot_id: None };
    let new = NewOp {
        kind: "message.send".into(),
        scope: SPACE.into(),
        entity_id: Some(message),
        payload: sent(CHAT, "just in time"),
        member_id: None,
        user_time: None,
    };
    let (_, out) = w.dev("phone").r.create(new, &device, [9; 10]).unwrap();
    // the server takes it, but the notice overtakes the ack
    w.send("phone", out);
    let ack = std::mem::take(&mut w.dev("phone").inbox);
    w.view(CHAT, false);
    w.read("phone");
    w.dev("phone").inbox.splice(0..0, ack);
    w.settle();
    assert_eq!(w.shown(), ["elsewhere"]);
    assert!(w.held().contains(&"just in time".to_string()));
    assert_eq!(w.dev("phone").r.pending_count(), 0);
    w.agree();
    w.regain(CHAT);
    assert!(w.shown().contains(&"just in time".to_string()));
    w.agree();
}

/// A tab that keeps 90 days: both ends leave the same ops out, hidden or not.
#[test]
fn a_windowed_device_agrees_while_hidden_and_after() {
    for own_still_sent in [false, true] {
        let mut w = talk();
        w.server.chats.own_still_sent = own_still_sent;
        w.now += 1000;
        let window = w.now;
        w.say("phone", CHAT, "mine, new");
        w.say("friend", CHAT, "theirs, new");
        w.lose(CHAT);
        w.disconnect("phone");
        w.dev("phone").r.set_window(Some(window));
        w.connect("phone");
        w.agree();
        assert!(w.held().contains(&"theirs".to_string()), "the window takes nothing from a hidden chat");
        w.regain(CHAT);
        assert_eq!(w.shown(), ["mine, new", "theirs, new"]);
        assert!(w.dev("phone").r.store.kept.is_empty());
        w.agree();
        w.lose(CHAT);
        w.restore_server(3);
        w.connect("phone");
        w.regain(CHAT);
        assert_eq!(w.shown(), ["mine, new"]);
        w.connect("friend");
        assert_eq!(w.shown(), ["mine, new", "theirs, new"]);
        w.agree();
    }
}

/// Restore copies on their way when the chat goes, and then its space: they may be the only ones.
#[test]
fn restore_copies_of_a_lost_chat_outlive_its_space() {
    let mut w = talk();
    w.restore_server(2);
    w.hello("phone");
    // the welcome puts everything in the restore queue; the answers never come
    w.read("phone");
    assert!(w.dev("phone").r.store.restore_pending());
    w.server.restore(2);
    w.dev("phone").inbox.clear();
    let now = w.now;
    let gone = Frame::Access { channel: CHAT.into(), space: SPACE[6..].into(), state: GONE.into(), since: now };
    let d = w.dev("phone");
    d.r.on_frame(gone, now);
    d.r.on_frame(Frame::Scope { add: vec![], remove: vec![SPACE.into()] }, now);
    w.save("phone");
    assert!(w.held().contains(&"mine".to_string()) && w.held().contains(&"theirs".to_string()));
    w.disconnect("phone");
    w.connect("phone");
    w.regain(CHAT);
    assert!(w.server.log.iter().any(|o| o.payload["text"] == "mine"), "on the server again");
    assert!(w.held().contains(&"theirs".to_string()));
    w.agree();
}

/// A device that does not state the capability is told nothing, and does what it did before.
#[test]
fn without_the_capability_everything_is_as_before() {
    let mut w = talk();
    w.disconnect("phone");
    w.dev("phone").r.set_caps(Vec::new());
    w.connect("phone");
    w.view(CHAT, false);
    assert!(!w.dev("phone").inbox.iter().any(|f| matches!(f, Frame::Access { .. })));
    w.settle();
    assert_eq!(w.held(), ["elsewhere"], "swept");
    assert!(w.dev("phone").r.store.kept.is_empty() && w.dev("phone").r.store.access.is_empty());
    // and no trace of the new state in what is saved, sent or read
    assert!(!w.dev("phone").disk.meta.clone().unwrap().contains("access"));
    let welcome = json!({"t": "welcome", "server_time": 1, "epoch": "e", "account_id": "me", "offset_ms": 0, "scopes": [],
        "max_seq": {}, "reconcile": false, "core_min": "0"});
    let read: Frame = serde_json::from_value(welcome).unwrap();
    assert!(matches!(&read, Frame::Welcome { access, .. } if access.is_empty()));
    assert!(!serde_json::to_string(&read).unwrap().contains("access"));
}

/// An older reader can display or demote kept rows on reconcile, so a host states the capability only
/// behind its IndexedDB or Room downgrade fence (version 4).
#[test]
fn hosts_state_access_only_behind_the_storage_fences() {
    /// The number right after the last `name` in `source`.
    fn version(source: &str, name: &str) -> u32 {
        let rest = source.rsplit_once(name).expect(name).1;
        rest.split(|c: char| !c.is_ascii_digit()).next().unwrap().parse().unwrap()
    }
    for (caps, quote) in [
        (include_str!("../../../../../web/src/lib/sync/caps.ts"), '\''),
        (include_str!("../../../../../android/app/src/main/kotlin/garden/vayne/chorus/data/CapabilityAck.kt"), '"'),
    ] {
        let list = caps.lines().find(|l| l.contains("val STATED_CAPS") || l.contains("const STATED_CAPS")).unwrap();
        assert!(list.contains(&format!("{quote}{CAP_ACCESS1}{quote}")), "{list}");
    }
    let web = include_str!("../../../../../web/src/lib/sync/persist.ts");
    assert!(version(web, "export const DB_VERSION = ") >= 4);
    let room = include_str!("../../../../../android/app/src/main/kotlin/garden/vayne/chorus/data/ReplicaDatabase.kt");
    assert!(version(room, "StoredSealKey::class], version = ") >= 4);
}

/// A copy with a server receipt is kept whole.
#[test]
fn a_receipt_stays_with_its_kept_copy() {
    let mut store = MemStore::default();
    let op: Op = serde_json::from_value(json!({
        "id": id(1), "kind": "message.send", "v": 1, "scope": SPACE, "entity_id": id(2),
        "hlc": "01a0c27d1e3f-0002-a1b2c3d4", "device_at": 1, "tz_offset_min": 0, "seen_seq": 0,
        "payload": sent(CHAT, "x"), "seq": 7, "account_id": "them", "device_id": "d", "occurred_at": 1, "received_at": 1
    }))
    .unwrap();
    let record = crate::server_auth::test_record(op, false);
    store.put_row(record.clone());
    store.take_access(
        vec![AccessNotice { channel: CHAT.into(), space: SPACE[6..].into(), state: GONE.into(), since: 1 }],
        false,
    );
    let kept = store.kept.values().next().unwrap().clone();
    assert_eq!((kept.seq, kept.evidence()), (Some(-7), record.evidence()));
    let text = serde_json::to_string(&kept).unwrap();
    let read = crate::server_auth::parse_record(&text, serde_json::from_str).unwrap();
    assert_eq!(read, kept, "and is read back from the disk");
}

/// A regained chat's files are asked for when its copies go to the restored server, not only at the
/// reconcile, and again by an app that was closed before it had them queued.
#[test]
fn files_that_go_back_with_a_regained_chat_are_asked_for() {
    for restart in [false, true] {
        let mut w = World::new();
        let hash = "ab".repeat(32);
        let file = json!({"blob_hash": hash, "filename": "f", "mime": "image/png", "size": 1});
        w.write("phone", "attachment.create", &id(50), file);
        let mut p = sent(CHAT, "look");
        p["attachments"] = json!([id(50)]);
        w.write("phone", "message.send", &id(51), p);
        w.lose(CHAT);
        w.restore_server(2);
        w.connect("phone");
        assert!(w.dev("phone").files.is_empty(), "nothing of a chat it can't view");
        w.view(CHAT, true);
        while !w.dev("phone").r.store.restore_pending() {
            assert!(w.read("phone"), "its copies go to the server");
        }
        assert_eq!(w.dev("phone").files, [hash.clone()].into());
        if restart {
            w.restart("phone");
            w.dev("phone").files.clear();
            w.connect("phone");
            assert_eq!(w.dev("phone").files, [hash.clone()].into(), "asked again");
        }
        w.settle();
        assert!(w.server.log.iter().any(|o| o.payload["blob_hash"] == hash));
        assert!(w.dev("phone").r.restoring_blobs().is_empty(), "once");
    }
}

/// The chat comes back after the restore window closed (D-067): the server would take what it does not know
/// as written by whoever sends it.
#[test]
fn a_chat_back_after_the_restore_window_makes_nobody_elses_words_mine() {
    let mut w = talk();
    let mine = w.server.log.iter().find(|o| o.payload["text"] == "mine").unwrap().entity_id.clone();
    let thread = json!({"space_id": &SPACE[6..], "kind": "thread", "name": "t", "parent_message_id": mine});
    w.write("friend", "channel.create", &id(60), thread);
    w.lose(CHAT);
    w.restore_server(2);
    w.connect("phone"); // what is in view goes back at once, as its author's
    w.server.restore_open = false;
    w.regain(CHAT);
    let on_server: Vec<_> =
        w.server.log.iter().skip(2).map(|o| (o.payload["text"].as_str(), o.account_id.as_deref())).collect();
    assert_eq!(on_server, [(Some("elsewhere"), Some("them")), (Some("mine"), Some("me"))]);
    // not in view, and not gone
    assert_eq!(w.shown(), ["elsewhere", "mine"]);
    assert_eq!(w.held(), ALL);
    w.agree();
    // whoever wrote them still can bring them back
    w.server.restore_open = true;
    w.restart("phone");
    w.connect("phone");
    assert_eq!(w.held(), ALL);
    w.connect("friend");
    assert_eq!(w.shown(), ALL);
    assert!(w.dev("phone").r.store.kept.is_empty());
    w.agree();
}

/// The message a thread hangs under has left a windowed device, so only the server can say that the
/// thread went with the chat: it names it.
#[test]
fn a_thread_under_a_message_out_of_the_window_goes_with_its_chat() {
    for own_still_sent in [true, false] {
        let mut w = World::new();
        w.server.chats.own_still_sent = own_still_sent;
        let root = w.say("friend", CHAT, "old");
        let thread = json!({"space_id": &SPACE[6..], "kind": "thread", "name": "t", "parent_message_id": root});
        w.write("friend", "channel.create", &root, thread);
        w.now += 1000;
        let window = w.now;
        w.say("phone", &root, "mine");
        w.say("friend", &root, "theirs");
        w.disconnect("phone");
        w.dev("phone").r.set_window(Some(window));
        w.connect("phone");
        assert_eq!(w.shown(), ["mine", "theirs"]);
        w.view(CHAT, false);
        assert!(matches!(w.dev("phone").inbox.first(), Some(Frame::Access { channel, .. }) if channel == CHAT));
        assert!(w.read("phone"));
        assert!(w.shown().is_empty());
        w.restart("phone");
        assert!(w.shown().is_empty());
        assert_eq!(w.held(), ["mine", "theirs"]);
        w.connect("phone");
        assert!(w.shown().is_empty());
        assert_eq!(w.held(), ["mine", "theirs"]);
        w.agree();
        w.restart("phone");
        w.connect("phone");
        assert!(w.shown().is_empty());
        w.regain(CHAT);
        assert_eq!(w.shown(), ["mine", "theirs"]);
        assert!(w.dev("phone").r.store.kept.is_empty());
        w.agree();
    }
}

/// A recent edit of a message that left the window: nothing on the device says which chat it is of.
#[test]
fn an_edit_of_a_message_it_does_not_hold_is_kept_while_a_chat_is_lost() {
    for restored in [false, true] {
        let mut w = World::new();
        let old = w.say("phone", CHAT, "old");
        w.now += 1000;
        let window = w.now;
        let edit = w.write("phone", "message.edit", &old, json!({"text": "new words", "entities": []}));
        w.disconnect("phone");
        w.dev("phone").r.set_window(Some(window));
        w.connect("phone");
        w.lose(CHAT);
        w.agree();
        let stored = |w: &mut World| w.dev("phone").disk.rows.contains_key(&edit);
        assert!(stored(&mut w));
        if restored {
            w.restore_server(3);
            w.connect("phone");
            assert!(!w.server.log.iter().any(|o| o.id == edit));
        }
        // another chat goes and comes: it may still be of the first
        w.lose(OTHER);
        w.regain(OTHER);
        assert!(stored(&mut w));
        w.regain(CHAT);
        assert!(stored(&mut w) && w.server.log.iter().any(|o| o.id == edit), "restored: {restored}");
        assert!(w.dev("phone").r.store.kept.is_empty());
        w.agree();
    }
}

/// The device was away the whole time: it hears of the `back` alone, and of an erasure (D-053) not at all.
#[test]
fn a_chat_lost_and_back_while_away_shows_nothing_erased_meanwhile() {
    for restart in [false, true] {
        let mut w = talk();
        w.disconnect("phone");
        w.lose(CHAT);
        let op = w.server.log.iter().find(|o| o.payload["text"] == "theirs").unwrap().id.clone();
        w.server.purge(&op);
        w.regain(CHAT);
        if restart {
            w.restart("phone");
        }
        w.hello("phone");
        while w.read("phone") {
            assert!(!w.shown().contains(&"theirs".to_string()));
        }
        assert_eq!(w.shown(), ["elsewhere", "mine"]);
        assert_eq!(w.held(), ["elsewhere", "mine"]);
        w.agree();
    }
}

/// The app closed after it saved the reconcile and before it sent a copy; the chat went meanwhile.
#[test]
fn restore_copies_from_before_a_crash_do_not_go_to_a_lost_chat() {
    for refused in [false, true] {
        let mut w = talk();
        w.restore_server(2);
        w.hello("phone");
        let now = w.now;
        let welcome = w.dev("phone").inbox.remove(0);
        let _ = w.dev("phone").r.on_frame(welcome, now);
        if refused {
            // or one was refused before, for a reason of then
            let store = &mut w.dev("phone").r.store;
            let copy = store.ops.values().find(|r| r.payload["text"] == "theirs").unwrap().id.clone();
            let error =
                AckError { code: "forbidden".into(), message: String::new(), retry: false, retry_after_ms: None };
            store.reject(&copy, error);
        }
        w.save("phone");
        w.restart("phone");
        w.lose(CHAT);
        w.connect("phone");
        assert!(!w.server.log.iter().any(|o| o.payload["channel_id"] == CHAT), "refused: {refused}");
        assert!(w.held().contains(&"mine".to_string()) && w.held().contains(&"theirs".to_string()));
        w.agree();
        w.regain(CHAT);
        w.connect("friend");
        assert_eq!(w.shown(), ALL);
        assert!(w.dev("phone").r.sync_issues().is_empty());
        w.agree();
    }
}

/// Another device of this account wrote a thread, and in it, under words this one never got. The server sends
/// one's own words today and stops when it hides those too: nobody here can say which chat they are of.
#[test]
fn a_thread_of_mine_under_words_it_never_had_is_kept_while_a_chat_is_lost() {
    let mut w = talk();
    w.server.chats.own_still_sent = true;
    w.server.chats.threads_unnamed = true;
    w.server.devices.insert("desk".into(), "me".into());
    let mut r = Replica::new("desk", 3);
    r.set_caps(vec![CAP_ACCESS1.into()]);
    w.devices.push(Device { name: "desk", r, disk: Disk::default(), inbox: Vec::new(), files: BTreeSet::new() });
    w.connect("desk");
    w.disconnect("phone");
    let late = w.say("friend", CHAT, "late");
    let thread = json!({"space_id": &SPACE[6..], "kind": "thread", "name": "t", "parent_message_id": late});
    let mut ids = vec![w.write("desk", "channel.create", &id(60), thread)];
    w.say("desk", &id(60), "deep");
    ids.push(w.server.log.last().unwrap().id.clone());
    w.lose(CHAT);
    w.connect("phone");
    let holds = |w: &mut World| ids.iter().all(|id| w.dev("phone").disk.rows.contains_key(id));
    assert!(holds(&mut w), "its own words are sent");
    w.server.chats.own_still_sent = false;
    w.disconnect("phone");
    w.connect("phone");
    assert!(holds(&mut w), "and kept when they are not any more");
    assert_eq!(w.shown(), ["elsewhere"]);
    w.agree();
    w.regain(CHAT);
    assert_eq!(w.shown(), ["deep", "elsewhere", "late", "mine", "theirs"]);
    assert!(w.dev("phone").r.store.kept.is_empty());
    w.agree();
}

/// What can't be placed may be of another space than the lost chat's: the `back` settles that one too.
#[test]
fn a_chat_that_is_back_settles_what_was_kept_of_another_space() {
    const SECOND: &str = "space:01a0c27d-1e3f-7abc-8def-0123456789ac";
    let mut w = talk();
    let out = w.server.set_access("me", SECOND, true);
    w.deliver(out);
    w.settle();
    // an edit of a message that is not here, which the server does not count
    let edit = w.write("friend", "message.edit", &id(70), json!({"text": "new", "entities": []}));
    let store = &mut w.dev("phone").r.store;
    let mut stray = store.ops.get(&edit).map(|r| r.op().clone()).expect("sent, as any op of the space");
    stray.id = id(71);
    stray.scope = SECOND.into();
    stray.seq = Some(1);
    store.put_remote(stray);
    w.save("phone");
    w.lose(CHAT);
    w.disconnect("phone");
    w.connect("phone");
    assert!(w.dev("phone").r.store.kept.contains_key(&id(71)), "it may be of the lost chat");
    w.regain(CHAT);
    assert!(w.dev("phone").r.store.kept.contains_key(&id(71)), "omission is not erasure");
    w.agree();
}

#[test]
fn invalid_notices_cannot_reverse_a_loss_live_or_in_welcome() {
    let mut w = talk();
    w.lose(CHAT);
    let now = w.now;
    let store = &mut w.dev("phone").r.store;
    for (channel, space, state, since) in [
        (CHAT, "s", "sideways", now + 1),
        (CHAT, "s", "back", 0),
        (CHAT, "s", "back", i64::MIN),
        ("", "s", "gone", now + 1),
        (CHAT, "", "back", now + 1),
    ] {
        let n = AccessNotice { channel: channel.into(), space: space.into(), state: state.into(), since };
        assert!(AccessNotices::from(vec![n.clone()]).list().is_empty());
        assert!(!store.take_access(vec![n], false));
    }
    assert_eq!(w.shown(), ["elsewhere"]);
}

#[test]
fn reconcile_first_hears_of_loss_before_pushing_an_unplaced_edit() {
    let mut w = World::new();
    let old = w.say("phone", CHAT, "old");
    w.now += 1000;
    let window = w.now;
    let edit = w.write("phone", "message.edit", &old, json!({"text":"recent","entities":[]}));
    w.disconnect("phone");
    w.dev("phone").r.set_window(Some(window));
    w.connect("phone");
    w.disconnect("phone");
    w.lose(CHAT);
    w.restore_server(3);
    w.hello("phone");
    let now = w.now;
    let d = w.dev("phone");
    let welcome = d.inbox.remove(0);
    assert!(matches!(welcome, Frame::Welcome { reconcile: true, .. }));
    let out = d.r.on_frame(welcome, now);
    assert!(!out.iter().any(|f| matches!(f, Frame::Push { ops, .. } if ops.iter().any(|o| o.id == edit))));
    assert_eq!(d.r.store.kept[&edit].seq, Some(0));
    w.save("phone");
    w.restart("phone");
    w.connect("phone");
    assert!(!w.server.log.iter().any(|o| o.id == edit));
    w.regain(CHAT);
    assert!(w.server.log.iter().any(|o| o.id == edit));
    w.agree();
}

#[test]
fn a_hello_states_what_it_holds_with_proof_and_what_it_hides() {
    let mut w = World::new();
    w.write("friend", "message.send", &id(1), json!({"channel_id": CHAT, "authors": [], "text": "hi", "entities": []}));
    let offline = id(9);
    w.dev("phone").r.disconnect();
    w.write("phone", "channel.create", &offline, json!({"space_id": &SPACE[6..], "kind": "text", "name": "mine"}));
    let store = &mut w.dev("phone").r.store;
    let create = |chat: &str| -> Vec<String> {
        store
            .ops
            .values()
            .filter(|o| o.kind == "channel.create" && o.entity() == Some(chat))
            .map(|o| o.id.clone())
            .collect()
    };
    let (chat, other) = (create(CHAT), create(OTHER));
    assert_eq!((chat.len(), other.len(), create(&offline).len()), (1, 1, 1));
    // a chat made offline is not stated: nobody has it yet
    let all = |chat: &[String]| {
        KnownChannels::from([(SPACE[6..].into(), [(CHAT.into(), chat.to_vec()), (OTHER.into(), other.clone())].into())])
    };
    assert_eq!(store.known_channels(), all(&chat));
    assert!(store.lost_channels().is_empty());

    // hidden rows prove it as well
    let notice = |state: &str, since| AccessNotice {
        channel: CHAT.into(),
        space: SPACE[6..].into(),
        state: state.into(),
        since,
    };
    store.take_access(vec![notice(GONE, T0)], false);
    assert!(chat.iter().all(|id| store.kept.contains_key(id)));
    assert_eq!(store.known_channels(), all(&chat));
    assert_eq!(store.lost_channels(), [(CHAT.to_string(), T0)].into());
    store.take_access(vec![notice("back", T0 + 1)], false);
    assert!(store.lost_channels().is_empty());

    // a chat it never got the create of has no proof
    for id in &chat {
        store.ops.remove(id);
        store.kept.remove(id);
    }
    assert_eq!(store.known_channels(), all(&[]));
}
