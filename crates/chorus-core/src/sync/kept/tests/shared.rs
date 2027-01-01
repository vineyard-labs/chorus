//! `fixtures/sync/access.json`: what a server sends a device around a lost chat, what the device answers,
//! shows and stores. Made here from the reference server; each host runs the same steps over its own
//! storage. `CHORUS_FIXTURES_BLESS=1` rewrites the file (review the diff).

use super::*;

const FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/sync/access.json");

fn case(name: &str, act: impl FnOnce(&mut World)) -> Value {
    let mut w = World::new();
    w.say("friend", CHAT, "theirs");
    w.say("friend", OTHER, "elsewhere");
    // the phone of the case is a new device: all it holds came through its steps
    w.disconnect("phone");
    w.dev("phone").r = Replica::new("phone", 1);
    w.dev("phone").r.set_caps(vec![CAP_ACCESS1.into()]);
    w.dev("phone").disk = Disk::default();
    w.steps = Some(Vec::new());
    w.connect("phone");
    w.say("phone", CHAT, "mine");
    w.check(&ALL);
    act(&mut w);
    json!({"name": name, "steps": w.steps.take()})
}

impl World {
    /// What the phone shows now, what its storage holds (id → `seq`), and what it says of its lost chats.
    fn check(&mut self, shown: &[&str]) {
        assert_eq!(self.shown(), shown);
        let stored: BTreeMap<String, Value> = self
            .dev("phone")
            .disk
            .rows
            .iter()
            .map(|(id, r)| (id.clone(), serde_json::from_str::<Value>(r).unwrap()["seq"].clone()))
            .collect();
        let lost = self.dev("phone").r.store.lost_chats();
        self.steps.as_mut().unwrap().push(json!({"check": {"shown": shown, "stored": stored, "lost": lost}}));
    }
}

fn cases() -> Value {
    let mismatch = || Frame::Caught { scope: SPACE.into(), to: 0, digest: Digest { count: 1, xor: [7; 16] } };
    let without = ["elsewhere"];
    json!([
        case("lost, opened again, and back", |w| {
            w.lose(CHAT);
            w.check(&without);
            w.restart("phone");
            w.check(&without);
            w.connect("phone");
            w.say("friend", CHAT, "meanwhile");
            w.check(&without);
            w.regain(CHAT);
            w.check(&["elsewhere", "meanwhile", "mine", "theirs"]);
        }),
        case("closed in the middle of a repair, back in the next one", |w| {
            w.lose(CHAT);
            w.dev("phone").inbox.push(mismatch());
            w.read("phone");
            w.read("phone");
            w.restart("phone");
            w.check(&without);
            w.connect("phone");
            w.dev("phone").inbox.push(mismatch());
            w.read("phone");
            w.view(CHAT, true);
            w.settle();
            w.check(&ALL);
        }),
        case("the server restored to before the words, while the chat was lost", |w| {
            w.lose(CHAT);
            w.restore_server(2);
            w.restart("phone");
            w.connect("phone");
            w.check(&without);
            w.regain(CHAT);
            // the friend's words wait for the friend
            w.check(&["elsewhere", "mine"]);
            w.connect("friend");
            w.check(&ALL);
        }),
        case("back is all it hears, and a word was erased meanwhile", |w| {
            w.disconnect("phone");
            w.lose(CHAT);
            let op = w.server.log.iter().find(|o| o.payload["text"] == "theirs").unwrap().id.clone();
            w.server.purge(&op);
            w.regain(CHAT);
            w.restart("phone");
            w.connect("phone");
            w.check(&["elsewhere", "mine"]);
        }),
        case("erased for good while the chat was lost", |w| {
            w.lose(CHAT);
            let op = w.server.log.iter().find(|o| o.payload["text"] == "theirs").unwrap().id.clone();
            w.server.purge(&op);
            w.regain(CHAT);
            w.check(&["elsewhere", "mine"]);
        }),
        case("the whole space lost while away, and back", |w| {
            w.disconnect("phone");
            w.view(CHAT, false);
            w.view(OTHER, false);
            w.space(false);
            w.restart("phone");
            w.connect("phone");
            w.check(&[]);
            w.restart("phone");
            w.space(true);
            w.view(CHAT, true);
            w.view(OTHER, true);
            w.connect("phone");
            w.check(&ALL);
        }),
        case("words not sent yet stay in the outbox, and are answered", |w| {
            w.disconnect("phone");
            w.say("phone", CHAT, "unsent");
            w.view(CHAT, false);
            w.hello("phone");
            w.read("phone");
            w.check(&without);
            w.settle();
            w.check(&without);
        }),
        case("notices twice, late, and of a chat never held", |w| {
            let at = w.now;
            for (chat, state, since) in [
                (CHAT, "back", 9),
                (CHAT, "gone", 5),
                (&id(7), "gone", 6),
                (CHAT, "gone", 20),
                (CHAT, "gone", 20),
                (CHAT, "back", 9),
            ] {
                let (channel, space) = (chat.to_string(), SPACE[6..].to_string());
                let frame = Frame::Access { channel, space, state: state.into(), since: at + since };
                w.dev("phone").inbox.push(frame);
            }
            w.settle();
            w.check(&without);
        }),
    ])
}

