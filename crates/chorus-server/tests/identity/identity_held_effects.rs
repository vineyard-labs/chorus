//! I2a2a round 3: what one op does to *earlier* ops through the held ledger, and what followers and
//! spaces may learn of it (IDENTITY §8.3 to §8.5, D-544). `identity_held` has the ledger itself.

use chorus_core::identity::held as core_held;
use chorus_core::op::Op;
use chorus_server::ingest::Session;
use chorus_server::{backup, held, notifier, space_fronts};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::identity_held::{
    Env, holds_on_op, make_account, mk_op, own_body_ids, published_body_ids, push, resolve_op, seed_members,
    setup_shared_space, split_op, switch_op, uid,
};

pub(crate) const T: i64 = 1_795_000_100_000;
const HOUR: i64 = 3_600_000;

/// `bob` follows `acct` and is granted `fronts` and the custom layer `quiet`, with no delay.
fn follow(conn: &Connection, follower: &str, acct: &str, fronts: &[&str]) {
    let ceiling = json!({
        "share_current_front": true,
        "switch_notifications": true,
        "delay": {"min_s": 0, "max_s": 0},
        "allow_now": true,
        "levels": ["front", "cocon", "present"],
        "layers": ["quiet"],
        "fronts": fronts,
    });
    conn.execute(
        "INSERT INTO follow(id,follower_account_id,target_account_id,status,ceiling,prefs,created_at)
         VALUES (?1,?2,?3,'active',?4,'{}',1000)",
        params![uid(4), follower, acct, ceiling.to_string()],
    )
    .unwrap();
}

pub(crate) struct World {
    pub(crate) env: Env,
    pub(crate) lock: chorus_server::server_lock::ServerLock,
    pub(crate) conn: Connection,
    pub(crate) acct: String,
    pub(crate) bob: String,
    pub(crate) space: String,
    pub(crate) s1: Session,
    pub(crate) s2: Session,
    pub(crate) kit: String,
    pub(crate) kb: String,
    pub(crate) kc: String,
    pub(crate) rin: String,
}

/// Alice with four members, followed by bob, sharing her front with bob's space; holds are on.
pub(crate) fn world(tag: &str, fronts: &[&str]) -> World {
    let env = Env::new(tag);
    let (lock, conn) = env.open_server();
    let (acct, bob, space) = (uid(1), uid(2), uid(3));
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let _ = make_account(&conn, &bob, "bob");
    follow(&conn, &bob, &acct, fronts);
    setup_shared_space(&conn, &space, &acct, &bob);
    let (kit, kb, kc, rin) = (uid(10), uid(11), uid(12), uid(13));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc"), (&rin, "Rin")], 20);
    push(&conn, &s1, holds_on_op(&s1, 30), T, false);
    World { env, lock, conn, acct, bob, space, s1, s2, kit, kb, kc, rin }
}

impl World {
    /// The server stopped and started again on the same data.
    pub(crate) fn restarted(self) -> World {
        let World { env, lock, conn, .. } = self;
        drop((conn, lock));
        let (lock, conn) = env.open_server();
        World { env, lock, conn, ..self }
    }

    /// Everything due at `at` goes out, as the server's worker does it.
    pub(crate) fn deliver(&self, at: i64) {
        notifier::process_due(&self.conn, at).unwrap();
        space_fronts::process_due(&self.conn, at).unwrap();
        chorus_server::identity_release::tick(&self.conn, at).unwrap();
    }

    /// What bob is shown of alice's front `id` ('' is Body), as stored.
    pub(crate) fn shown(&self, id: &str) -> String {
        self.conn
            .query_row(
                "SELECT entries FROM follower_front_view WHERE follower_account_id=?1 AND target_account_id=?2 AND front_id=?3",
                params![self.bob, self.acct, id],
                |r| r.get(0),
            )
            .optional()
            .unwrap()
            .unwrap_or_default()
    }

    pub(crate) fn space_view(&self) -> String {
        space_fronts::list(&self.conn, &self.bob, &self.space).unwrap().to_string()
    }

    /// The follow and the space of `world` have no ops, so a rebuild would not make them.
    pub(crate) fn backup_ok(&self) {
        for table in ["follow", "space_sharing", "space_member", "space"] {
            self.conn.execute(&format!("DELETE FROM {table}"), []).unwrap();
        }
        let snap = backup::create(&self.env.cfg, None).unwrap();
        backup::check_restorable(&snap, &self.env.root).unwrap();
    }

