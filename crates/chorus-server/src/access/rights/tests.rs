//! The levels a permission is decided by (D-047, D-133), over a small space.

use super::*;
use crate::db;

/// A shared space `s` owned by `owner` with channel `ch`, a thread `th` under message `m` in it,
/// and members with the given roles.
fn space(kind: &str, roles: &[(&str, &str)]) -> Connection {
    let mut c = db::open_memory().unwrap();
    db::migrate(&mut c).unwrap();
    c.execute(
        "INSERT INTO space(id,kind,owner_account_id,roles,created_at) VALUES ('s',?1,'owner',
           '[{\"id\":\"mod\",\"name\":\"Mods\",\"perms\":[\"view\",\"send\",\"pin\",\"manage\"]}]',0)",
        [kind],
    )
    .unwrap();
    c.execute("INSERT INTO channel(id,space_id,kind,created_at) VALUES ('ch','s','text',0)", []).unwrap();
    c.execute("INSERT INTO message(id,channel_id,account_id,occurred_at) VALUES ('m','ch','owner',0)", []).unwrap();
    c.execute(
        "INSERT INTO channel(id,space_id,kind,parent_message_id,created_at) VALUES ('th','s','thread','m',0)",
        [],
    )
    .unwrap();
    for (account, role) in roles {
        c.execute(
            "INSERT INTO space_member(space_id,account_id,role,joined_hlc) VALUES ('s',?1,?2,'1:0:1')",
            [account, role],
        )
        .unwrap();
    }
    c
}

fn set(c: &Connection, target_type: &str, target: &str, allow: &[&str], deny: &[&str]) {
    c.execute(
        "INSERT OR REPLACE INTO channel_permission(channel_id,target_type,target_id,allow,deny,hlc)
         VALUES ('ch',?1,?2,?3,?4,'1:0:1')",
        params![target_type, target, serde_json::json!(allow).to_string(), serde_json::json!(deny).to_string()],
    )
    .unwrap();
}

/// The channel permissions the account has there.
fn perms_of(c: &Connection, account: &str, channel: &str) -> Vec<&'static str> {
    CHANNEL.iter().copied().filter(|p| can(c, account, channel, p).unwrap()).collect()
}

const CHANNEL: &[&str] = &["view", "send", "react", "thread", "pin", "manage", "attach", "poll", "aside"];
const MEMBER: &[&str] = &["view", "send", "react", "thread", "pin", "attach", "poll", "aside"];

#[test]
fn roles_give_their_base_permissions() {
    let c =
        space("shared", &[("mem", "member"), ("ro", "read_only"), ("adm", "admin"), ("m2", "mod"), ("odd", "nope")]);
    assert_eq!(perms_of(&c, "owner", "ch"), CHANNEL);
    assert_eq!(perms_of(&c, "adm", "ch"), CHANNEL);
    assert_eq!(perms_of(&c, "mem", "ch"), MEMBER);
    assert_eq!(perms_of(&c, "ro", "ch"), ["view", "react", "attach", "poll", "aside"]);
    assert_eq!(
        perms_of(&c, "m2", "ch"),
        ["view", "send", "pin", "manage", "attach", "poll", "aside"],
        "a custom role has what it lists, and what every role had before D-133"
    );
    assert!(perms_of(&c, "odd", "ch").is_empty(), "an unknown role has nothing");
    assert!(perms_of(&c, "stranger", "ch").is_empty());
    assert!(perms_of(&c, "mem", "missing").is_empty(), "an unknown channel grants nothing");
    assert_eq!(perms_of(&c, "mem", "th"), perms_of(&c, "mem", "ch"), "a thread has its parent's channel's");
}

#[test]
fn the_most_specific_override_decides_and_deny_wins_a_tie() {
    let c = space("shared", &[("mem", "member"), ("ro", "read_only"), ("adm", "admin")]);
    // a private channel: nobody but the owner and admins…
    set(&c, "role", "everyone", &[], &["view"]);
    assert!(perms_of(&c, "mem", "ch").is_empty(), "no view, nothing else either");
    assert!(perms_of(&c, "ro", "th").is_empty());
    assert_eq!(perms_of(&c, "adm", "ch"), CHANNEL, "admins aren't bound by overrides");
    // …but read_only members may look, and one member may talk
    set(&c, "role", "read_only", &["view"], &[]);
    assert_eq!(perms_of(&c, "ro", "ch"), ["view", "react", "attach", "poll", "aside"]);
    set(&c, "account", "mem", &["view", "manage"], &[]);
    assert_eq!(perms_of(&c, "mem", "ch"), CHANNEL, "the account level beats the everyone level");
    // at one level, deny beats allow
    set(&c, "account", "mem", &["view", "send"], &["send"]);
    assert_eq!(perms_of(&c, "mem", "ch"), ["view", "react", "thread", "pin", "attach", "poll", "aside"]);
    // a role deny beats an everyone allow, and an account allow beats a role deny
    set(&c, "role", "everyone", &["manage"], &[]);
    set(&c, "role", "member", &[], &["manage", "pin"]);
    set(&c, "account", "mem", &["pin"], &[]);
    assert_eq!(perms_of(&c, "mem", "ch"), MEMBER);
}

