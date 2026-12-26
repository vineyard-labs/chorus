//! I2a2b step 4 (D-548): a remap's plan end to end, with the servers and devices of [`crate::held_e2e`]:
//! held while the server restarts, applied, and unpacked; its ops reach every device of the account, the
//! one that applied it too; a process killed in the middle of the unpack leaves nothing half made.
use std::io::BufRead;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use chorus_core::identity::held::{self as core_held, Part};
use chorus_core::sync::Frame;
use chorus_server::{auth, db, held, notifier, oplog};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::common;
use crate::held_e2e::{
    Dev, Srv, Watch, agree, caught_up, committed, committed_by, config, enrol, follow, follower_never_sees,
    held_account, link, member, none_lost, serve, switch,
};

const MINUTE: i64 = 60_000;

/// Rin in front and Zed split ([`held_account`]), then Kit switched in: they have @wren, and Kb and a group
/// are there to take over.
struct Planned {
    zed: String,
    rin: String,
    kit: String,
    kb: String,
    group: String,
    /// The switch to Kit.
    switched: String,
}

async fn planned(phone: &mut Dev) -> Planned {
    let set = held_account(phone, ["Zed", "Zia", "Zoe", "Rin"]).await;
    let (kit, kb) = (member(phone, "Kit").await, member(phone, "Kb").await);
    let scope = phone.own_scope();
    phone.write("member.set", &scope, Some(&kit), json!({"handles": ["wren"]})).await;
    let group = chorus_core::id::new_id(chorus_server::now_ms() as u64, rand::random());
    phone.write("group.create", &scope, Some(&group), json!({"name": "Littles"})).await;
    let switched = switch(phone, &kit).await;
    phone.drain().await;
    Planned { zed: set.id("Zed").into(), rin: set.id("Rin").into(), kit, kb, group, switched }
}

impl Planned {
    /// Kit replaced by Kb: archived, the handle and the place in the group to Kb, `trash` to Trash.
    async fn replace(&self, d: &mut Dev, trash: &[&str]) -> String {
        let remap = chorus_core::id::new_id(chorus_server::now_ms() as u64, rand::random());
        let edits = json!([
            {"kind": "member.archive", "entity_id": self.kit, "payload": {}},
            {"kind": "handle.move", "payload": {"handle": "wren", "from": self.kit, "to": self.kb}},
            {"kind": "group.add_member", "entity_id": self.group, "payload": {"member_id": self.kb}},
        ]);
        let payload = json!({
            "effective_at": chorus_server::now_ms() - 10 * MINUTE, "scope": "partial",
            "entries": [{"id": "e1", "from": [self.kit], "to": [self.kb], "mode": "recreated", "past": "heirs"}],
            "plan": {"edits": edits, "trash": trash},
        });
        let scope = d.own_scope();
        d.write("remap.create", &scope, Some(&remap), payload).await
    }

    /// Two switches of this device from before the one in front, Kit, and then Rin, which `s` then has.
    async fn earlier_switches(&self, s: &Srv, d: &mut Dev) {
        let (scope, account, now) = (d.own_scope(), d.account(), chorus_server::now_ms());
        for (who, at) in [(&self.kit, now - 5 * MINUTE), (&self.rin, now - 4 * MINUTE)] {
            let entries = json!([{"subject_type": "member", "subject_id": who, "layer_id": "front"}]);
            let payload = json!({"action": "switch", "effective_at": at, "entries": entries});
            let op = d.write("front.change", &scope, Some(&account), payload).await;
            committed(s, &op).await;
        }
    }
}

async fn apply(d: &mut Dev, header: &str) -> String {
    let scope = d.own_scope();
    let payload = json!({"review_id": core_held::item_id(header, &Part::Whole), "resolution": "apply"});
    d.write("front.review_resolve", &scope, None, payload).await
}

fn waits(s: &Srv, account: &str, header: &str) -> bool {
    let _g = held::enable_ident3_for_test();
    let ledger = held::load_whole_ledger(&s.conn(), account).unwrap().unwrap();
    ledger.outcomes.get(header) == Some(&core_held::Outcome::Waiting)
}

fn derived(header: &str, name: &str) -> String {
    Uuid::new_v5(&Uuid::parse_str(header).unwrap(), name.as_bytes()).to_string()
}

