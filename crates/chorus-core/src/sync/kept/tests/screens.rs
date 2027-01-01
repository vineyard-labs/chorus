//! What the screens are told of the lost chats ([`MemStore::lost_chats`]), live and after a restart.

use super::*;

impl World {
    /// The answer, which a restart does not change.
    fn lost(&mut self) -> Value {
        let live = self.dev("phone").r.store.lost_chats();
        let disk = self.dev("phone").disk.clone();
        let rows: Vec<Op> = disk.rows.values().map(|r| serde_json::from_str(r).unwrap()).collect();
        let meta = disk.meta.map(|m| serde_json::from_str(&m).unwrap());
        let again = Replica::restore("phone", 1, meta, rows, Some(disk.hlc));
        assert_eq!(again.store.lost_chats(), live, "opened again");
        live
    }
}

fn keys(v: &Value) -> Vec<&str> {
    v.as_object().map(|o| o.keys().map(String::as_str).collect()).unwrap_or_default()
}

#[test]
fn a_lost_chat_is_told_with_its_name_its_time_and_its_place() {
    let mut w = talk();
    w.write("friend", "space.create", &SPACE[6..], json!({"kind": "shared", "name": "ours"}));
    w.write("friend", "channel.set", CHAT, json!({"name": "the den"}));
    let last = w.say("friend", CHAT, "the last of it");
    let written = w.dev("phone").r.projection().row("message", &last).unwrap().fields["occurred_at"].clone();
    assert_eq!(w.lost(), json!({}));

    w.view(CHAT, false);
    let since = w.now;
    w.settle();
    let lost = w.lost();
    assert_eq!(lost["since"], json!({CHAT: since}));
    assert_eq!(lost["last"], json!({CHAT: written}));
    assert_eq!(keys(&lost["rows"]["channel"]), [CHAT]);
    assert_eq!(lost["rows"]["channel"][CHAT]["fields"]["name"], "the den");
    assert_eq!(lost["rows"]["space"][&SPACE[6..]]["fields"]["name"], "ours");
    // a name and two times, and no word of it
    let text = lost.to_string();
    assert!(!ALL.iter().any(|t| text.contains(t)) && !text.contains("the last of it"), "{text}");

    w.regain(CHAT);
    assert_eq!(w.lost(), json!({}));
}

#[test]
fn a_lost_thread_is_told_too() {
    let mut w = talk();
    let top = w.say("friend", CHAT, "top");
    let thread = json!({"space_id": &SPACE[6..], "kind": "thread", "name": "t", "parent_message_id": top});
    w.write("friend", "channel.create", &id(9), thread);
    w.lose(CHAT);
    let lost = w.lost();
    assert_eq!(keys(&lost["since"]), keys(&lost["rows"]["channel"]));
    assert!(lost["since"][CHAT].is_i64() && lost["since"][&id(9)].is_i64(), "{lost}");
}

/// Nothing to grey: the device holds no row of it, or somebody deleted it before it went.
#[test]
fn a_chat_it_cannot_name_has_no_row() {
    let mut w = talk();
    w.lose(&id(7));
    let lost = w.lost();
    assert_eq!((keys(&lost["since"]), keys(&lost["rows"]["channel"])), (vec![id(7).as_str()], vec![]));
    w.write("friend", "channel.delete", OTHER, json!({}));
    w.lose(OTHER);
    let lost = w.lost();
    assert!(lost["since"][OTHER].is_i64() && keys(&lost["rows"]["channel"]).is_empty(), "{lost}");
}

/// The whole space went while the app was closed: its chats are still named.
#[test]
fn the_chats_of_a_lost_space_are_named() {
    let mut w = talk();
    w.server.grant("me", "account:me");
    w.write("friend", "space.create", &SPACE[6..], json!({"kind": "shared", "name": "ours"}));
    w.disconnect("phone");
    w.view(CHAT, false);
    w.view(OTHER, false);
    w.space(false);
    w.connect("phone");
    let lost = w.lost();
    assert_eq!(keys(&lost["rows"]["channel"]), [CHAT, OTHER]);
}