fn set_space(c: &Connection, target_type: &str, target: &str, allow: &[&str], deny: &[&str]) {
    c.execute(
        "INSERT OR REPLACE INTO space_permission(space_id,target_type,target_id,allow,deny,hlc)
         VALUES ('s',?1,?2,?3,?4,'1:0:1')",
        params![target_type, target, serde_json::json!(allow).to_string(), serde_json::json!(deny).to_string()],
    )
    .unwrap();
}

#[test]
fn space_levels_sit_under_the_channel_ones() {
    let c = space("shared", &[("mem", "member"), ("ro", "read_only"), ("adm", "admin")]);
    assert!(!can_space(&c, "mem", "s", "invite").unwrap(), "inviting starts off");
    assert!(can_space(&c, "mem", "s", "history").unwrap(), "history starts on, as before");
    assert!(can_space(&c, "adm", "s", "invite").unwrap() && can_space(&c, "owner", "s", "invite").unwrap());
    assert!(!can_space(&c, "stranger", "s", "history").unwrap());
    set_space(&c, "role", "everyone", &["invite"], &["history", "attach"]);
    assert!(can_space(&c, "mem", "s", "invite").unwrap() && !can_space(&c, "ro", "s", "history").unwrap());
    assert!(!can(&c, "mem", "ch", "attach").unwrap(), "a space-wide deny reaches every channel");
    assert!(!can(&c, "mem", "th", "attach").unwrap(), "and its threads");
    set(&c, "role", "everyone", &["attach"], &[]);
    assert!(can(&c, "mem", "ch", "attach").unwrap(), "a channel's override beats the space's");
    set_space(&c, "role", "member", &[], &["attach"]);
    assert!(!can(&c, "mem", "ch", "attach").unwrap(), "a role beats everyone, wherever set");
    set_space(&c, "account", "mem", &["attach"], &[]);
    assert!(can(&c, "mem", "ch", "attach").unwrap(), "the account beats its role");
    assert!(can(&c, "adm", "ch", "attach").unwrap() && can_space(&c, "adm", "s", "history").unwrap());
}

#[test]
fn guests_and_dms() {
    let c = space("shared", &[("mem", "member")]);
    set(&c, "role", "everyone", &["view"], &[]);
    assert!(perms_of(&c, "guest", "ch").is_empty(), "role overrides never reach a guest");
    set(&c, "account", "guest", &["view", "react"], &[]);
    assert_eq!(perms_of(&c, "guest", "ch"), ["view", "react"]);
    c.execute(
        "INSERT INTO space_permission(space_id,target_type,target_id,allow,deny,hlc) VALUES ('s','account','guest','[\"send\"]','[]','1:0:1')",
        [],
    )
    .unwrap();
    assert_eq!(perms_of(&c, "guest", "ch"), ["view", "react"], "the space's overrides never reach a guest");
    assert!(!is_member(&c, "guest", "s").unwrap());
    crate::access::scope::refresh(&c, "guest", "s").unwrap();
    let has = |c: &Connection| -> bool {
        c.query_row("SELECT EXISTS(SELECT 1 FROM scope_access WHERE account_id='guest' AND scope='space:s')", [], |r| {
            r.get(0)
        })
        .unwrap()
    };
    assert!(has(&c), "an account allowed to view a channel gets the space's scope");
    set(&c, "account", "guest", &["view"], &["view"]);
    crate::access::scope::refresh(&c, "guest", "s").unwrap();
    assert!(!has(&c), "and loses it with the last such override");

    let dm = space("dm", &[("a", "member"), ("b", "member")]);
    set(&dm, "account", "b", &[], &["send"]);
    assert_eq!(perms_of(&dm, "b", "ch"), CHANNEL, "in a DM both sides can do everything");
    assert!(can_space(&dm, "b", "s", "history").unwrap() && can_space(&dm, "b", "s", "invite").unwrap());
}