/// The ids of what [`Planned::replace`] is unpacked to, `trash` switches included.
fn unpacked(header: &str, trash: usize) -> Vec<String> {
    let edits = ["edits:0", "edits:1", "edits:1:to", "edits:2", "edits:marker"].map(String::from);
    let trash = (0..trash).map(|n| format!("trash:{n}")).chain(["trash:marker".into()]);
    edits.into_iter().chain(trash).map(|name| derived(header, &name)).collect()
}

/// What the server made of plans, in log order (their ids are derived, UUIDv5; its other ops' are not).
fn made(conn: &rusqlite::Connection) -> Vec<String> {
    let sql = "SELECT id FROM op WHERE device_id = 'server' AND substr(id, 15, 1) = '5' ORDER BY seq";
    let mut st = conn.prepare(sql).unwrap();
    st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

/// Whether Kit is archived, who has the handle, and whether Kb is in the group: on the server, and as `d`
/// shows it.
fn edited(s: &Srv, p: &Planned) -> (bool, Value, Value, bool) {
    let conn = s.conn();
    let of = |id: &str| -> (bool, Value) {
        let sql = "SELECT archived_at IS NOT NULL, handles FROM member WHERE id = ?1";
        let row = conn.query_row(sql, [id], |r| Ok((r.get(0)?, r.get::<_, String>(1)?))).unwrap();
        (row.0, serde_json::from_str(&row.1).unwrap())
    };
    let sql = "SELECT EXISTS(SELECT 1 FROM group_membership WHERE group_id = ?1 AND member_id = ?2 AND is_present)";
    let grouped = conn.query_row(sql, [&p.group, &p.kb], |r| r.get(0)).unwrap();
    (of(&p.kit).0, of(&p.kit).1, of(&p.kb).1, grouped)
}

fn edited_on(d: &mut Dev, p: &Planned) -> (bool, Value, Value, bool) {
    let shown = d.replica.projection();
    let of = |id: &str, field: &str| shown.row("member", id).unwrap().fields.get(field).cloned().unwrap_or_default();
    let handles = |id: &str| Some(of(id, "handles")).filter(|h| !h.is_null()).unwrap_or(json!([]));
    let key = format!("{}|{}", p.group, json!({"member_id": p.kb}));
    let grouped = shown.sets.get("group_membership").and_then(|s| s.get(&key)).copied().unwrap_or(false);
    (!of(&p.kit, "archived_at").is_null(), handles(&p.kit), handles(&p.kb), grouped)
}

const BEFORE: fn() -> (bool, Value, Value, bool) = || (false, json!(["wren"]), json!([]), false);
const AFTER: fn() -> (bool, Value, Value, bool) = || (true, json!([]), json!(["wren"]), true);

/// Everyone in front as `w`'s follower is shown them now.
fn follower_sees(s: &Srv, w: &Watch) -> String {
    notifier::follower_view(&s.conn(), &w.follower, &w.target).unwrap().unwrap()["entries"].to_string()
}

/// The laptop, offline, replaces Kit and plans Kit's switch and a held one for Trash, while the phone
/// writes switches the laptop never saw: the remap is held. The server restarts before the Apply. Then the
/// phone applies it: every device ends as the server, the follower keeps seeing Kit until their going is
/// revealed, and never sees the held switch. The follower's own app, connected all the while, is sent
/// nothing: not of the held remap, not of the Apply, not of what the server makes of the plan.
#[tokio::test(flavor = "multi_thread")]
async fn e2e_held_remap_with_a_plan_across_a_restart() {
    let dir = common::TestDir::new("unpack-e2e-restart");
    let mut s = serve(config(dir.join("data"), &dir.join("backups")), true).await;
    let sys = enrol(&s, auth::InviteKind::System, 91, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, 92, "alex").await;
    let watch = Watch {
        follower: friend["account_id"].as_str().unwrap().to_string(),
        target: sys["account_id"].as_str().unwrap().to_string(),
    };
    let lap = link(&s, &sys, 93).await;
    let mut phone = Dev::new("phone", &sys, 1);
    let mut laptop = Dev::new("laptop", &lap, 2);
    let mut other = Dev::new("the follower's", &friend, 3);
    phone.connect(&s).await;
    phone.drain().await;
    follow(&s, &friend, &mut phone, "stars").await;
    let p = planned(&mut phone).await;
    let held_switch = switch(&mut phone, &p.zed).await;
    phone.drain().await;
    laptop.connect(&s).await;
    caught_up(&s, &mut laptop, &[p.switched.clone(), held_switch.clone()]).await;
    let held = [p.zed.as_str(), p.kb.as_str(), "Zed", "Kb"];
    follower_never_sees(&s, &watch, &held, Some(&p.kit), "set up");
    agree(&s, &mut laptop, "set up");
    other.connect(&s).await;
    other.drain().await;
    let nothing = Vec::<Frame>::new();

    laptop.drop_socket();
    let header = p.replace(&mut laptop, &[&p.switched, &held_switch]).await;
    p.earlier_switches(&s, &mut phone).await;
    phone.drain().await;
    laptop.connect(&s).await;
    committed_by(&s, &mut laptop, &header).await;
    for d in [&mut phone, &mut laptop] {
        caught_up(&s, d, std::slice::from_ref(&header)).await;
    }
    assert!(waits(&s, &watch.target, &header), "precondition: held");
    let all_agree = |s: &Srv, phone: &mut Dev, laptop: &mut Dev, want: (bool, Value, Value, bool), tag: &str| {
        assert_eq!(edited(s, &p), want, "{tag}: the server");
        for d in [phone, laptop] {
            agree(s, d, tag);
            assert_eq!(edited_on(d, &p), want, "{tag}: a device");
        }
    };
    all_agree(&s, &mut phone, &mut laptop, BEFORE(), "held");
    assert_eq!(other.frames().await, nothing, "held");
    follower_never_sees(&s, &watch, &held, Some(&p.kit), "held");

    let cfg = s.stop().await;
    s = serve(cfg, true).await;
    assert_eq!(made(&s.conn()), Vec::<String>::new(), "a start unpacks nothing that waits");
    for d in [&mut phone, &mut laptop, &mut other] {
        d.reload();
        d.connect(&s).await;
        d.drain().await;
    }
    assert!(waits(&s, &watch.target, &header), "still held");
    all_agree(&s, &mut phone, &mut laptop, BEFORE(), "restarted");
    follower_never_sees(&s, &watch, &held, Some(&p.kit), "restarted");

    let decided = apply(&mut phone, &header).await;
    committed(&s, &decided).await;
    let sees = follower_sees(&s, &watch);
    assert!(sees.contains(&p.kit) && !sees.contains(&p.rin), "Kit does not go away early: {sees}");
    notifier::process_due(&s.conn(), chorus_server::now_ms()).unwrap();
    assert_eq!(follower_sees(&s, &watch), sees, "nor at the next tick");
    assert_eq!(made(&s.conn()), unpacked(&header, 2));
    for d in [&mut phone, &mut laptop] {
        caught_up(&s, d, &unpacked(&header, 2)).await;
    }
    all_agree(&s, &mut phone, &mut laptop, AFTER(), "applied");
    assert_eq!(other.frames().await, nothing, "applied");
    let scope = other.own_scope();
    let own = other.write("pref.set", &scope, None, json!({"device": "", "key": "notify_chat", "value": {}})).await;
    committed_by(&s, &mut other, &own).await;
    assert!(!other.rows.contains_key(&header), "and what it is sent for itself has nothing of it");
    follower_never_sees(&s, &watch, &held, Some(&p.rin), "applied");
    assert!(!follower_sees(&s, &watch).contains(&p.kit), "who was there before Kit's switch is in front again");

    // and again after another start, for a device that comes back with what it saved
    let cfg = s.stop().await;
    s = serve(cfg, true).await;
    laptop.reload();
    laptop.connect(&s).await;
    laptop.drain().await;
    phone.reload();
    phone.connect(&s).await;
    phone.drain().await;
    assert_eq!(made(&s.conn()), unpacked(&header, 2), "nothing is made twice");
    all_agree(&s, &mut phone, &mut laptop, AFTER(), "the end");
    follower_never_sees(&s, &watch, &held, Some(&p.rin), "the end");
    none_lost(&s, &[&phone, &laptop], "the end");
    drop((phone, laptop));
    drop(s);
}

/// The server's fan-out leaves out the device that pushed, which has what it wrote. What the server made
/// of a plan it does not have: it gets those ops like every other device, whether its push was a remap that
/// applies at once or the Apply of a held one.
#[tokio::test(flavor = "multi_thread")]
async fn unpacked_ops_reach_the_pusher() {
    for held_first in [false, true] {
        let dir = common::TestDir::new("unpack-e2e-pusher");
        let s = serve(config(dir.join("data"), &dir.join("backups")), true).await;
        let sys = enrol(&s, auth::InviteKind::System, 94, "stars").await;
        let lap = link(&s, &sys, 95).await;
        let mut phone = Dev::new("phone", &sys, 1);
        let mut laptop = Dev::new("laptop", &lap, 2);
        phone.connect(&s).await;
        phone.drain().await;
        let p = planned(&mut phone).await;
        laptop.connect(&s).await;
        caught_up(&s, &mut laptop, std::slice::from_ref(&p.switched)).await;
        let header = if held_first {
            laptop.drop_socket();
            let header = p.replace(&mut laptop, &[&p.switched]).await;
            p.earlier_switches(&s, &mut phone).await;
            phone.drain().await;
            laptop.connect(&s).await;
            committed_by(&s, &mut laptop, &header).await;
            caught_up(&s, &mut phone, std::slice::from_ref(&header)).await;
            assert_eq!(made(&s.conn()), Vec::<String>::new(), "precondition: held");
            apply(&mut phone, &header).await;
            header
        } else {
            p.replace(&mut phone, &[&p.switched]).await
        };
        let want = unpacked(&header, 1);
        committed(&s, &derived(&header, "trash:marker")).await;
        assert_eq!(made(&s.conn()), want, "held first: {held_first}");
        // live, over the sockets that are open
        for d in [&mut phone, &mut laptop] {
            caught_up(&s, d, &want).await;
            assert_eq!(edited_on(d, &p), AFTER(), "held first: {held_first}");
            agree(&s, d, "unpacked");
        }
        none_lost(&s, &[&phone, &laptop], "unpacked");
    }
}

// ─── a process killed in the middle of an unpack ─────────────────────────────

/// Where the child of [`killed_in_the_middle_of_an_unpack_nothing_is_half_made`] has its data.
const DATA: &str = "CHORUS_TEST_KILLED_SERVER";
const SERVING: &str = "serving at ";
const STOPPED: &str = "stopped in the middle";

/// A log that stops the process's work for good where an entry of a plan is refused.
#[derive(Clone)]
struct StopThere;

impl std::io::Write for StopThere {
    fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
        if String::from_utf8_lossy(line).contains("a remap's planned change can't be applied") {
            println!("\n{STOPPED}");
            loop {
                std::thread::park();
            }
        }
        Ok(line.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Not a test of its own: the server that is killed, in a process of its own.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "the child process of killed_in_the_middle_of_an_unpack_nothing_is_half_made"]
async fn server_to_be_killed() {
    let Some(dir) = std::env::var_os(DATA).map(std::path::PathBuf::from) else { return };
    let log = tracing_subscriber::fmt().with_writer(|| StopThere).with_ansi(false).finish();
    tracing::subscriber::set_global_default(log).unwrap();
    let s = serve(config(dir.join("data"), &dir.join("backups")), true).await;
    println!("\n{SERVING}{}", s.base);
    std::future::pending::<()>().await;
}

/// The child, and what it says; killed when dropped.
struct Doomed(Child, std::sync::mpsc::Receiver<String>);

impl Doomed {
    fn start(dir: &common::TestDir) -> Doomed {
        let name = "remap_unpack_e2e::server_to_be_killed";
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--ignored", "--nocapture", "--test-threads=1"])
            .env(DATA, dir.join(""))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = std::io::BufReader::new(child.stdout.take().unwrap());
        let (said, says) = std::sync::mpsc::channel();
        std::thread::spawn(move || out.lines().map_while(Result::ok).try_for_each(|line| said.send(line)));
        Doomed(child, says)
    }

    /// The rest of the line that starts with `what`.
    fn says(&self, what: &str) -> String {
        tokio::task::block_in_place(|| {
            loop {
                let line = self.1.recv_timeout(Duration::from_secs(60)).expect("the child got there");
                if let Some(rest) = line.strip_prefix(what) {
                    return rest.to_string();
                }
            }
        })
    }

    fn kill(mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

impl Drop for Doomed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Refuse every op for which `when` holds, or none, with the server stopped. An entry of a plan that is
/// refused is logged, which is where the child stops.
fn refuse(cfg: &chorus_server::config::Config, when: Option<&str>) {
    let _on = held::enable_ident3_for_test();
    let conn = db::open(&cfg.db_path()).unwrap();
    conn.execute_batch("DROP TRIGGER IF EXISTS refuse_for_test").unwrap();
    if let Some(when) = when {
        let sql = format!(
            "CREATE TRIGGER refuse_for_test BEFORE INSERT ON op WHEN {when} BEGIN SELECT RAISE(ABORT, 'refused'); END"
        );
        conn.execute_batch(&sql).unwrap();
    }
}

/// A process killed in the middle of an unpack (an entry stored, one refused, the rest still to come)
/// leaves nothing of it: when it was a push, the push is not there either, and the device sends it again;
/// when it was a start, the next one does all of it. Either way everything is made once.
#[tokio::test(flavor = "multi_thread")]
async fn killed_in_the_middle_of_an_unpack_nothing_is_half_made() {
    for at_start in [false, true] {
        let tag = if at_start { "a start" } else { "a push" };
        let dir = common::TestDir::new("unpack-e2e-killed");
        let mut s = serve(config(dir.join("data"), &dir.join("backups")), true).await;
        let sys = enrol(&s, auth::InviteKind::System, 96, "stars").await;
        let lap = link(&s, &sys, 97).await;
        let account = sys["account_id"].as_str().unwrap().to_string();
        let mut phone = Dev::new("phone", &sys, 1);
        let mut laptop = Dev::new("laptop", &lap, 2);
        phone.connect(&s).await;
        phone.drain().await;
        let p = planned(&mut phone).await;
        laptop.connect(&s).await;
        caught_up(&s, &mut laptop, std::slice::from_ref(&p.switched)).await;
        laptop.drop_socket();
        let header = p.replace(&mut laptop, &[&p.switched]).await;
        p.earlier_switches(&s, &mut phone).await;
        phone.drain().await;
        laptop.connect(&s).await;
        committed_by(&s, &mut laptop, &header).await;
        caught_up(&s, &mut phone, std::slice::from_ref(&header)).await;
        assert!(waits(&s, &account, &header), "precondition: held");
        phone.drop_socket();
        laptop.drop_socket();
        let mut cfg = s.stop().await;

        let mut decided = None;
        if at_start {
            // applied, while no part can be closed: both are still to be made at the next start
            refuse(&cfg, Some("NEW.kind = 'remap.unpacked'"));
            s = serve(cfg, true).await;
            phone.connect(&s).await;
            let op = apply(&mut phone, &header).await;
            committed_by(&s, &mut phone, &op).await;
            decided = Some(op);
            phone.drop_socket();
            assert!(!waits(&s, &account, &header) && made(&s.conn()).is_empty(), "precondition: applied, not unpacked");
            cfg = s.stop().await;
        }

        // the archive is stored, and nothing after it, when the process stops and is killed
        refuse(&cfg, Some(&format!("NEW.id = '{}'", derived(&header, "edits:1:to"))));
        let child = Doomed::start(&dir);
        if !at_start {
            phone.connect_to(&child.says(SERVING)).await;
            phone.drain().await;
            decided = Some(apply(&mut phone, &header).await);
        }
        child.says(STOPPED);
        child.kill();
        phone.drop_socket();
        refuse(&cfg, None);

        let decided = decided.unwrap();
        {
            let _on = held::enable_ident3_for_test();
            let conn = db::open(&cfg.db_path()).unwrap();
            assert_eq!(made(&conn), Vec::<String>::new(), "{tag}: nothing is half made");
            assert_eq!(oplog::by_id(&conn, &decided).unwrap().is_some(), at_start, "{tag}: the Apply");
            let archived: bool = conn
                .query_row("SELECT archived_at IS NOT NULL FROM member WHERE id = ?1", [&p.kit], |r| r.get(0))
                .unwrap();
            assert!(!archived, "{tag}");
        }
        s = serve(cfg, true).await;
        if at_start {
            assert_eq!(made(&s.conn()), unpacked(&header, 1), "{tag}: the next start makes all of it");
        } else {
            assert_eq!(made(&s.conn()), Vec::<String>::new(), "{tag}: it still waits");
            assert_eq!(edited(&s, &p), BEFORE(), "{tag}: it still waits");
        }
        // the phone sends the Apply again, if the server doesn't have it
        phone.reload();
        phone.connect(&s).await;
        committed_by(&s, &mut phone, &derived(&header, "trash:marker")).await;
        laptop.reload();
        laptop.connect(&s).await;
        for d in [&mut phone, &mut laptop] {
            caught_up(&s, d, &unpacked(&header, 1)).await;
        }
        assert_eq!(made(&s.conn()), unpacked(&header, 1), "{tag}: made once");
        assert_eq!(edited(&s, &p), AFTER(), "{tag}");
        for d in [&mut phone, &mut laptop] {
            assert_eq!(edited_on(d, &p), AFTER(), "{tag}");
            agree(&s, d, tag);
        }
        none_lost(&s, &[&phone, &laptop], tag);
        s.stop().await;
    }
}