    pub(crate) fn define(&self, n: u64, id: &str, payload: Value) -> Op {
        mk_op(&self.s1, n, "front.define", 1, Some(id), 0, payload)
    }
}

pub(crate) fn reverse(s: &Session, n: u64, remap: &str, reversed: bool) -> Op {
    mk_op(s, n, "remap.reverse", 1, Some(remap), 0, json!({"reversed": reversed}))
}

pub(crate) fn legacy_switch(s: &Session, n: u64, member: &str, at: i64) -> Op {
    let mut o = mk_op(
        s,
        n,
        "front.switch",
        1,
        Some(&s.account_id),
        0,
        json!({"entries": [{"subject_type": "member", "subject_id": member, "level": "front"}]}),
    );
    o.device_at = at;
    o
}

/// A split that was held `late`, applied while it was reversed, and brought back: only now does it
/// make the older switch ambiguous. The op that does it is no front op, so everything derived from
/// the older switch must be told: own front, SQL timeline, cached pools, follower, space, backup.
#[test]
fn bringing_back_an_applied_remap_holds_the_older_switch_everywhere() {
    let _g = held::enable_ident3_for_test();
    for legacy in [false, true] {
        let mirror = uid(5);
        let w = world(&format!("fx-unreverse-{legacy}"), &[&mirror]);
        if !legacy {
            let mirrored = json!({"name": "Mirror", "follow_source": w.acct, "notification_layers": ["front"]});
            push(&w.conn, &w.s1, w.define(31, &mirror, mirrored), T, false);
        }
        let sw = if legacy { legacy_switch(&w.s1, 32, &w.kit, T) } else { switch_op(&w.s1, 32, &w.kit, T) };
        push(&w.conn, &w.s1, sw, T, false);
        w.deliver(T + HOUR);
        assert!(w.shown("").contains(&w.kit) && w.space_view().contains(&w.kit), "precondition: Kit is shown");

        // another device split Kit without having seen the switch: held; reversed; then applied
        let remap = uid(50);
        let held_split = push(&w.conn, &w.s2, split_op(&w.s2, 33, &remap, &w.kit, &w.kb, &w.kc, 0), T + HOUR, false);
        push(&w.conn, &w.s1, reverse(&w.s1, 34, &remap, true), T + HOUR + 1, false);
        let item = core_held::item_id(&held_split.id, &core_held::Part::Whole);
        push(&w.conn, &w.s1, resolve_op(&w.s1, 35, &item, "apply"), T + HOUR + 2, false);
        let pool = || {
            chorus_server::access::identity::present_pool_current(&w.conn, &w.acct, "", "mentions", T + 2 * HOUR)
                .unwrap()
        };
        assert!(pool().iter().any(|e| e.member == w.kit), "legacy={legacy}: the reversed split changes nothing yet");

        push(&w.conn, &w.s1, reverse(&w.s1, 36, &remap, false), T + HOUR + 3, false);

        let waiting: i64 = w
            .conn
            .query_row("SELECT count(*) FROM front_held WHERE reason='lineage' AND resolution IS NULL", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(waiting, 1, "legacy={legacy}: the older switch now waits to be placed");
        if legacy {
            let rows: i64 = w.conn.query_row("SELECT count(*) FROM front_interval", [], |r| r.get(0)).unwrap();
            assert_eq!(rows, 0, "the timeline must drop the held switch");
        } else {
            assert!(own_body_ids(&w.conn, &w.acct).is_empty(), "the own front must drop the held switch");
        }
        assert!(published_body_ids(&w.conn, &w.acct).is_empty());
        assert!(!pool().iter().any(|e| e.member == w.kit), "legacy={legacy}: a cached pool kept the held switch");
        w.deliver(T + 9 * HOUR);
        assert!(!w.shown("").contains(&w.kit), "legacy={legacy}: still shown to the follower: {}", w.shown(""));
        assert!(!w.shown(&mirror).contains(&w.kit), "still shown on the mirror: {}", w.shown(&mirror));
        assert!(!w.space_view().contains(&w.kit), "legacy={legacy}: still shown to the space: {}", w.space_view());
        w.backup_ok();
    }
}

/// A state that clears on leave follows the *published* front: a restored, unconfirmed retract of
/// the switch away must not bring the state back for followers.
#[test]
fn an_unconfirmed_correction_never_moves_a_member_state() {
    let _g = held::enable_ident3_for_test();
    let w = world("fx-states", &[]);
    push(&w.conn, &w.s1, switch_op(&w.s1, 31, &w.kit, T), T, false);
    let state = json!({"tags": ["tired"], "at": T + 1000, "clear_on_leave": true, "audience": {"mode": "followers"}});
    let pref = json!({"device": "", "key": format!("member_status:{}", w.kit), "value": state});
    push(&w.conn, &w.s1, mk_op(&w.s1, 32, "pref.set", 1, None, 0, pref), T + 1000, false);
    w.deliver(T + HOUR);
    assert!(w.shown("").contains("tired"), "precondition: the state is shown: {}", w.shown(""));
    // Kit leaves and comes back: the state is over
    let away = push(&w.conn, &w.s1, switch_op(&w.s1, 33, &w.rin, T + 2 * HOUR), T + 2 * HOUR, false);
    push(&w.conn, &w.s1, switch_op(&w.s1, 34, &w.kit, T + 3 * HOUR), T + 3 * HOUR, false);
    w.deliver(T + 4 * HOUR);
    assert!(w.shown("").contains(&w.kit) && !w.shown("").contains("tired"), "{}", w.shown(""));
    // recovered from an old device: "the switch away never happened"
    let retract = json!({"action": "retract", "target_op_id": away.id});
    push(&w.conn, &w.s2, mk_op(&w.s2, 35, "front.change", 1, Some(&w.acct), 0, retract), T + 5 * HOUR, true);
    push(
        &w.conn,
        &w.s1,
        mk_op(&w.s1, 36, "pref.set", 1, None, 0, json!({"device": "", "key": "follow_ceiling", "value": {}})),
        T + 5 * HOUR,
        false,
    );
    notifier::on_state_change(&w.conn, &w.acct, T + 5 * HOUR).unwrap();
    w.deliver(T + 9 * HOUR);
    assert!(w.shown("").contains(&w.kit), "Kit is in front either way");
    assert!(!w.shown("").contains("tired"), "an unconfirmed retract brought the state back: {}", w.shown(""));
}

/// A held switch is no leave and no stay: the state reads the front without it.
#[test]
fn a_held_switch_neither_hides_nor_shows_a_state_while_quarantine_hides_it() {
    let _g = held::enable_ident3_for_test();
    let w = world("fx-states-held", &[]);
    let state = json!({"tags": ["tired"], "at": T + 1000, "clear_on_leave": true, "audience": {"mode": "followers"}});
    let pref = json!({"device": "", "key": format!("member_status:{}", w.rin), "value": state});
    push(&w.conn, &w.s1, switch_op(&w.s1, 31, &w.rin, T), T, false);
    push(&w.conn, &w.s1, mk_op(&w.s1, 32, "pref.set", 1, None, 0, pref), T + 1000, false);
    push(&w.conn, &w.s1, split_op(&w.s1, 33, &uid(50), &w.kit, &w.kb, &w.kc, 0), T + 2000, false);
    // names Kit, who has two heirs: held, so Rin never left
    push(&w.conn, &w.s1, switch_op(&w.s1, 34, &w.kit, T + HOUR), T + HOUR, false);
    notifier::on_state_change(&w.conn, &w.acct, T + HOUR).unwrap();
    w.deliver(T + 3 * HOUR);
    assert!(w.shown("").contains(&w.rin) && w.shown("").contains("tired"), "{}", w.shown(""));
    w.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
    assert!(held::validate_account(&w.conn, &w.acct).unwrap());
    w.deliver(chorus_server::now_ms() + 24 * HOUR); // quarantine is judged on the server's clock
    assert!(!w.shown("").contains("tired") && !w.shown("").contains(&w.rin), "{}", w.shown(""));
}

/// The name of a custom layer reaches followers in the notification text: a restored rename
/// nobody confirmed must not (as for front names, Astra H2).
#[test]
fn a_restored_layer_rename_never_reaches_a_notification() {
    let _g = held::enable_ident3_for_test();
    let w = world("fx-layer", &[]);
    let layer = |s: &Session, n: u64, name: &str| {
        mk_op(s, n, "front.layer", 1, None, 0, json!({"layer_id": "quiet", "name": name, "level": -2}))
    };
    push(&w.conn, &w.s1, layer(&w.s1, 31, "Quiet"), T, false);
    push(&w.conn, &w.s2, layer(&w.s2, 32, "SecretLayer"), T + 1, true);
    let entry = json!([{"subject_type": "member", "subject_id": w.kit, "layer_id": "quiet"}]);
    let sw = json!({"action": "switch", "effective_at": T + 2, "entries": entry});
    push(&w.conn, &w.s1, mk_op(&w.s1, 33, "front.change", 1, Some(&w.acct), 0, sw), T + 2, false);
    w.deliver(T + HOUR);
    assert!(w.shown("").contains(&w.kit), "precondition: the switch is told: {}", w.shown(""));
    let all: Vec<String> = w
        .conn
        .prepare("SELECT payload FROM notification")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(!all.is_empty());
    assert!(all.iter().all(|p| !p.contains("SecretLayer")), "unconfirmed layer name leaked: {all:?}");
}

/// A named front that leaves the publication (quarantine, a restored delete nobody confirmed) is
/// taken back like a front whose grant ended.
#[test]
fn a_named_front_that_is_no_longer_safe_is_withdrawn() {
    let _g = held::enable_ident3_for_test();
    for why in ["quarantine", "restored-delete"] {
        let work = uid(5);
        let w = world(&format!("fx-named-{why}"), &[&work]);
        push(&w.conn, &w.s1, w.define(31, &work, json!({"name": "Work", "notification_layers": ["front"]})), T, false);
        let mut sw = switch_op(&w.s1, 32, &w.kit, T + 1);
        sw.entity_id = Some(work.clone());
        push(&w.conn, &w.s1, sw, T + 1, false);
        w.deliver(T + HOUR);
        assert!(w.shown(&work).contains(&w.kit), "{why}: precondition");
        if why == "quarantine" {
            w.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
            assert!(held::validate_account(&w.conn, &w.acct).unwrap());
        } else {
            let mut del = w.define(33, &work, json!({"deleted": true}));
            del.device_id = Some(w.s2.device_id.clone());
            push(&w.conn, &w.s2, del, T + HOUR, true);
        }
        w.deliver(T + 9 * HOUR);
        assert!(!w.shown(&work).contains(&w.kit), "{why}: the front stayed visible: {}", w.shown(&work));
    }
}

/// The per-thread lineage cache is keyed on revisions an op bumps; quarantine and a restored
/// turn-on change the lineage without a remap op.
#[test]
fn cached_lineage_never_outlives_quarantine_or_a_restored_turn_on() {
    let _g = held::enable_ident3_for_test();
    let cached = |w: &World| chorus_server::access::identity::lineage(&w.conn, &w.acct).unwrap().as_ref().clone();
    {
        let w = world("fx-cache-q", &[]);
        push(&w.conn, &w.s1, split_op(&w.s1, 33, &uid(50), &w.kit, &w.kb, &w.kc, 0), T, false);
        assert_eq!(cached(&w).remaps.len(), 1);
        w.conn.execute("DELETE FROM identity_ledger_checkpoint", []).unwrap();
        assert!(held::validate_account(&w.conn, &w.acct).unwrap());
        assert_eq!(chorus_server::remap::load(&w.conn, &w.acct).unwrap(), Default::default());
        assert_eq!(cached(&w), Default::default(), "quarantine: the cached lineage kept an uncertain remap");
    }
    let env = Env::new("fx-cache-on");
    let (_l, conn) = env.open_server();
    let acct = uid(1);
    let (_s1, s2) = make_account(&conn, &acct, "alice");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s2, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    push(&conn, &s2, split_op(&s2, 33, &uid(50), &kit, &kb, &kc, 0), T, true);
    let cached = || chorus_server::access::identity::lineage(&conn, &acct).unwrap().as_ref().clone();
    assert_eq!(cached().remaps.len(), 1);
    push(&conn, &s2, holds_on_op(&s2, 34), T + 1, true);
    assert_eq!(chorus_server::remap::load(&conn, &acct).unwrap(), Default::default());
    assert_eq!(cached(), Default::default(), "a restored turn-on makes the restored split wait");
}

/// Placing a held switch again, elsewhere: followers and the space get the new placement.
#[test]
fn placing_a_switch_again_tells_followers_the_new_placement() {
    let _g = held::enable_ident3_for_test();
    let w = world("fx-replace-again", &[]);
    push(&w.conn, &w.s1, split_op(&w.s1, 31, &uid(50), &w.kit, &w.kb, &w.kc, 0), T, false);
    let sw = push(&w.conn, &w.s1, switch_op(&w.s1, 32, &w.kit, T + 1), T + 1, false);
    let item = core_held::item_id(&sw.id, &core_held::Part::Lineage);
    place(&w, 40, &item, &w.kb, T + HOUR);
    w.deliver(T + 3 * HOUR);
    assert!(w.shown("").contains(&w.kb) && w.space_view().contains(&w.kb), "{}", w.shown(""));
    place(&w, 50, &item, &w.kc, T + 4 * HOUR);
    assert_eq!(published_body_ids(&w.conn, &w.acct), vec![w.kc.clone()]);
    w.deliver(T + 9 * HOUR);
    assert!(w.space_view().contains(&w.kc) && !w.space_view().contains(&w.kb), "{}", w.space_view());
    assert!(!w.shown("").contains(&w.kb), "{}", w.shown(""));
    assert!(w.shown("").contains(&w.kc), "the second placement never reached the follower: {}", w.shown(""));
}

/// The space sees Kit; that Rin came too waits. Then Kit goes from what may be told, by a restored retract or
/// because a remap brought back holds their switch: they stay for the space's whole delay from then, also when
/// Rin was due sooner, and when the same op gives the space somebody else back. Somebody the space was not shown yet
/// goes from what waits without moving it.
#[test]
fn a_space_sees_who_was_held_back_go_no_sooner_than_any_other_change() {
    let _g = held::enable_ident3_for_test();
    const DELAY: i64 = 20 * 60_000;
    for why in ["retract", "remap", "swap", "nobody shown"] {
        let w = world(&format!("fx-space-goes-{}", why.replace(' ', "-")), &[]);
        w.conn.execute("UPDATE space_sharing SET fronts_delay_min = 20", []).unwrap();
        let remap = uid(50);
        let add = |n: u64, member: &str, at: i64| {
            let entry = json!({"subject_type": "member", "subject_id": member, "layer_id": "front"});
            let add = json!({"action": "add", "effective_at": at, "entry": entry});
            push(&w.conn, &w.s1, mk_op(&w.s1, n, "front.change", 1, Some(&w.acct), 0, add), at, false)
        };
        let swap = why == "swap";
        if swap {
            push(&w.conn, &w.s1, switch_op(&w.s1, 29, &w.rin, T), T, false);
        }
        let kit = add(31, &w.kit, T + 1);
        w.deliver(T + HOUR);
        // a split made elsewhere without having seen the switch, let in while it was taken back
        let split = push(&w.conn, &w.s2, split_op(&w.s2, 32, &remap, &w.kit, &w.kb, &w.kc, 0), T + HOUR, false);
        push(&w.conn, &w.s1, reverse(&w.s1, 33, &remap, true), T + HOUR, false);
        let item = core_held::item_id(&split.id, &core_held::Part::Whole);
        push(&w.conn, &w.s1, resolve_op(&w.s1, 36, &item, "apply"), T + HOUR, false);
        let space = || {
            let seen = w.space_view();
            [&w.kit, &w.rin, &w.kb].map(|m| seen.contains(m.as_str()))
        };
        assert_eq!(space(), [true, swap, false], "{why}: precondition");
        let rin = if swap {
            // Kit alone waits, and Rin is to go: that switch is held too, and gives her back
            push(&w.conn, &w.s1, switch_op(&w.s1, 34, &w.kit, T + 2 * HOUR), T + 2 * HOUR, false)
        } else {
            add(34, &w.rin, T + 2 * HOUR)
        };
        if why == "nobody shown" {
            add(35, &w.kb, T + 2 * HOUR);
        }
        let due = || -> i64 { w.conn.query_row("SELECT due_at FROM space_front_view", [], |r| r.get(0)).unwrap() };
        let first = due();
        let at = first - 60_000;
        let retract = |target: &str| {
            let payload = json!({"action": "retract", "target_op_id": target});
            push(&w.conn, &w.s2, mk_op(&w.s2, 40, "front.change", 1, Some(&w.acct), 0, payload), at, true);
        };
        match why {
            "retract" => retract(&kit.id),
            "remap" | "swap" => {
                push(&w.conn, &w.s1, reverse(&w.s1, 40, &remap, false), at, false);
            }
            _ => retract(&rin.id),
        }
        if why == "nobody shown" {
            assert_eq!(due(), first, "nobody the space sees goes: Kb comes when they were due");
            w.deliver(first);
            assert_eq!(space(), [true, false, true]);
            continue;
        }
        assert_eq!(published_body_ids(&w.conn, &w.acct), std::slice::from_ref(&w.rin), "{why}: precondition");
        assert!(due() >= at + chorus_core::notify::DEFAULT_SETTLE_MS + DELAY, "{why}: due {} ms after", due() - at);
        w.deliver(due() - 1);
        assert_eq!(space(), [true, swap, false], "{why}: too soon");
        w.deliver(due());
        assert_eq!(space(), [false, true, false], "{why}");
    }
}

/// A read-only handle answers the publication question whatever the front cache holds.
#[test]
fn a_reader_answers_the_publication_question_with_a_stale_cache() {
    let _g = held::enable_ident3_for_test();
    let w = world("fx-readonly", &[]);
    push(&w.conn, &w.s1, switch_op(&w.s1, 31, &w.kit, T), T, false);
    w.conn.execute("UPDATE front_system_cache SET projection_version = 0", []).unwrap();
    w.conn.pragma_update(None, "query_only", true).unwrap();
    let seen = notifier::front_presence(&w.conn, &w.acct, None, "").unwrap();
    w.conn.pragma_update(None, "query_only", false).unwrap();
    assert_eq!(seen.iter().map(|p| p.subject_id.clone()).collect::<Vec<_>>(), vec![w.kit.clone()]);
}

pub(crate) fn place(w: &World, n: u64, item: &str, member: &str, at: i64) {
    let entries = json!([{"subject_type": "member", "subject_id": member, "layer_id": "front"}]);
    let payload = json!({"action": "switch", "history_only": true, "effective_at": T + 1, "entries": entries,
        "replaces": [item]});
    let rep = push(&w.conn, &w.s1, mk_op(&w.s1, n, "front.change", 2, Some(&w.acct), 0, payload), at, false);
    let mut r = resolve_op(&w.s1, n + 1, item, "replaced");
    r.payload["by"] = json!([rep.id]);
    push(&w.conn, &w.s1, r, at + 1, false);
}

/// The account's own effective history (the switch log, statistics, handovers) reads the placement
/// the front itself shows, not a gap.
#[test]
fn a_placed_switch_is_in_the_effective_history() {
    use chorus_server::api_fronts::{HistoryView, IntervalQuery, Selection, intervals};
    let _g = held::enable_ident3_for_test();
    let w = world("fx-effective", &[]);
    push(&w.conn, &w.s1, split_op(&w.s1, 31, &uid(50), &w.kit, &w.kb, &w.kc, 0), T, false);
    let sw = push(&w.conn, &w.s1, switch_op(&w.s1, 32, &w.kit, T + 1), T + 1, false);
    place(&w, 40, &core_held::item_id(&sw.id, &core_held::Part::Lineage), &w.kb, T + HOUR);
    assert_eq!(own_body_ids(&w.conn, &w.acct), vec![w.kb.clone()]);
    let p = chorus_server::api_data::Principal::owner(&w.acct);
    for history in [HistoryView::Own, HistoryView::Effective] {
        let selection = Selection { front: Some(w.acct.clone()), history: Some(history) };
        let got = intervals(&w.conn, &p, &IntervalQuery { selection, ..Default::default() }).unwrap().to_string();
        assert!(got.contains(&w.kb) && !got.contains(&w.kit), "{got}");
    }
}

/// A restored reversal can arrive long before the split it reverses. While it waits it is no
/// reversal, so it may not leave a row behind that only one of the live path and a rebuild makes:
/// that would stop every backup of the server.
#[test]
fn a_waiting_reversal_without_its_split_does_not_stop_backups() {
    let _g = held::enable_ident3_for_test();
    let w = world("fx-orphan", &[]);
    let reversal = push(&w.conn, &w.s2, reverse(&w.s2, 31, &uid(50), true), T, true);
    let rows = || -> i64 { w.conn.query_row("SELECT count(*) FROM remap", [], |r| r.get(0)).unwrap() };
    assert_eq!(rows(), 0);
    let item = core_held::item_id(&reversal.id, &core_held::Part::Restored);
    push(&w.conn, &w.s1, resolve_op(&w.s1, 32, &item, "apply"), T + 1, false);
    assert_eq!(rows(), 1, "applied: it waits for its split");
    push(&w.conn, &w.s1, resolve_op(&w.s1, 33, &item, "discard"), T + 2, false);
    assert_eq!(rows(), 0, "discarded: nothing waits");
    w.backup_ok();
}

/// Quarantine keeps the own history, folded from the log alone, and later decisions still move it.
/// The stored timeline must follow, or the server could not be backed up until it is repaired.
#[test]
fn a_decision_made_while_quarantined_still_moves_the_own_timeline() {
    let _g = held::enable_ident3_for_test();
    let w = world("fx-q-decide", &[]);
    push(&w.conn, &w.s1, legacy_switch(&w.s1, 31, &w.kit, T), T, false);
    let split = push(&w.conn, &w.s2, split_op(&w.s2, 32, &uid(50), &w.kit, &w.kb, &w.kc, 0), T + 1, false);
    let item = core_held::item_id(&split.id, &core_held::Part::Whole);
    w.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
    assert!(held::validate_account(&w.conn, &w.acct).unwrap());
    let rows = || held::table_text_for_test(&w.conn, "front_interval").unwrap();
    let mut seen = std::collections::BTreeSet::from([rows()]);
    for (n, choice) in [(33, "apply"), (34, "discard"), (35, "apply")] {
        push(&w.conn, &w.s1, resolve_op(&w.s1, n, &item, choice), T + n as i64, false);
        let live = rows();
        chorus_server::project::account_front(&w.conn, &format!("account:{}", w.acct)).unwrap();
        assert_eq!(live, rows(), "after {choice}");
        seen.insert(live);
    }
    assert_eq!(seen.len(), 2, "the decisions must move the switch for this to test anything");
    w.backup_ok();
}

/// The same op can be refused as a restore (its batch rolled back) and then arrive live. What a
/// thread cached of the first attempt, where it waited, is no answer for the second.
#[test]
fn a_rolled_back_restore_never_answers_for_the_live_op() {
    let _g = held::enable_ident3_for_test();
    let w = world("fx-provenance", &[]);
    let remap = uid(50);
    push(&w.conn, &w.s1, switch_op(&w.s1, 32, &w.kit, T), T, false);
    let split = push(&w.conn, &w.s2, split_op(&w.s2, 33, &remap, &w.kit, &w.kb, &w.kc, 0), T + 1, false);
    push(&w.conn, &w.s1, reverse(&w.s1, 34, &remap, true), T + 2, false);
    let item = core_held::item_id(&split.id, &core_held::Part::Whole);
    push(&w.conn, &w.s1, resolve_op(&w.s1, 35, &item, "apply"), T + 3, false);
    // either way the op changes how earlier ops are read, so both attempts bump the same counters
    let mut op = reverse(&w.s1, 36, &remap, false);
    op.account_id = Some(w.acct.clone());
    let reversed = || {
        let cached = chorus_server::access::identity::lineage(&w.conn, &w.acct).unwrap();
        assert_eq!(*cached, chorus_server::remap::load(&w.conn, &w.acct).unwrap(), "the cached lineage is stale");
        cached.remaps[0].reversed
    };
    let gone = chorus_server::db::savepoint(&w.conn, "batch", || -> anyhow::Result<()> {
        push(&w.conn, &w.s1, op.clone(), op.device_at, true);
        assert!(reversed(), "restored: it waits, and the split stays reversed");
        anyhow::bail!("rolled back")
    });
    assert!(gone.is_err());
    push(&w.conn, &w.s1, op.clone(), op.device_at, false);
    assert!(!reversed(), "live: the split is back");
}

/// A decision can reach the server before the op it names (IDENTITY §8.5). Whether it won is a fact
/// of its own place in the log, so the live ledger and a replay must record the same: one account
/// where they differ stops every backup of the server.
#[test]
fn a_decision_that_arrives_before_its_target_does_not_stop_backups() {
    let _g = held::enable_ident3_for_test();
    let release = |s: &Session, n: u64, item: &str| {
        let mut o = resolve_op(s, n, item, "discard");
        o.payload["companion_action"] = json!("release");
        o
    };
    for (tag, part, choice) in [
        ("fx-early-apply", core_held::Part::Restored, "apply"),
        ("fx-early-discard", core_held::Part::Restored, "discard"),
        ("fx-early-release", core_held::Part::Whole, "release"),
    ] {
        let w = world(tag, &[]);
        push(&w.conn, &w.s1, switch_op(&w.s1, 31, &w.kit, T), T, false);
        let split = split_op(&w.s2, 32, &uid(50), &w.kit, &w.kb, &w.kc, 0);
        let item = core_held::item_id(&split.id, &part);
        let decision =
            if choice == "release" { release(&w.s1, 33, &item) } else { resolve_op(&w.s1, 33, &item, choice) };
        push(&w.conn, &w.s1, decision, T + 1, false);
        held::verify_for_backup(&w.conn, &w.conn).unwrap_or_else(|e| panic!("{tag}, before the target: {e}"));
        // a held restore, or an ordinary late split
        push(&w.conn, &w.s2, split, T + 2, part == core_held::Part::Restored);
        held::verify_for_backup(&w.conn, &w.conn).unwrap_or_else(|e| panic!("{tag}, after the target: {e}"));
        w.backup_ok();
    }
}

/// The owner's export says what the app says (review round 3, M3): a switch in Trash was not
/// fronting, a placed one was. In the CSV tables and in the SQLite copy.
#[test]
fn the_owners_export_applies_the_held_ledger() {
    use chorus_server::exports;
    let _g = held::enable_ident3_for_test();
    let w = world("fx-export", &[]);
    push(&w.conn, &w.s1, w.define(31, &uid(40), json!({"name": "Work"})), T, false);
    push(&w.conn, &w.s1, switch_op(&w.s1, 32, &w.rin, T), T, false);
    push(&w.conn, &w.s2, split_op(&w.s2, 33, &uid(50), &w.kit, &w.kb, &w.kc, 99), T + 1, false);
    // two switches to someone with two heirs: one is placed on kb, one is set aside
    let placed = push(&w.conn, &w.s1, switch_op(&w.s1, 34, &w.kit, T + HOUR), T + HOUR, false);
    let aside = push(&w.conn, &w.s1, switch_op(&w.s1, 35, &w.kit, T + 2 * HOUR), T + 2 * HOUR, false);
    let lineage = |o: &Op| core_held::item_id(&o.id, &core_held::Part::Lineage);
    place(&w, 60, &lineage(&placed), &w.kb, T + HOUR);
    push(&w.conn, &w.s1, resolve_op(&w.s1, 36, &lineage(&aside), "discard"), T + 2 * HOUR, false);
    assert_eq!(own_body_ids(&w.conn, &w.acct), std::slice::from_ref(&w.kb));

    let check = |table: &str, text: &str| {
        assert!(text.contains(&w.kb), "{table}: the placed switch is missing: {text}");
        assert!(text.contains(&w.rin), "{table}: {text}");
        assert!(!text.contains(&w.kit), "{table}: a switch in Trash is shown as fronting: {text}");
    };
    for table in ["named_switches", "named_front_intervals"] {
        check(table, &String::from_utf8(exports::csv(&w.conn, &w.acct, table).unwrap().unwrap()).unwrap());
    }
    let bytes = exports::sqlite_copy(&w.conn, &w.acct, &w.env.root.join("work")).unwrap();
    let file = w.env.root.join("copy.sqlite");
    std::fs::write(&file, bytes).unwrap();
    let copy = Connection::open(&file).unwrap();
    for table in ["v_named_switch", "v_named_front_interval"] {
        check(table, &held::table_text_for_test(&copy, table).unwrap());
    }
    assert!(!crate::identity_held::is_quarantined(&copy, &w.acct), "the copy has the whole ledger");
}