#[test]
fn the_shared_cases_are_what_this_core_does() {
    let about = "A lost chat is kept and hidden (D-453, SYNC 6.5). Made by crates/chorus-core/src/sync/kept/tests/shared.rs. \
            Every step is one thing the host does, then saves: `open` (from what it stored) and connect, a `frame` read, \
        a `create`, the socket `closed`; `out` is what the core wants sent. `check`: the texts in view, the stored rows by id with their seq, and the lost chats as the screens are told of them.";
    // one step a line, for the diff
    let mut text = json!({"about": about, "device_id": "phone", "node": 1, "caps": [CAP_ACCESS1]}).to_string();
    text.truncate(text.len() - 1);
    text += ",\n\"cases\":[";
    for (n, case) in cases().as_array().unwrap().iter().enumerate() {
        text += &format!("{}\n{{\"name\":{},\"steps\":[", if n > 0 { "," } else { "" }, case["name"]);
        for (n, step) in case["steps"].as_array().unwrap().iter().enumerate() {
            text += &format!("{}\n {step}", if n > 0 { "," } else { "" });
        }
        text += "\n]}";
    }
    text += "\n]}\n";
    if std::env::var_os("CHORUS_FIXTURES_BLESS").is_some() {
        std::fs::create_dir_all(std::path::Path::new(FILE).parent().unwrap()).unwrap();
        std::fs::write(FILE, &text).unwrap();
    }
    let have = std::fs::read_to_string(FILE).unwrap_or_default().replace("\r\n", "\n");
    assert!(have == text, "fixtures/sync/access.json is not what this core does: run with CHORUS_FIXTURES_BLESS=1");
}

/// The same steps through the text API both hosts call.
#[test]
fn the_shared_cases_run_through_the_text_api() {
    use crate::api::JsonReplica;
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(FILE).unwrap()).unwrap();
    for c in fixture["cases"].as_array().unwrap() {
        let name = c["name"].as_str().unwrap();
        let (mut rows, mut meta, mut hlc) = (BTreeMap::<String, Value>::new(), String::new(), String::new());
        let mut r = JsonReplica::begin("phone", 1, "", "").unwrap();
        for (n, step) in c["steps"].as_array().unwrap().iter().enumerate() {
            let out = if let Some(open) = step.get("open") {
                if open["again"] == true {
                    let stored = Value::Array(rows.values().cloned().collect()).to_string();
                    r = JsonReplica::restore_records("phone", 1, &meta, &stored, &hlc).unwrap();
                }
                r.set_caps(&fixture["caps"].to_string()).unwrap();
                if open["clock"].is_null() {
                    continue;
                }
                r.connect(&open["clock"].to_string(), "t").unwrap();
                None
            } else if let Some(f) = step.get("frame") {
                Some(r.on_frame_records(&f.to_string(), step["now"].as_i64().unwrap()).unwrap())
            } else if let Some(new) = step.get("create") {
                let random: Vec<u8> = serde_json::from_value(step["random"].clone()).unwrap();
                let made = r.create_records(&new.to_string(), &step["device"].to_string(), &random).unwrap();
                Some(serde_json::from_str::<Value>(&made).unwrap()["frames"].to_string())
            } else {
                if step.get("closed").is_some() {
                    r.disconnect();
                }
                None
            };
            if let Some(out) = out {
                let out: Vec<String> = serde_json::from_str(&out).unwrap();
                let out: Vec<Value> = out.iter().map(|f| serde_json::from_str(f).unwrap()).collect();
                assert_eq!(Value::Array(out), step["out"], "{name}, step {n}");
            }
            let packet: Value = serde_json::from_str(&r.take_record_changes()).unwrap();
            for row in packet["ops"].as_array().unwrap() {
                rows.insert(row["id"].as_str().unwrap().into(), row.clone());
            }
            for id in packet["removed"].as_array().unwrap() {
                rows.remove(id.as_str().unwrap());
            }
            meta = packet["meta_json"].as_str().map_or(meta, str::to_string);
            hlc = packet["hlc_last"].as_str().unwrap().into();
            if let Some(check) = step.get("check") {
                let stored: BTreeMap<&String, Value> = rows
                    .iter()
                    .map(|(id, r)| {
                        (id, serde_json::from_str::<Value>(r["json"].as_str().unwrap()).unwrap()["seq"].clone())
                    })
                    .collect();
                assert_eq!(json!(stored), check["stored"], "{name}, step {n}");
                let view: Value = serde_json::from_str(&r.projection()).unwrap();
                let messages = view["rows"]["message"].as_object().cloned().unwrap_or_default();
                let mut shown: Vec<&str> = messages.values().filter_map(|m| m["fields"]["text"].as_str()).collect();
                shown.sort_unstable();
                assert_eq!(json!(shown), check["shown"], "{name}, step {n}");
                let lost: Value = serde_json::from_str(&r.lost_chats()).unwrap();
                assert_eq!(lost, check["lost"], "{name}, step {n}");
            }
        }
    }
}
