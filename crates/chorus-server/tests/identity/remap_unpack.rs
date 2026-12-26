//! I2a2b step 2 (D-548): the server unpacks the edits of a remap's plan, once, when the remap first
//! applies (`chorus_server::remap::plan`). The held ledger itself is `identity_held`'s.

use std::time::Duration;

use chorus_core::hlc::Hlc;
use chorus_core::identity::held::{self as core_held, Part};
use chorus_core::identity::plan;
use chorus_core::op::Op;
use chorus_server::ingest::{self, SERVER_DEVICE, SERVER_NODE, Session};
use chorus_server::remap::plan::{Budget, catch_up};
use chorus_server::{backup, db, held, oplog, project, reconcile, remap};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::identity_held::{
    Env, holds_on_op, is_quarantined, make_account, mk_op, push, resolve_op, seed_members, switch_op, uid,
};
use crate::identity_held_effects::{T, World, reverse, world};
use crate::remap_unpack_trash;

pub(crate) const HOUR: i64 = 3_600_000;

/// [`world`] for a system (a person can't archive their own profile, D-003) where Kit claims @wren and
/// there is a group.
pub(crate) fn system(tag: &str) -> World {
    let w = world(tag, &[]);
    w.conn.execute("UPDATE account SET kind = 'system'", []).unwrap();
    push(&w.conn, &w.s1, set_handles(&w.s1, 31, &w.kit, &["wren"]), T, false);
    push(&w.conn, &w.s1, mk_op(&w.s1, 32, "group.create", 1, Some(&group()), 0, json!({"name": "Littles"})), T, false);
    w
}

pub(crate) fn group() -> String {
    uid(15)
}

pub(crate) fn remap_id() -> String {
    uid(50)
}

pub(crate) fn set_handles(s: &Session, n: u64, member: &str, handles: &[&str]) -> Op {
    mk_op(s, n, "member.set", 1, Some(member), 0, json!({"handles": handles}))
}

pub(crate) fn archive(member: &str) -> Value {
    json!({"kind": "member.archive", "entity_id": member, "payload": {}})
}

pub(crate) fn move_handle(handle: &str, from: &str, to: &str) -> Value {
    json!({"kind": "handle.move", "payload": {"handle": handle, "from": from, "to": to}})
}

pub(crate) fn add_to(group: &str, member: &str) -> Value {
    json!({"kind": "group.add_member", "entity_id": group, "payload": {"member_id": member}})
}

/// `from` replaced by `to`, with a plan, by a device that has seen the log up to `seen_seq`.
pub(crate) fn header(s: &Session, n: u64, from: &str, to: &[&str], edits: Vec<Value>, trash: &[&str]) -> Op {
    let entry = json!({"id": "e1", "from": [from], "to": to, "mode": "recreated", "past": "heirs"});
    let payload = json!({
        "effective_at": 1_795_000_000_000i64, "scope": "partial", "entries": [entry],
        "plan": {"edits": edits, "trash": trash},
    });
    mk_op(s, n, "remap.create", 2, Some(&remap_id()), 0, payload)
}

/// The plan most tests use: Kit archived, @wren to Kb, Kb into the group.
pub(crate) fn usual(w: &World) -> Vec<Value> {
    vec![archive(&w.kit), move_handle("wren", &w.kit, &w.kb), add_to(&group(), &w.kb)]
}

/// Kit switched in on one device while another, which had not seen it, replaced Kit: the remap is held.
pub(crate) fn held_header(w: &World, n: u64, edits: Vec<Value>, trash: &[&str]) -> Op {
    push(&w.conn, &w.s1, switch_op(&w.s1, n, &w.kit, T), T, false);
    let h = push(&w.conn, &w.s2, header(&w.s2, n + 1, &w.kit, &[&w.kb], edits, trash), T + 1, false);
    let ledger = held::load_ledger(&w.conn, &w.acct).unwrap().unwrap();
    assert_eq!(ledger.outcomes.get(&h.id), Some(&core_held::Outcome::Waiting), "precondition: held");
    assert_eq!(made(&w.conn), Vec::<Op>::new(), "a held remap makes nothing");
    h
}

pub(crate) fn whole(h: &Op) -> String {
    core_held::item_id(&h.id, &Part::Whole)
}

/// Resolve the held `op` at the end of the log.
pub(crate) fn resolve(w: &World, n: u64, op: &Op, resolution: &str) {
    push(&w.conn, &w.s1, resolve_op(&w.s1, n, &whole(op), resolution), T + HOUR, false);
}

pub(crate) fn derived(h: &Op, name: &str) -> String {
    Uuid::new_v5(&Uuid::parse_str(&h.id).unwrap(), name.as_bytes()).to_string()
}

/// Every op the server wrote, its records included, in log order.
pub(crate) fn made(conn: &Connection) -> Vec<Op> {
    let mut st = conn.prepare("SELECT id FROM op WHERE device_id = 'server' ORDER BY seq").unwrap();
    let ids: Vec<String> = st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    ids.iter().map(|id| oplog::by_id(conn, id).unwrap().unwrap()).collect()
}

pub(crate) fn kinds(conn: &Connection) -> Vec<String> {
    made(conn).into_iter().map(|o| o.kind).collect()
}

/// The outcomes of the header's edits record; `None` while the part is open.
fn outcomes(conn: &Connection, h: &Op) -> Option<Value> {
    let o = oplog::by_id(conn, &derived(h, "edits:marker")).unwrap()?;
    assert_eq!((o.kind.as_str(), &o.payload["remap_op_id"]), ("remap.unpacked", &json!(h.id)));
    assert_eq!(plan::unpacked_problem(&o.payload), None, "{}", o.payload);
    Some(o.payload["outcomes"].clone())
}

pub(crate) fn refused(why: &str, indexes: &[usize]) -> Value {
    json!({"result": "refused", "why": why, "indexes": indexes})
}

pub(crate) fn superseded(indexes: &[usize]) -> Value {
    json!({"result": "superseded", "indexes": indexes})
}

pub(crate) fn archived(conn: &Connection, member: &str) -> bool {
    conn.query_row("SELECT archived_at IS NOT NULL FROM member WHERE id = ?1", [member], |r| r.get(0)).unwrap()
}

pub(crate) fn handles(conn: &Connection, member: &str) -> Vec<String> {
    let text: String = conn.query_row("SELECT handles FROM member WHERE id = ?1", [member], |r| r.get(0)).unwrap();
    serde_json::from_str(&text).unwrap()
}

pub(crate) fn in_group(conn: &Connection, member: &str) -> bool {
    conn.query_row(
        "SELECT is_present FROM group_membership WHERE group_id = ?1 AND member_id = ?2",
        params![group(), member],
        |r| r.get(0),
    )
    .optional()
    .unwrap()
    .unwrap_or(false)
}

/// The usual plan was made, whole.
pub(crate) fn assert_usual_made(w: &World, h: &Op) {
    assert_eq!(outcomes(&w.conn, h), Some(json!([])));
    assert!(archived(&w.conn, &w.kit));
    assert_eq!((handles(&w.conn, &w.kit), handles(&w.conn, &w.kb)), (vec![], vec!["wren".to_string()]));
    assert!(in_group(&w.conn, &w.kb));
}

/// A device folds the same rows from the log as the server projected (the clocks the unpack's stamps
/// must beat are the same on both).
pub(crate) fn devices_agree(w: &World) {
    let ops = oplog::scope_after(&w.conn, &format!("account:{}", w.acct), 0, 10_000).unwrap();
    let rows = chorus_core::model::project(ops.iter()).rows;
    for m in [&w.kit, &w.kb, &w.kc, &w.rin] {
        let row = serde_json::to_value(&rows["member"][m]).unwrap();
        let find = |key: &str| row.pointer(&format!("/fields/{key}")).or(row.get(key)).cloned().unwrap_or_default();
        let list = find("handles").as_array().cloned().unwrap_or_default();
        assert_eq!(json!(list), json!(handles(&w.conn, m)), "handles of {m}: {row}");
        assert_eq!(!find("archived_at").is_null(), archived(&w.conn, m), "archive of {m}: {row}");
    }
}

/// Nothing holds it: the header's own push makes every entry and returns them for the fan-out, and they
/// are all or none of that push.
#[test]
fn unheld_header_unpacks_in_its_own_transaction() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-unheld");
    let mut op = header(&w.s1, 40, &w.kit, &[&w.kb], usual(&w), &[]);
    op.tz_offset_min = 90;
    let count = || oplog::count(&w.conn).unwrap();
    let before = count();
    w.conn.execute_batch("BEGIN").unwrap();
    ingest::accept(&w.conn, &w.s1, op.clone(), T + 5, false).unwrap().1.unwrap();
    assert_eq!(count(), before + 7);
    w.conn.execute_batch("ROLLBACK").unwrap();
    assert_eq!(count(), before, "a push that is rolled back leaves none of them");

    let (ack, accepted) = ingest::accept(&w.conn, &w.s1, op, T + 5, false).unwrap();
    assert!(ack.error.is_none());
    let accepted = accepted.unwrap();
    let h = accepted.op;
    assert_usual_made(&w, &h);
    let stored = made(&w.conn);
    assert_eq!(accepted.derived, stored, "every op reaches the account's devices");
    let ids: Vec<_> = stored.iter().map(|o| o.id.clone()).collect();
    let names = ["edits:0", "edits:1", "edits:1:to", "edits:2", "edits:marker", "trash:marker"];
    assert_eq!(ids, names.map(|n| derived(&h, n)));
    for (n, o) in stored.iter().enumerate() {
        assert_eq!(o.device_id.as_deref(), Some(SERVER_DEVICE));
        assert_eq!((&o.account_id, &o.scope), (&h.account_id, &h.scope));
        assert_eq!((o.device_at, o.tz_offset_min, o.time_source), (h.device_at, 90, h.time_source));
        assert_eq!((o.occurred_at, o.received_at), (h.occurred_at, Some(T + 5)));
        // each part has seen the log up to its start
        let seen = h.seq.unwrap() + if o.id == derived(&h, "trash:marker") { 5 } else { 0 };
        assert_eq!((o.seen_seq, o.seq), (seen, Some(h.seq.unwrap() + 1 + n as i64)));
        assert_eq!((o.mono, &o.boot_id, &o.member_id, o.unit.len()), (None, &None, &None, 0));
        assert!(o.hlc > h.hlc && o.hlc.node == SERVER_NODE, "{}", o.hlc);
    }
    let suspect: i64 = w.conn.query_row("SELECT sum(time_suspect) FROM op", [], |r| r.get(0)).unwrap();
    assert_eq!(suspect, 0, "a plan's old times are not a broken clock");
    devices_agree(&w);
}

#[test]
fn apply_unpacks_once_hold_and_reapply_writes_nothing() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-once");
    let h = held_header(&w, 40, usual(&w), &[]);
    resolve(&w, 42, &h, "hold");
    assert!(made(&w.conn).is_empty());
    resolve(&w, 43, &h, "apply");
    assert_usual_made(&w, &h);
    let first = made(&w.conn);
    resolve(&w, 44, &h, "hold");
    push(&w.conn, &w.s1, mk_op(&w.s1, 45, "member.unarchive", 1, Some(&w.kit), 0, json!({})), T + HOUR, false);
    resolve(&w, 46, &h, "apply");
    assert_eq!(made(&w.conn), first, "a second Apply makes nothing");
    assert!(!archived(&w.conn, &w.kit), "and undoes nothing done since the first");
    devices_agree(&w);
}

/// "Unarchived Kit later": whatever the person did after confirming stands.
#[test]
fn late_apply_keeps_edits_made_while_held() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-late");
    let plan = vec![archive(&w.kit), add_to(&group(), &w.kb), archive(&w.rin)];
    let h = held_header(&w, 40, plan, &[]);
    for (n, kind, entity, payload) in [
        (50, "member.archive", &w.kit, json!({})),
        (51, "member.unarchive", &w.kit, json!({})),
        (52, "group.add_member", &group(), json!({"member_id": w.kb})),
        (53, "group.remove_member", &group(), json!({"member_id": w.kb})),
    ] {
        push(&w.conn, &w.s1, mk_op(&w.s1, n, kind, 1, Some(entity), 0, payload), T + 2, false);
    }
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([superseded(&[0, 1])])));
    assert_eq!((archived(&w.conn, &w.kit), in_group(&w.conn, &w.kb), archived(&w.conn, &w.rin)), (false, false, true));
    assert_eq!(
        kinds(&w.conn),
        ["member.archive", "remap.unpacked", "remap.unpacked"],
        "what is superseded is not written"
    );
    devices_agree(&w);
}

#[test]
fn handle_move_rebased_on_unrelated_handle_edit() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-rebase");
    let h = held_header(&w, 40, usual(&w), &[]);
    push(&w.conn, &w.s1, set_handles(&w.s1, 50, &w.kit, &["wren", "robin"]), T + 2, false);
    push(&w.conn, &w.s1, set_handles(&w.s1, 51, &w.kb, &["ash"]), T + 2, false);
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([])));
    assert_eq!(
        (handles(&w.conn, &w.kit), handles(&w.conn, &w.kb)),
        (vec!["robin".into()], vec!["ash".into(), "wren".into()])
    );
    devices_agree(&w);
}

#[test]
fn handle_move_superseded_only_when_handle_left_from() {
    let _g = held::enable_ident3_for_test();
    for left in [false, true] {
        let w = system(&format!("up-left-{left}"));
        let h = held_header(&w, 40, vec![move_handle("wren", &w.kit, &w.kb)], &[]);
        let now: &[&str] = if left { &["robin"] } else { &["robin", "wren"] };
        push(&w.conn, &w.s1, set_handles(&w.s1, 50, &w.kit, now), T + 2, false);
        resolve(&w, 60, &h, "apply");
        let (want, to): (_, Vec<String>) =
            if left { (json!([superseded(&[0])]), vec![]) } else { (json!([]), vec!["wren".into()]) };
        assert_eq!(outcomes(&w.conn, &h), Some(want), "left={left}");
        assert_eq!((handles(&w.conn, &w.kit), handles(&w.conn, &w.kb)), (vec!["robin".to_string()], to), "left={left}");
    }
}

/// Each rebased list wins over the later edit on its own member (D-552: each op is stamped strictly
/// above its member's fresh `handles` clock and never below `at`, rather than one shared stamp).
#[test]
fn handle_move_stamp_beats_the_edit_it_rebased_on() {
    let _g = held::enable_ident3_for_test();
    for giver_last in [false, true] {
        let w = system(&format!("up-stamp-{giver_last}"));
        let h = held_header(&w, 40, vec![move_handle("wren", &w.kit, &w.kb)], &[]);
        let (kit_n, kb_n) = if giver_last { (71, 70) } else { (70, 71) };
        let kit = push(&w.conn, &w.s1, set_handles(&w.s1, kit_n, &w.kit, &["wren", "robin"]), T + 2, false);
        let kb = push(&w.conn, &w.s1, set_handles(&w.s1, kb_n, &w.kb, &["ash"]), T + 2, false);
        resolve(&w, 80, &h, "apply");
        let sets: Vec<Op> = made(&w.conn).into_iter().filter(|o| o.kind == "member.set").collect();
        assert_eq!(sets[0].hlc, Hlc { c: kit.hlc.c + 1, node: SERVER_NODE, ..kit.hlc }, "just after kit's handle edit");
        assert_eq!(sets[1].hlc, Hlc { c: kb.hlc.c + 1, node: SERVER_NODE, ..kb.hlc }, "just after kb's handle edit");
        assert_eq!(handles(&w.conn, &w.kb), ["ash", "wren"]);
        devices_agree(&w);
        // and a handle edit the person makes after that wins as usual
        push(&w.conn, &w.s1, set_handles(&w.s1, 90, &w.kb, &["wren"]), T + 2 * HOUR, false);
        assert_eq!(handles(&w.conn, &w.kb), ["wren"]);
    }
}

/// The heir can't take it (at five handles, unknown, or an error while storing): the member who had it
/// keeps it.
#[test]
fn handle_move_all_or_nothing() {
    let _g = held::enable_ident3_for_test();
    for case in ["full", "error", "gone"] {
        let w = system(&format!("up-whole-{case}"));
        let to = if case == "gone" { uid(99) } else { w.kb.clone() };
        let h = held_header(&w, 40, vec![move_handle("wren", &w.kit, &to), add_to(&group(), &w.kc)], &[]);
        match case {
            "full" => {
                drop(push(&w.conn, &w.s1, set_handles(&w.s1, 50, &w.kb, &["aa", "bb", "cc", "dd", "ee"]), T + 2, false))
            }
            "error" => fail_on(&w.conn, "member", &format!("NEW.id = '{}'", w.kb)),
            _ => {}
        }
        resolve(&w, 60, &h, "apply");
        let why = if case == "gone" { "gone" } else { "unprocessable" };
        assert_eq!(outcomes(&w.conn, &h), Some(json!([refused(why, &[0])])), "{case}");
        assert_eq!(handles(&w.conn, &w.kit), ["wren"], "{case}: Kit keeps it");
        assert_eq!(
            kinds(&w.conn),
            ["group.add_member", "remap.unpacked", "remap.unpacked"],
            "{case}: neither half is in the log"
        );
        assert!(in_group(&w.conn, &w.kc), "{case}: the entry after it is made");
    }
}

/// Every update of `table` that matches fails, as a projection that can't apply an op does.
pub(crate) fn fail_on(conn: &Connection, table: &str, when: &str) {
    conn.execute_batch(&format!(
        "CREATE TEMP TRIGGER broken BEFORE UPDATE ON main.{table} WHEN {when} BEGIN SELECT RAISE(ABORT, 'planted'); END"
    ))
    .unwrap();
}

/// The handle went elsewhere while the remap waited. A handle Kit gave up is Kit's edit, whoever has it
/// now; one that somebody else holds while Kit still does (which only a restore can leave behind) is
/// taken. One outcome either way, and nothing about who holds it.
#[test]
fn planned_handle_taken_meanwhile_one_outcome() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-taken-1");
    let h = held_header(&w, 40, usual(&w), &[]);
    push(&w.conn, &w.s1, set_handles(&w.s1, 50, &w.kit, &[]), T + 2, false);
    push(&w.conn, &w.s1, set_handles(&w.s1, 51, &w.rin, &["wren"]), T + 2, false);
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([superseded(&[1])])));
    assert_eq!((handles(&w.conn, &w.rin), handles(&w.conn, &w.kb)), (vec!["wren".to_string()], vec![]));

    let w = system("up-taken-2");
    let h = held_header(&w, 40, usual(&w), &[]);
    w.conn.execute("UPDATE account SET handle = 'wren' WHERE id = ?1", [&w.bob]).unwrap();
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([refused("taken", &[1])])));
    assert_eq!((handles(&w.conn, &w.kit), handles(&w.conn, &w.kb)), (vec!["wren".to_string()], vec![]));
    assert!(archived(&w.conn, &w.kit) && in_group(&w.conn, &w.kb), "the rest is made");
}

#[test]
fn member_deleted_meanwhile() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-deleted");
    let gone_group = uid(16);
    push(&w.conn, &w.s1, mk_op(&w.s1, 33, "group.create", 1, Some(&gone_group), 0, json!({"name": "Old"})), T, false);
    let plan = vec![
        archive(&w.rin),
        add_to(&group(), &w.rin),
        move_handle("wren", &w.kit, &w.rin),
        add_to(&gone_group, &w.kb),
        add_to(&group(), &w.kb),
    ];
    let h = held_header(&w, 40, plan, &[]);
    push(&w.conn, &w.s1, mk_op(&w.s1, 50, "member.delete", 1, Some(&w.rin), 0, json!({})), T + 2, false);
    push(&w.conn, &w.s1, mk_op(&w.s1, 51, "group.delete", 1, Some(&gone_group), 0, json!({})), T + 2, false);
    resolve(&w, 60, &h, "apply");
    let want = json!([refused("deleted", &[0, 1]), refused("gone", &[2, 3])]);
    assert_eq!(outcomes(&w.conn, &h), Some(want));
    assert_eq!(kinds(&w.conn), ["group.add_member", "remap.unpacked", "remap.unpacked"]);
    assert_eq!(handles(&w.conn, &w.kit), ["wren"]);
}

/// Step 1 review L5: another account's member or group answers exactly as an id that does not exist, in
/// every place a plan can name one, so a plan is no way to ask about them.
#[test]
fn foreign_ids_answer_as_unknown_ones() {
    let _g = held::enable_ident3_for_test();
    let answer = |foreign: bool| {
        let w = system(&format!("up-foreign-{foreign}"));
        let (robin, flock) = (uid(80), uid(81));
        let (b, _) = make_account(&w.conn, &uid(82), "carol");
        push(
            &w.conn,
            &b,
            mk_op(&b, 83, "member.create", 1, Some(&robin), 0, json!({"name": "R", "handles": ["robin"]})),
            T,
            false,
        );
        push(&w.conn, &b, mk_op(&b, 84, "group.create", 1, Some(&flock), 0, json!({"name": "F"})), T, false);
        let (m, g) = if foreign { (robin.clone(), flock) } else { (uid(97), uid(98)) };
        let plan = vec![
            archive(&m),
            add_to(&group(), &m),
            add_to(&g, &w.kb),
            move_handle("wren", &w.kit, &m),
            move_handle("robin", &m, &w.kb),
        ];
        let h = push(&w.conn, &w.s1, header(&w.s1, 90, &w.kit, &[&w.kb], plan, &[]), T + 1, false);
        assert_eq!(handles(&w.conn, &robin), ["robin"]);
        assert!(!archived(&w.conn, &robin));
        assert_eq!(kinds(&w.conn), ["remap.unpacked", "remap.unpacked"], "nothing is written about it");
        outcomes(&w.conn, &h).unwrap()
    };
    let unknown = answer(false);
    assert_eq!(unknown, json!([superseded(&[4]), refused("gone", &[0, 1, 2, 3])]));
    assert_eq!(answer(true), unknown);
}

/// A plan that says two things about one member is made in its order, or answered by code.
#[test]
fn contradictory_plans_end_in_order_or_a_code() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-contradict");
    let plan = vec![
        archive(&w.kb),
        move_handle("wren", &w.kit, &w.kb),
        add_to(&group(), &w.kb),
        archive(&w.kit),
        move_handle("robin", &w.kb, &w.kit),
    ];
    let h = push(&w.conn, &w.s1, header(&w.s1, 40, &w.kit, &[&w.kc], plan, &[]), T + 1, false);
    assert_eq!(outcomes(&w.conn, &h), Some(json!([superseded(&[4])])));
    assert!(archived(&w.conn, &w.kb) && archived(&w.conn, &w.kit) && in_group(&w.conn, &w.kb));
    assert_eq!((handles(&w.conn, &w.kit), handles(&w.conn, &w.kb)), (vec![], vec!["wren".to_string()]));
    devices_agree(&w);
}

#[test]
fn entry_projection_error_refuses_entry_not_apply() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-broken");
    let h = held_header(&w, 40, usual(&w), &[]);
    fail_on(&w.conn, "member", &format!("NEW.id = '{}' AND NEW.archived_at IS NOT NULL", w.kit));
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([refused("unprocessable", &[0])])));
    assert!(!archived(&w.conn, &w.kit) && in_group(&w.conn, &w.kb));
    assert_eq!(handles(&w.conn, &w.kb), ["wren"]);
    assert!(!kinds(&w.conn).contains(&"member.archive".into()), "the failed op is not in the log either");
    w.conn.execute_batch("DROP TRIGGER temp.broken").unwrap();
    w.backup_ok();
}

/// A lock says nothing about the entry: the whole push fails, to be sent again, and leaves nothing.
#[test]
fn transient_error_fails_the_push() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-busy");
    let h = held_header(&w, 40, usual(&w), &[]);
    // archiving Kit also writes to a second database, which another connection has locked
    let side = w.env.root.join("side.db");
    let other = Connection::open(&side).unwrap();
    other.execute_batch("CREATE TABLE side_note (x)").unwrap();
    w.conn.execute("ATTACH ?1 AS side", [side.to_str().unwrap()]).unwrap();
    w.conn
        .execute_batch(&format!(
            "CREATE TEMP TRIGGER slow AFTER UPDATE ON main.member WHEN NEW.id = '{}' AND OLD.archived_at IS NULL
               AND NEW.archived_at IS NOT NULL
             BEGIN INSERT INTO side_note VALUES (1); END",
            w.kit
        ))
        .unwrap();
    w.conn.busy_timeout(Duration::from_millis(50)).unwrap();
    other.execute_batch("BEGIN IMMEDIATE; INSERT INTO side_note VALUES (0)").unwrap();

    let apply = resolve_op(&w.s1, 60, &whole(&h), "apply");
    let before = oplog::count(&w.conn).unwrap();
    // a transaction that has not touched the second database yet, so that only the entry meets the lock
    w.conn.execute_batch("BEGIN").unwrap();
    let err = ingest::accept(&w.conn, &w.s1, apply.clone(), T + HOUR, false).expect_err("the push must fail");
    w.conn.execute_batch("ROLLBACK").unwrap();
    assert!(db::is_busy(&err), "{err:#}");
    assert_eq!((oplog::count(&w.conn).unwrap(), outcomes(&w.conn, &h)), (before, None));

    other.execute_batch("ROLLBACK").unwrap();
    push(&w.conn, &w.s1, apply, T + HOUR, false);
    assert_usual_made(&w, &h);
    let noted: i64 = w.conn.query_row("SELECT count(*) FROM side_note", [], |r| r.get(0)).unwrap();
    assert_eq!(noted, 1, "the entry is what met the lock");
}

/// The same in the middle of the handle moves, which are written together (D-552): the removal is made
/// already when its addition meets the lock. No code is recorded for it, and the move is made whole when
/// the push comes again.
#[test]
fn transient_error_among_the_handle_moves_fails_the_push() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-busy-handles");
    let h = held_header(&w, 40, usual(&w), &[]);
    let side = w.env.root.join("side.db");
    let other = Connection::open(&side).unwrap();
    other.execute_batch("CREATE TABLE side_note (x)").unwrap();
    w.conn.execute("ATTACH ?1 AS side", [side.to_str().unwrap()]).unwrap();
    // the op that gives the heir the handle also writes to the locked database, and says that the
    // removal was in the log by then
    w.conn
        .execute_batch(&format!(
            "CREATE TEMP TRIGGER slow AFTER INSERT ON main.op WHEN NEW.id = '{}'
             BEGIN INSERT INTO side_note SELECT count(*) FROM main.op WHERE id = '{}'; END",
            derived(&h, "edits:1:to"),
            derived(&h, "edits:1")
        ))
        .unwrap();
    w.conn.busy_timeout(Duration::from_millis(50)).unwrap();
    other.execute_batch("BEGIN IMMEDIATE; INSERT INTO side_note VALUES (0)").unwrap();

    let apply = resolve_op(&w.s1, 60, &whole(&h), "apply");
    let before = oplog::count(&w.conn).unwrap();
    w.conn.execute_batch("BEGIN").unwrap();
    let err = ingest::accept(&w.conn, &w.s1, apply.clone(), T + HOUR, false).expect_err("the push must fail");
    w.conn.execute_batch("ROLLBACK").unwrap();
    assert!(db::is_busy(&err), "{err:#}");
    assert_eq!((oplog::count(&w.conn).unwrap(), outcomes(&w.conn, &h)), (before, None));
    assert_eq!(handles(&w.conn, &w.kit), ["wren"], "the removal went with it");

    other.execute_batch("ROLLBACK").unwrap();
    push(&w.conn, &w.s1, apply, T + HOUR, false);
    assert_usual_made(&w, &h);
    let noted: Vec<i64> = {
        let mut st = w.conn.prepare("SELECT x FROM side_note").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    };
    assert_eq!(noted, [1], "the addition is what met the lock, after its removal");
}

/// SQLite ends the whole transaction for some failures. An entry that meets one, an edit or a move to
/// Trash, fails the push: the entries after it would otherwise each be committed alone, without the
/// decision that asked for them.
#[test]
fn a_failure_that_ends_the_transaction_stops_the_unpack() {
    let _g = held::enable_ident3_for_test();
    for (i, entry) in ["edits:0", "edits:2:to", "trash:0"].into_iter().enumerate() {
        let w = system(&format!("up-over-{i}"));
        for n in [35, 36] {
            push(&w.conn, &w.s1, switch_op(&w.s1, n, &w.rin, T), T, false);
        }
        let edits = vec![archive(&w.kc), add_to(&group(), &w.kb), move_handle("wren", &w.kit, &w.kb)];
        let h = held_header(&w, 40, edits, &[&uid(35), &uid(36)]);
        w.conn
            .execute_batch(&format!(
                "CREATE TEMP TRIGGER fatal BEFORE INSERT ON main.op WHEN NEW.id = '{}'
                 BEGIN SELECT RAISE(ROLLBACK, 'planted'); END",
                derived(&h, entry)
            ))
            .unwrap();
        let before = oplog::count(&w.conn).unwrap();
        let apply = resolve_op(&w.s1, 60, &whole(&h), "apply");
        w.conn.execute_batch("BEGIN").unwrap();
        let answer = ingest::accept(&w.conn, &w.s1, apply.clone(), T + HOUR, false);
        assert!(w.conn.is_autocommit(), "{entry}: precondition: SQLite ended the transaction");
        assert_eq!(kinds(&w.conn), Vec::<String>::new(), "{entry}: nothing is committed alone");
        assert_eq!(oplog::count(&w.conn).unwrap(), before, "{entry}");
        let error = answer.expect_err("the push fails, and the device sends it again");
        assert!(format!("{error:#}").contains("planted"), "{entry}: {error:#}");

        w.conn.execute_batch("DROP TRIGGER fatal").unwrap();
        push(&w.conn, &w.s1, apply, T + HOUR, false);
        assert_eq!(outcomes(&w.conn, &h), Some(json!([])), "{entry}");
        assert_eq!(kinds(&w.conn).len(), 8, "{entry}: two edits, a move's two halves, two switches, two records");
        devices_agree(&w);
    }
}

/// A device whose clock is ahead of its wall clock stamps op after op in one millisecond, counting up.
/// What the person changes right after confirming still wins over the plan: every entry and record has
/// the header's own time and counter.
#[test]
fn an_edit_right_after_confirming_wins_while_held() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-next");
    let sw = push(&w.conn, &w.s1, switch_op(&w.s1, 36, &w.rin, T), T, false);
    let plan = vec![archive(&w.kc), archive(&w.rin), archive(&w.kit), add_to(&group(), &w.kb)];
    let h = held_header(&w, 40, plan, &[&sw.id]);
    let retract = |action: &str| json!({"action": action, "target_op_id": sw.id});
    for (n, kind, entity, payload) in [
        (50, "member.archive", &w.kit, json!({})),
        (51, "member.unarchive", &w.kit, json!({})),
        (52, "group.add_member", &group(), json!({"member_id": w.kb})),
        (53, "group.remove_member", &group(), json!({"member_id": w.kb})),
        (54, "front.change", &w.acct, retract("retract")),
        (55, "front.change", &w.acct, retract("unretract")),
    ] {
        let mut o = mk_op(&w.s1, n, kind, 1, Some(entity), 0, payload);
        o.hlc = Hlc { c: h.hlc.c + 1 + (n - 50) as u16, ..h.hlc };
        push(&w.conn, &w.s1, o, T + 2, false);
    }
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([superseded(&[2, 3])])));
    assert_eq!((archived(&w.conn, &w.kit), in_group(&w.conn, &w.kb)), (false, false));
    let trash = oplog::by_id(&w.conn, &derived(&h, "trash:marker")).unwrap().unwrap();
    assert_eq!(trash.payload["outcomes"], json!([superseded(&[0])]), "the switch stays out of Trash");
    let at = Hlc { node: SERVER_NODE, ..h.hlc };
    assert!(made(&w.conn).iter().all(|o| o.hlc == at), "{:?}", made(&w.conn));
    devices_agree(&w);
    w.backup_ok();
}

/// The same offline: the remap and a handle edit made right after it arrive in one push. The remap
/// unpacks first; the edit is kept.
#[test]
fn an_edit_right_after_confirming_wins_in_one_push() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-next-push");
    let h = header(&w.s1, 40, &w.kit, &[&w.kb], usual(&w), &[]);
    let mut edit = set_handles(&w.s1, 50, &w.kb, &["ash"]);
    edit.hlc = Hlc { c: h.hlc.c + 1, ..h.hlc };
    let h = push(&w.conn, &w.s1, h, T + 1, false);
    assert_eq!(handles(&w.conn, &w.kb), ["wren"]);
    push(&w.conn, &w.s1, edit, T + 1, false);
    assert_eq!(outcomes(&w.conn, &h), Some(json!([])));
    assert_eq!(handles(&w.conn, &w.kb), ["ash"]);
    devices_agree(&w);
}

/// Two devices confirm a remap each at one time and counter, so their plans have one stamp. No two ops
/// may write a field with it: which one wins would depend on the order they arrive in.
#[test]
fn two_plans_with_one_stamp_never_write_one_field() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-tie");
    push(&w.conn, &w.s1, set_handles(&w.s1, 35, &w.kit, &["wren", "robin"]), T, false);
    let first = header(&w.s1, 40, &w.kit, &[&w.kb], usual(&w), &[]);
    let first = push(&w.conn, &w.s1, first, T + 1, false);
    let plan = vec![archive(&w.kit), add_to(&group(), &w.kb), move_handle("robin", &w.kit, &w.kb)];
    let mut second = header(&w.s2, 41, &w.kit, &[&w.kb], plan, &[]);
    second.entity_id = Some(uid(151));
    second.hlc = Hlc { node: first.hlc.node + 1, ..first.hlc };
    second.seen_seq = oplog::max_seq(&w.conn, &first.scope).unwrap();
    let second = push(&w.conn, &w.s2, second, T + 1, false);
    assert_eq!(outcomes(&w.conn, &second), Some(json!([superseded(&[0, 1])])));
    assert_eq!(handles(&w.conn, &w.kb), ["wren", "robin"]);
    let at = Hlc { node: SERVER_NODE, ..first.hlc };
    let sets: Vec<Hlc> = made(&w.conn).into_iter().filter(|o| o.kind == "member.set").map(|o| o.hlc).collect();
    assert_eq!(sets, [at, at, Hlc { c: at.c + 1, ..at }, Hlc { c: at.c + 1, ..at }]);
    devices_agree(&w);
    w.backup_ok();
}

/// A second handle move of the same members goes just after the first (D-552: all removals precede all
/// additions in plan order, each stamped strictly above its member's fresh clock); a counter that runs
/// out carries into the next millisecond.
#[test]
fn a_second_handle_move_goes_after_the_first() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-carry");
    push(&w.conn, &w.s1, set_handles(&w.s1, 35, &w.kit, &["wren", "robin"]), T, false);
    let plan = vec![move_handle("wren", &w.kit, &w.kb), move_handle("robin", &w.kit, &w.kb)];
    let mut op = header(&w.s1, 40, &w.kit, &[&w.kb], plan, &[]);
    op.hlc.c = u16::MAX;
    let h = push(&w.conn, &w.s1, op, T + 1, false);
    let at = Hlc { node: SERVER_NODE, ..h.hlc };
    let next = Hlc { pt: at.pt + 1, c: 0, ..at };
    assert_eq!(made(&w.conn).iter().map(|o| o.hlc).collect::<Vec<_>>(), [at, next, at, next, at, at]);
    assert_eq!(outcomes(&w.conn, &h), Some(json!([])));
    assert_eq!(handles(&w.conn, &w.kb), ["wren", "robin"]);
    devices_agree(&w);
}

/// Another op, ours or somebody else's, is under an id the server derives: it stays, and the entry says so.
#[test]
fn derived_id_present_refused_id_taken() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-id");
    let op = header(&w.s1, 40, &w.kit, &[&w.kb], usual(&w), &[]);
    let (bob, _) = make_account(&w.conn, &uid(82), "carol");
    let squat = |s: &Session, n: u64, name: &str| {
        let mut o = mk_op(s, n, "pref.set", 1, None, 0, json!({"device": "", "key": "x", "value": n}));
        o.id = derived(&op, name);
        push(&w.conn, s, o, T, false)
    };
    let (ours, theirs) = (squat(&w.s1, 34, "edits:0"), squat(&bob, 35, "edits:1:to"));
    let h = push(&w.conn, &w.s1, op.clone(), T + 1, false);
    assert_eq!(outcomes(&w.conn, &h), Some(json!([refused("id_taken", &[0, 1])])));
    assert_eq!((archived(&w.conn, &w.kit), handles(&w.conn, &w.kit)), (false, vec!["wren".to_string()]));
    for o in [ours, theirs] {
        assert_eq!(oplog::by_id(&w.conn, &o.id).unwrap().unwrap().payload, o.payload);
    }
}

#[test]
fn reverse_before_apply_never_unpacks() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-reversed");
    let h = held_header(&w, 40, usual(&w), &[]);
    push(&w.conn, &w.s1, reverse(&w.s1, 50, &remap_id(), true), T + 2, false);
    resolve(&w, 60, &h, "apply");
    push(&w.conn, &w.s1, switch_op(&w.s1, 61, &w.rin, T + HOUR), T + HOUR, false);
    assert_eq!((made(&w.conn), archived(&w.conn, &w.kit)), (vec![], false));
    // Apply again: the remap participates for the first time
    push(&w.conn, &w.s1, reverse(&w.s1, 62, &remap_id(), false), T + HOUR, false);
    assert_usual_made(&w, &h);
    let first = made(&w.conn);
    push(&w.conn, &w.s1, reverse(&w.s1, 63, &remap_id(), true), T + HOUR, false);
    push(&w.conn, &w.s1, reverse(&w.s1, 64, &remap_id(), false), T + HOUR, false);
    assert_eq!(made(&w.conn), first, "reversing after it undoes nothing, and applying again makes nothing");
    assert!(archived(&w.conn, &w.kit));
}

#[test]
fn discard_after_apply_undoes_nothing() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-discard");
    let h = held_header(&w, 40, usual(&w), &[]);
    resolve(&w, 60, &h, "apply");
    let first = made(&w.conn);
    push(&w.conn, &w.s1, release(&w, 61, &h), T + HOUR, false);
    assert_eq!(made(&w.conn), first);
    assert_usual_made(&w, &h);
}

pub(crate) fn release(w: &World, n: u64, h: &Op) -> Op {
    let mut o = resolve_op(&w.s1, n, &whole(h), "discard");
    o.payload["companion_action"] = json!("release");
    o
}

/// "Discard, but keep the other edits": the edits are made though the remap never applies, reversed or
/// not; the moves to Trash are the remap's own and are not. A plain discard makes nothing.
#[test]
fn release_unpacks_edits_not_trash() {
    let _g = held::enable_ident3_for_test();
    for (release_it, reversed) in [(true, false), (true, true), (false, false)] {
        let w = system(&format!("up-release-{release_it}-{reversed}"));
        let sw = switch_op(&w.s1, 39, &w.rin, T);
        push(&w.conn, &w.s1, sw.clone(), T, false);
        let h = held_header(&w, 40, usual(&w), &[&sw.id]);
        if reversed {
            push(&w.conn, &w.s1, reverse(&w.s1, 50, &remap_id(), true), T + 2, false);
        }
        let discard = if release_it { release(&w, 60, &h) } else { resolve_op(&w.s1, 60, &whole(&h), "discard") };
        push(&w.conn, &w.s1, discard, T + HOUR, false);
        assert!(remap::load(&w.conn, &w.acct).unwrap().remaps.is_empty(), "the remap itself never applies");
        if release_it {
            assert_usual_made(&w, &h);
            assert!(!kinds(&w.conn).iter().any(|k| k.starts_with("front.")), "no switch is moved to Trash");
            assert!(oplog::by_id(&w.conn, &derived(&h, "trash:marker")).unwrap().is_none());
        } else {
            assert_eq!(made(&w.conn), vec![]);
        }
    }
}

/// The remap applies but was reversed by a change that is then discarded: with that gone it participates.
#[test]
fn discarded_reversal_unpacks() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-unreversed");
    let h = held_header(&w, 40, usual(&w), &[]);
    // only a reversal that a restore brought back can be discarded; the person first applied it
    let rev = push(&w.conn, &w.s2, reverse(&w.s2, 50, &remap_id(), true), T + 2, true);
    let item = core_held::item_id(&rev.id, &Part::Restored);
    push(&w.conn, &w.s1, resolve_op(&w.s1, 60, &item, "apply"), T + HOUR, false);
    resolve(&w, 61, &h, "apply");
    assert_eq!(made(&w.conn), vec![], "applied, and reversed");
    push(&w.conn, &w.s1, resolve_op(&w.s1, 62, &item, "discard"), T + HOUR, false);
    assert_usual_made(&w, &h);
}

/// While an account is quarantined nothing is unpacked; the repair is no ledger write, so the next start
/// finds what applies now.
#[test]
fn quarantined_then_repaired_remap_unpacks_at_start() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-quarantine");
    push(&w.conn, &w.s1, switch_op(&w.s1, 39, &w.rin, T), T, false);
    w.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
    let h = push(&w.conn, &w.s1, header(&w.s1, 40, &w.kit, &[&w.kb], usual(&w), &[]), T + 1, false);
    assert!(is_quarantined(&w.conn, &w.acct));
    let w = w.restarted();
    assert_eq!(made(&w.conn), vec![], "a start leaves a quarantined account alone");
    assert!(held::repair_account(&w.conn, &w.acct).unwrap().repaired);
    assert_eq!(made(&w.conn), vec![], "the repair itself writes no op");
    push(&w.conn, &w.s1, switch_op(&w.s1, 41, &w.rin, T + 2), T + 2, true);
    assert_eq!(made(&w.conn), vec![], "and neither does a device's restore push, whatever is due");
    // the op that finds its account broken returns a ledger that says so, and is no moment to unpack
    let mut broken = held::load_ledger(&w.conn, &w.acct).unwrap().unwrap();
    broken.quarantined = true;
    assert_eq!(remap::plan::after_ledger(&w.conn, &w.acct, &broken, T + 3).unwrap(), vec![]);
    let w = w.restarted();
    assert!(!is_quarantined(&w.conn, &w.acct));
    assert_usual_made(&w, &h);
    let first = made(&w.conn);
    let w = w.restarted();
    assert_eq!(made(&w.conn), first, "once");
    w.backup_ok();

    // decided while quarantined: the choice is kept, and what it makes waits for the repair as well
    for released in [false, true] {
        let w = system(&format!("up-quarantine-{released}"));
        let h = held_header(&w, 40, usual(&w), &[]);
        w.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
        let choice = if released { release(&w, 60, &h) } else { resolve_op(&w.s1, 60, &whole(&h), "apply") };
        push(&w.conn, &w.s1, choice, T + HOUR, false);
        assert!(is_quarantined(&w.conn, &w.acct));
        assert_eq!(made(&w.conn), vec![], "released={released}");
        assert!(held::repair_account(&w.conn, &w.acct).unwrap().repaired);
        let w = w.restarted();
        assert_usual_made(&w, &h);
    }
}

/// A remap a restore brought back waits for the person: no start and no other write may unpack it.
#[test]
fn catch_up_skips_restored_waiting_remap() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-restored");
    let now = chorus_server::now_ms();
    reconcile::start(&w.conn, now).unwrap();
    let h = push(&w.conn, &w.s1, header(&w.s1, 40, &w.kit, &[&w.kb], usual(&w), &[]), now, true);
    let w = w.restarted();
    push(&w.conn, &w.s1, switch_op(&w.s1, 41, &w.rin, T + HOUR), T + HOUR, false);
    assert_eq!(made(&w.conn), vec![]);
    assert_eq!(remap::plan::waiting(&w.conn).unwrap(), 0, "it waits for the person, not for the server");
    let item = core_held::item_id(&h.id, &Part::Restored);
    push(&w.conn, &w.s1, resolve_op(&w.s1, 60, &item, "apply"), T + HOUR, false);
    assert_usual_made(&w, &h);
}

#[test]
fn catch_up_stops_at_budget_and_finishes_next_start() {
    let _g = held::enable_ident3_for_test();
    let budget = Budget::default();
    assert_eq!((budget.headers, budget.time), (32, Duration::from_secs(2)));

    let w = system("up-budget");
    w.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
    let headers: Vec<Op> = (0..5)
        .map(|i| {
            let mut o = header(&w.s1, 40 + i, &w.kit, &[&w.kb], vec![add_to(&group(), &w.kb)], &[]);
            o.entity_id = Some(uid(150 + i));
            push(&w.conn, &w.s1, o, T + 1, false)
        })
        .collect();
    assert!(held::repair_account(&w.conn, &w.acct).unwrap().repaired);
    let waiting = || {
        let health = chorus_server::health::snapshot_db(&w.conn, 0).unwrap();
        health["remaps_waiting_to_unpack"].as_u64().unwrap()
    };
    let open = || headers.iter().filter(|h| outcomes(&w.conn, h).is_none()).count();
    let long = Duration::from_secs(600);
    assert_eq!(catch_up(&w.conn, T, Budget { headers: 2, time: long }).unwrap(), 2);
    assert_eq!((open(), waiting()), (3, 3), "the oldest first, the rest counted");
    assert!(outcomes(&w.conn, &headers[1]).is_some());
    // out of time from the outset: one is still made, so that every start gets somewhere
    assert_eq!(catch_up(&w.conn, T, Budget { headers: 32, time: Duration::ZERO }).unwrap(), 1);
    assert_eq!((open(), waiting()), (2, 2));
    let w = w.restarted();
    let health = chorus_server::health::snapshot_db(&w.conn, 0).unwrap();
    assert_eq!(health["remaps_waiting_to_unpack"], 0);
    assert!(headers.iter().all(|h| outcomes(&w.conn, h) == Some(json!([]))));
}

fn waiting_to_unpack(conn: &Connection) -> u64 {
    chorus_server::health::snapshot_db(conn, 0).unwrap()["remaps_waiting_to_unpack"].as_u64().unwrap()
}

/// No part can be closed until the trigger is dropped, so every unpack fails as a whole.
fn break_records(conn: &Connection) {
    conn.execute_batch(
        "CREATE TEMP TRIGGER no_record BEFORE INSERT ON main.op WHEN NEW.kind = 'remap.unpacked'
         BEGIN SELECT RAISE(ABORT, 'planted'); END",
    )
    .unwrap();
}

/// An unpack that fails as a whole refuses nothing and is counted until it is made. Doing it again costs
/// all of it, so it is tried again by the next start or a new decision about that remap, not by every
/// switch.
#[test]
fn a_failed_unpack_waits_for_a_decision_or_a_start() {
    let _g = held::enable_ident3_for_test();
    for next in ["start", "apply", "hold, apply", "reverse, unreverse", "release"] {
        let w = system(&format!("up-failed-{}", &next[..4]));
        let h = held_header(&w, 40, usual(&w), &[]);
        break_records(&w.conn);
        resolve(&w, 60, &h, "apply");
        assert_eq!((made(&w.conn), waiting_to_unpack(&w.conn)), (vec![], 1), "{next}");
        w.conn.execute_batch("DROP TRIGGER no_record").unwrap();
        push(&w.conn, &w.s1, switch_op(&w.s1, 61, &w.rin, T + HOUR), T + HOUR, false);
        assert_eq!((made(&w.conn), waiting_to_unpack(&w.conn)), (vec![], 1), "{next}: a switch is no decision");
        let w = match next {
            "start" => w.restarted(),
            "apply" | "hold, apply" => {
                for (n, resolution) in (70..).zip(next.split(", ")) {
                    resolve(&w, n, &h, resolution);
                }
                w
            }
            "release" => {
                push(&w.conn, &w.s1, release(&w, 70, &h), T + HOUR, false);
                w
            }
            _ => {
                push(&w.conn, &w.s1, reverse(&w.s1, 70, &remap_id(), true), T + HOUR, false);
                assert_eq!(waiting_to_unpack(&w.conn), 0, "a remap that is undone waits for nothing");
                push(&w.conn, &w.s1, reverse(&w.s1, 71, &remap_id(), false), T + HOUR, false);
                w
            }
        };
        assert_usual_made(&w, &h);
        assert_eq!(waiting_to_unpack(&w.conn), 0, "{next}");
    }
}

/// What fails at a start uses up its budget as what is made does, and is counted with what is left.
#[test]
fn a_start_spends_its_budget_on_failures_too() {
    let _g = held::enable_ident3_for_test();
    let long = Duration::from_secs(600);
    for (budget, tried) in [(Budget { headers: 2, time: long }, 4), (Budget { headers: 32, time: Duration::ZERO }, 2)] {
        let w = system(&format!("up-spent-{tried}"));
        w.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
        for i in 0..5 {
            let mut o = header(&w.s1, 40 + i, &w.kit, &[&w.kb], vec![add_to(&group(), &w.kb)], &[]);
            o.entity_id = Some(uid(150 + i));
            push(&w.conn, &w.s1, o, T + 1, false);
        }
        assert!(held::repair_account(&w.conn, &w.acct).unwrap().repaired);
        break_records(&w.conn);
        for start in ["first", "second"] {
            assert_eq!(catch_up(&w.conn, T, budget).unwrap(), 0, "{start}");
            assert_eq!((made(&w.conn), waiting_to_unpack(&w.conn)), (vec![], 5), "{start}: all are counted");
        }
        // which were tried shows at the next switch: it makes the others. The second start tried other
        // ones than the first: what keeps failing keeps nothing from its turn
        w.conn.execute_batch("DROP TRIGGER no_record").unwrap();
        push(&w.conn, &w.s1, switch_op(&w.s1, 61, &w.rin, T + HOUR), T + HOUR, false);
        assert_eq!(waiting_to_unpack(&w.conn), tried);
        assert_eq!(catch_up(&w.conn, T, Budget::default()).unwrap() as u64, tried);
        assert_eq!(waiting_to_unpack(&w.conn), 0);
    }
}

/// An account whose plans never come due is folded at every start; the ones a start had no time for go
/// before it at the next. A released remap's switches stay where they are, so its open Trash is not
/// counted as waiting.
#[test]
fn accounts_left_by_the_last_start_go_first() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-order");
    let h = held_header(&w, 40, usual(&w), &[]);
    push(&w.conn, &w.s1, release(&w, 60, &h), T + HOUR, false);
    // bob's remap applies while his account is quarantined, and he writes nothing after the repair
    let sb = Session {
        caps: w.s1.caps.clone(),
        account_id: w.bob.clone(),
        device_id: "dev1-bob".into(),
        sample: chorus_core::time::ClockSample { server_time: T, mono: None, boot_id: None, offset_ms: 0 },
    };
    let (kay, kim) = (uid(110), uid(111));
    seed_members(&w.conn, &sb, &[(&kay, "Kay"), (&kim, "Kim")], 120);
    push(&w.conn, &sb, holds_on_op(&sb, 130), T, false);
    w.conn
        .execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x' WHERE account_id = ?1", [&w.bob])
        .unwrap();
    let mut his = header(&sb, 140, &kay, &[&kim], vec![archive(&kay)], &[]);
    his.entity_id = Some(uid(150));
    push(&w.conn, &sb, his, T + 1, false);
    assert!(held::repair_account(&w.conn, &w.bob).unwrap().repaired);
    assert!(w.acct < w.bob, "precondition: alice is asked first");

    let no_time = Budget { headers: 32, time: Duration::ZERO };
    assert_eq!(catch_up(&w.conn, T, no_time).unwrap(), 0);
    assert_eq!((archived(&w.conn, &kay), waiting_to_unpack(&w.conn)), (false, 1));
    assert_eq!(catch_up(&w.conn, T, no_time).unwrap(), 1);
    assert_eq!((archived(&w.conn, &kay), waiting_to_unpack(&w.conn)), (true, 0));
}

/// Kit's switch waits to be shown when the remap that moves it to Trash is applied: the reveal is taken
/// back at once, and the followers are told neither of the switch nor of anything the plan does.
#[test]
fn apply_with_plan_retracting_pending_reveal_pings_nobody() {
    let _g = held::enable_ident3_for_test();
    for applied in [false, true] {
        let w = system(&format!("up-pending-{applied}"));
        let delay = r#"{"min_s": 7200, "max_s": 7200}"#;
        w.conn.execute("UPDATE follow SET ceiling = json_set(ceiling, '$.delay', json(?1))", [delay]).unwrap();
        let sw = switch_op(&w.s1, 40, &w.kit, T);
        push(&w.conn, &w.s1, sw.clone(), T, false);
        let told = |sql: &str| -> i64 {
            w.conn.query_row(&format!("SELECT count(*) FROM notification WHERE {sql}"), [], |r| r.get(0)).unwrap()
        };
        let pending = format!("delivered_at IS NULL AND cancelled_at IS NULL AND payload LIKE '%{}%'", w.kit);
        assert_eq!(told(&pending), 1, "precondition: a reveal is pending");
        let planned = header(&w.s2, 41, &w.kit, &[&w.kb], usual(&w), &[&sw.id]);
        let h = push(&w.conn, &w.s2, planned, T + 1, false);
        let ledger = held::load_ledger(&w.conn, &w.acct).unwrap().unwrap();
        assert_eq!(ledger.outcomes.get(&h.id), Some(&core_held::Outcome::Waiting), "precondition: held");
        if applied {
            resolve(&w, 60, &h, "apply");
            assert_usual_made(&w, &h);
        }
        assert_eq!(told(&pending), i64::from(!applied), "applied={applied}: the reveal");
        w.deliver(T + 24 * HOUR);
        // while the remap waits, the switch is shown as any other
        assert_eq!(told("delivered_at IS NOT NULL") > 0, !applied, "applied={applied}");
        assert_eq!(w.shown("").contains(&w.kit), !applied, "{}", w.shown(""));
    }
}

/// A rebuild makes the same rows from the log, writes no op, and leaves an open plan open.
#[test]
fn rebuild_never_unpacks_and_verify_rebuild_passes() {
    let _g = held::enable_ident3_for_test();
    let mut w = system("up-rebuild");
    let h = held_header(&w, 40, usual(&w), &[]);
    resolve(&w, 60, &h, "apply");
    let first = made(&w.conn);
    project::rebuild(&mut w.conn).unwrap();
    assert_eq!(made(&w.conn), first);
    assert_usual_made(&w, &h);
    devices_agree(&w);
    w.backup_ok();

    let mut w = system("up-rebuild-open");
    w.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
    let h = push(&w.conn, &w.s1, header(&w.s1, 40, &w.kit, &[&w.kb], usual(&w), &[]), T + 1, false);
    assert!(held::repair_account(&w.conn, &w.acct).unwrap().repaired);
    let ops = oplog::count(&w.conn).unwrap();
    project::rebuild(&mut w.conn).unwrap();
    assert_eq!((oplog::count(&w.conn).unwrap(), outcomes(&w.conn, &h)), (ops, None));
}

/// The server came back from a backup made before the unpack. Devices send back what they had of it; the
/// remap waits until the person applies it again, and then only what is missing is made, as it was.
#[test]
fn restore_repush_then_reapply_writes_only_missing() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-before");
    let h = held_header(&w, 40, usual(&w), &[]);
    resolve(&w, 60, &h, "apply");
    let first = made(&w.conn);
    assert_eq!(first.len(), 6, "four edits and the records of both parts");
    // what the order of the log gives a copy: everything else about it must be the same
    let same = |o: &Op| Op { seq: None, seen_seq: 0, received_at: None, ..o.clone() };
    for kept in [vec![], vec![0], vec![1], vec![1, 2], vec![3], vec![0, 1, 2, 3], vec![4], vec![5], vec![0, 1, 2, 3, 4]]
    {
        let w = system(&format!("up-after-{kept:?}").replace([' ', ',', '[', ']'], ""));
        let again = held_header(&w, 40, usual(&w), &[]);
        assert_eq!(again.id, h.id);
        reconcile::start(&w.conn, T + 3).unwrap();
        for i in &kept {
            let (ack, accepted) = ingest::accept(&w.conn, &w.s1, first[*i].clone(), T + 3, true).unwrap();
            assert!(ack.error.is_none() && accepted.unwrap().derived.is_empty(), "{:?}", ack.error);
        }
        assert_eq!(made(&w.conn).len(), kept.len(), "{kept:?}: a restore unpacks nothing");
        resolve(&w, 61, &h, "apply");
        let mut now: Vec<Op> = made(&w.conn).iter().map(same).collect();
        // the record says the part is done, so with it nothing else is made
        let mut want: Vec<Op> =
            (0..6).filter(|i| kept.contains(i) || *i == 5 || !kept.contains(&4)).map(|i| same(&first[i])).collect();
        now.sort_by(|a, b| a.id.cmp(&b.id));
        want.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(now, want, "{kept:?}");
        if !kept.contains(&4) {
            assert_usual_made(&w, &h);
            devices_agree(&w);
        }
    }
}

#[test]
fn export_import_keeps_unpacked_and_marker_and_never_unpacks() {
    let _g = held::enable_ident3_for_test();
    for applied in [true, false] {
        let w = system(&format!("up-export-{applied}"));
        let h = held_header(&w, 40, usual(&w), &[]);
        if applied {
            resolve(&w, 60, &h, "apply");
        }
        let first = made(&w.conn);
        chorus_server::export_job::build(&w.env.cfg, &w.conn, "job1", &w.acct, T + HOUR, &mut |_| true).unwrap();
        let zip = chorus_server::export_job::dir(&w.env.cfg).join("job1.zip");
        let dst = Env::new(&format!("up-import-{applied}"));
        {
            let (_l, mut conn) = dst.open_server();
            chorus_server::import::import_account(&dst.cfg, &mut conn, &zip, &Default::default(), T + 2 * HOUR)
                .unwrap();
        }
        let (_l, conn) = dst.open_server(); // and its catch-up
        let same = |ops: Vec<Op>| ops.into_iter().map(|o| (o.id, o.kind, o.payload, o.hlc)).collect::<Vec<_>>();
        assert_eq!(same(made(&conn)), same(first), "applied={applied}");
        assert_eq!(outcomes(&conn, &h).is_some(), applied);
        assert_eq!((archived(&conn, &w.kit), handles(&conn, &w.kb).len()), (applied, usize::from(applied)));
        let snap = backup::create(&dst.cfg, None).unwrap();
        backup::check_restorable(&snap, &dst.root).unwrap();
    }
}

/// The record names entries by index and says why in codes: no handle, name or id of what was planned.
#[test]
fn marker_lists_codes_only() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-codes");
    let plan = vec![
        archive(&w.kit),
        move_handle("wren", &w.kit, &w.rin),
        add_to(&uid(99), &w.kb),
        archive(&w.rin),
        add_to(&group(), &w.kc),
    ];
    let h = held_header(&w, 40, plan, &[]);
    push(&w.conn, &w.s1, mk_op(&w.s1, 50, "member.unarchive", 1, Some(&w.kit), 0, json!({})), T + 2, false);
    push(&w.conn, &w.s1, mk_op(&w.s1, 51, "member.delete", 1, Some(&w.rin), 0, json!({})), T + 2, false);
    resolve(&w, 60, &h, "apply");
    let marker = oplog::by_id(&w.conn, &derived(&h, "edits:marker")).unwrap().unwrap();
    let want = json!([superseded(&[0]), refused("deleted", &[3]), refused("gone", &[1, 2])]);
    assert_eq!(marker.payload, json!({"remap_op_id": h.id, "part": "edits", "outcomes": want}));
    assert!(marker.entity().is_none());
}

/// D-552: dependent handle swaps (3-for-3, 5-for-5, and a 3-way cycle at the 5-handle limit) are
/// judged on their end state, with removals written before additions so no intermediate list crosses 5.
#[test]
fn handle_swap_3_for_3_and_5_for_5() {
    let _g = held::enable_ident3_for_test();
    for n in [3usize, 5usize] {
        let w = system(&format!("up-swap-{n}"));
        let a: Vec<String> = (1..=n).map(|i| format!("aa{i}")).collect();
        let b: Vec<String> = (1..=n).map(|i| format!("bb{i}")).collect();
        let a_ref: Vec<&str> = a.iter().map(String::as_str).collect();
        let b_ref: Vec<&str> = b.iter().map(String::as_str).collect();
        push(&w.conn, &w.s1, set_handles(&w.s1, 35, &w.kit, &a_ref), T, false);
        push(&w.conn, &w.s1, set_handles(&w.s1, 36, &w.kb, &b_ref), T, false);
        let mut plan: Vec<Value> = a.iter().map(|h| move_handle(h, &w.kit, &w.kb)).collect();
        plan.extend(b.iter().map(|h| move_handle(h, &w.kb, &w.kit)));
        let h = held_header(&w, 40, plan, &[]);
        resolve(&w, 60, &h, "apply");
        assert_eq!(outcomes(&w.conn, &h), Some(json!([])), "n={n}");
        assert_eq!(handles(&w.conn, &w.kit), b, "n={n}: kit gets kb's handles");
        assert_eq!(handles(&w.conn, &w.kb), a, "n={n}: kb gets kit's handles");
        for m in [&w.kit, &w.kb] {
            let stamps: Vec<Hlc> = made(&w.conn)
                .into_iter()
                .filter(|o| o.kind == "member.set" && o.entity() == Some(m.as_str()))
                .map(|o| o.hlc)
                .collect();
            assert_eq!(stamps.len(), 2 * n, "n={n}: removal + addition per handle");
            assert!(stamps.windows(2).all(|w| w[0] < w[1]), "n={n}: stamps move forward: {stamps:?}");
        }
        devices_agree(&w);
        w.backup_ok();
    }

    // 3-way cycle at the 5-handle limit: kit -> kb -> kc -> kit
    let w = system("up-swap-cycle");
    push(&w.conn, &w.s1, set_handles(&w.s1, 35, &w.kit, &["a1", "a2", "a3", "a4", "a5"]), T, false);
    push(&w.conn, &w.s1, set_handles(&w.s1, 36, &w.kb, &["b1", "b2", "b3", "b4", "b5"]), T, false);
    push(&w.conn, &w.s1, set_handles(&w.s1, 37, &w.kc, &["c1", "c2", "c3", "c4", "c5"]), T, false);
    let plan =
        vec![move_handle("a1", &w.kit, &w.kb), move_handle("b1", &w.kb, &w.kc), move_handle("c1", &w.kc, &w.kit)];
    let h = held_header(&w, 40, plan, &[]);
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([])));
    assert_eq!(handles(&w.conn, &w.kit), ["a2", "a3", "a4", "a5", "c1"]);
    assert_eq!(handles(&w.conn, &w.kb), ["b2", "b3", "b4", "b5", "a1"]);
    assert_eq!(handles(&w.conn, &w.kc), ["c2", "c3", "c4", "c5", "b1"]);
    devices_agree(&w);
}

/// D-552: one bad handle move never refuses an unrelated move of the same member, and each entry gets
/// its own true outcome code (including when a bad entry leaves its giver at the limit).
#[test]
fn handle_move_gone_heir_keeps_other_move_of_same_member() {
    let _g = held::enable_ident3_for_test();

    // gone heir leaves the other move of the same member intact
    let w = system("up-gone-keeps");
    push(&w.conn, &w.s1, set_handles(&w.s1, 35, &w.kit, &["wren", "robin"]), T, false);
    let plan = vec![move_handle("wren", &w.kit, &uid(99)), move_handle("robin", &w.kit, &w.kc)];
    let h = held_header(&w, 40, plan, &[]);
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([refused("gone", &[0])])));
    assert_eq!((handles(&w.conn, &w.kit), handles(&w.conn, &w.kc)), (vec!["wren".into()], vec!["robin".into()]));
    devices_agree(&w);

    // id_taken on one move keeps the other move of the same member
    let w = system("up-id-keeps");
    push(&w.conn, &w.s1, set_handles(&w.s1, 35, &w.kit, &["wren", "robin"]), T, false);
    let plan = vec![move_handle("wren", &w.kit, &w.kb), move_handle("robin", &w.kit, &w.kc)];
    let op = header(&w.s1, 40, &w.kit, &[&w.kb], plan, &[]);
    let mut squat = mk_op(&w.s1, 36, "pref.set", 1, None, 0, json!({"device": "", "key": "x", "value": 1}));
    squat.id = derived(&op, "edits:0:to");
    push(&w.conn, &w.s1, squat, T, false);
    let h = push(&w.conn, &w.s1, op, T + 1, false);
    assert_eq!(outcomes(&w.conn, &h), Some(json!([refused("id_taken", &[0])])));
    assert_eq!(handles(&w.conn, &w.kit), ["wren"]);
    assert_eq!(handles(&w.conn, &w.kb), Vec::<String>::new());
    assert_eq!(handles(&w.conn, &w.kc), ["robin"]);

    // gone heir means giver keeps its 5th handle, so an incoming move to giver is over limit
    let w = system("up-gone-recount");
    push(&w.conn, &w.s1, set_handles(&w.s1, 35, &w.kit, &["a1", "a2", "a3", "a4", "a5"]), T, false);
    push(&w.conn, &w.s1, set_handles(&w.s1, 36, &w.kb, &["b1", "b2", "b3", "b4"]), T, false);
    let plan = vec![move_handle("a1", &w.kit, &uid(99)), move_handle("b1", &w.kb, &w.kit)];
    let h = held_header(&w, 40, plan, &[]);
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([refused("gone", &[0]), refused("unprocessable", &[1])])));
    assert_eq!(handles(&w.conn, &w.kit), ["a1", "a2", "a3", "a4", "a5"]);
    assert_eq!(handles(&w.conn, &w.kb), ["b1", "b2", "b3", "b4"]);

    // a taken handle is caught in step 1, freeing the target's 5th slot for the next entry
    let w = system("up-taken-slot");
    push(&w.conn, &w.s1, set_handles(&w.s1, 35, &w.rin, &["robin"]), T, false);
    push(&w.conn, &w.s1, set_handles(&w.s1, 36, &w.kb, &["b1", "b2", "b3", "b4"]), T, false);
    w.conn.execute("UPDATE account SET handle = 'wren' WHERE id = ?1", [&w.bob]).unwrap();
    let plan = vec![move_handle("wren", &w.kit, &w.kb), move_handle("robin", &w.rin, &w.kb)];
    let h = held_header(&w, 40, plan, &[]);
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([refused("taken", &[0])])));
    assert_eq!(handles(&w.conn, &w.kit), ["wren"]);
    assert_eq!(handles(&w.conn, &w.rin), Vec::<String>::new());
    assert_eq!(handles(&w.conn, &w.kb), ["b1", "b2", "b3", "b4", "robin"]);

    // step 4: a write failure on one entry rolls back, marks that entry, and restarts without it
    let w = system("up-write-fail-keeps");
    push(&w.conn, &w.s1, set_handles(&w.s1, 35, &w.kit, &["wren", "robin"]), T, false);
    let plan = vec![move_handle("wren", &w.kit, &w.kb), move_handle("robin", &w.kit, &w.kc)];
    let h = held_header(&w, 40, plan, &[]);
    fail_on(&w.conn, "member", &format!("NEW.id = '{}'", w.kb));
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([refused("unprocessable", &[0])])));
    assert_eq!(handles(&w.conn, &w.kit), ["wren"]);
    assert_eq!(handles(&w.conn, &w.kb), Vec::<String>::new());
    assert_eq!(handles(&w.conn, &w.kc), ["robin"]);
}

/// D-552 step 2: when net counts pass 5, drop the last entry in plan order adding to an over-limit
/// member (`unprocessable`) and recount, keeping everything else that fits.
#[test]
fn handle_move_over_limit_drops_only_what_does_not_fit() {
    let _g = held::enable_ident3_for_test();

    // simple overflow: only the second move to kb is dropped; the first to kb and the move to kc stand
    let w = system("up-over-simple");
    push(&w.conn, &w.s1, set_handles(&w.s1, 35, &w.kit, &["a1", "a2", "a3"]), T, false);
    push(&w.conn, &w.s1, set_handles(&w.s1, 36, &w.kb, &["b1", "b2", "b3", "b4"]), T, false);
    push(&w.conn, &w.s1, set_handles(&w.s1, 37, &w.kc, &["c1"]), T, false);
    let plan =
        vec![move_handle("a1", &w.kit, &w.kb), move_handle("a2", &w.kit, &w.kb), move_handle("a3", &w.kit, &w.kc)];
    let h = held_header(&w, 40, plan, &[]);
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([refused("unprocessable", &[1])])));
    assert_eq!(handles(&w.conn, &w.kit), ["a2"]);
    assert_eq!(handles(&w.conn, &w.kb), ["b1", "b2", "b3", "b4", "a1"]);
    assert_eq!(handles(&w.conn, &w.kc), ["c1", "a3"]);
    devices_agree(&w);

    // swap + overflow at the limit: drops only the extra move to kb, keeps the 1-for-1 swap
    let w = system("up-over-swap");
    push(&w.conn, &w.s1, set_handles(&w.s1, 35, &w.kit, &["a1", "a2", "a3", "a4", "a5"]), T, false);
    push(&w.conn, &w.s1, set_handles(&w.s1, 36, &w.kb, &["b1", "b2", "b3", "b4", "b5"]), T, false);
    let plan =
        vec![move_handle("a1", &w.kit, &w.kb), move_handle("a2", &w.kit, &w.kb), move_handle("b1", &w.kb, &w.kit)];
    let h = held_header(&w, 40, plan, &[]);
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([refused("unprocessable", &[1])])));
    assert_eq!(handles(&w.conn, &w.kit), ["a2", "a3", "a4", "a5", "b1"]);
    assert_eq!(handles(&w.conn, &w.kb), ["b2", "b3", "b4", "b5", "a1"]);
    devices_agree(&w);
    w.backup_ok();
}

/// D-552: a 5-for-5 swap after staggered handle edits produces identical state across live projection,
/// `project::rebuild`, devices, backup verification, and export/import.
#[test]
fn handle_swap_rebuild_matches_live() {
    let _g = held::enable_ident3_for_test();
    let mut w = system("up-swap-rebuild");
    let a = ["a1", "a2", "a3", "a4", "a5"];
    let b = ["b1", "b2", "b3", "b4", "b5"];
    push(&w.conn, &w.s1, set_handles(&w.s1, 35, &w.kit, &a), T, false);
    push(&w.conn, &w.s1, set_handles(&w.s1, 36, &w.kb, &b), T, false);
    let mut plan: Vec<Value> = a.iter().map(|h| move_handle(h, &w.kit, &w.kb)).collect();
    plan.extend(b.iter().map(|h| move_handle(h, &w.kb, &w.kit)));
    let h = held_header(&w, 40, plan, &[]);
    // edit both lists after the header at different stamps so each member starts from its own clock
    push(&w.conn, &w.s1, set_handles(&w.s1, 50, &w.kit, &a), T + 2, false);
    push(&w.conn, &w.s1, set_handles(&w.s1, 55, &w.kb, &b), T + 4, false);
    resolve(&w, 60, &h, "apply");
    assert_eq!(outcomes(&w.conn, &h), Some(json!([])));
    assert_eq!(handles(&w.conn, &w.kit), b);
    assert_eq!(handles(&w.conn, &w.kb), a);
    let live_made = made(&w.conn);

    project::rebuild(&mut w.conn).unwrap();
    assert_eq!(made(&w.conn), live_made);
    assert_eq!(handles(&w.conn, &w.kit), b);
    assert_eq!(handles(&w.conn, &w.kb), a);
    devices_agree(&w);
    w.backup_ok();

    // export / import keeps the exact same ops and final handles
    chorus_server::export_job::build(&w.env.cfg, &w.conn, "swap1", &w.acct, T + HOUR, &mut |_| true).unwrap();
    let zip = chorus_server::export_job::dir(&w.env.cfg).join("swap1.zip");
    let dst = Env::new("up-swap-import");
    {
        let (_l, mut conn) = dst.open_server();
        chorus_server::import::import_account(&dst.cfg, &mut conn, &zip, &Default::default(), T + 2 * HOUR).unwrap();
    }
    let (_l, conn) = dst.open_server();
    assert_eq!(handles(&conn, &w.kit), b);
    assert_eq!(handles(&conn, &w.kb), a);
    let snap = backup::create(&dst.cfg, None).unwrap();
    backup::check_restorable(&snap, &dst.root).unwrap();
}

/// D-552 step 5: a half lost in a restore rebases on its member's current list and stamps strictly
/// above that member's clock (never taking the other half's stamp).
#[test]
fn handle_swap_restore_missing_half_rebases_and_advances_stamp() {
    let _g = held::enable_ident3_for_test();

    // (a) swap where restore kept all removals + first two additions to kb, lost the 3rd addition to kb,
    //     and kb also gained an unrelated handle afterwards: missing half must rebase and beat kb's clock
    //     (not reuse the older removal's stamp).
    let a = ["a1", "a2", "a3"];
    let b = ["b1", "b2", "b3"];
    let make_plan = |w: &World| {
        let mut p: Vec<Value> = a.iter().map(|h| move_handle(h, &w.kit, &w.kb)).collect();
        p.extend(b.iter().map(|h| move_handle(h, &w.kb, &w.kit)));
        p
    };
    let w1 = system("up-rswap-src");
    push(&w1.conn, &w1.s1, set_handles(&w1.s1, 35, &w1.kit, &a), T, false);
    push(&w1.conn, &w1.s1, set_handles(&w1.s1, 36, &w1.kb, &b), T, false);
    let h1 = held_header(&w1, 40, make_plan(&w1), &[]);
    resolve(&w1, 60, &h1, "apply");
    let first = made(&w1.conn);
    let missing_id = derived(&h1, "edits:2:to");
    let removal_op = first.iter().find(|o| o.id == derived(&h1, "edits:2")).unwrap().clone();

    let mut w2 = system("up-rswap-dst");
    push(&w2.conn, &w2.s1, set_handles(&w2.s1, 35, &w2.kit, &a), T, false);
    push(&w2.conn, &w2.s1, set_handles(&w2.s1, 36, &w2.kb, &b), T, false);
    let h2 = held_header(&w2, 40, make_plan(&w2), &[]);
    assert_eq!(h2.id, h1.id);
    reconcile::start(&w2.conn, T + 3).unwrap();
    for o in &first {
        if o.id == missing_id || o.kind == "remap.unpacked" {
            continue;
        }
        let (ack, _) = ingest::accept(&w2.conn, &w2.s1, o.clone(), T + 3, true).unwrap();
        assert!(ack.error.is_none(), "{:?}", ack.error);
    }
    // kb now has ["a1", "a2"]; add an unrelated handle on kb with a later clock than removal_op
    let extra = push(&w2.conn, &w2.s1, set_handles(&w2.s1, 55, &w2.kb, &["a1", "a2", "extra"]), T + 4, false);
    assert!(extra.hlc > removal_op.hlc);
    resolve(&w2, 61, &h2, "apply");
    let repaired = oplog::by_id(&w2.conn, &missing_id).unwrap().unwrap();
    assert!(repaired.hlc > extra.hlc, "stamped above kb's clock, not the removal's: {} vs {}", repaired.hlc, extra.hlc);
    assert_eq!(handles(&w2.conn, &w2.kb), ["a1", "a2", "extra", "a3"]);
    assert_eq!(handles(&w2.conn, &w2.kit), b);
    project::rebuild(&mut w2.conn).unwrap();
    assert_eq!(handles(&w2.conn, &w2.kb), ["a1", "a2", "extra", "a3"]);
    assert_eq!(handles(&w2.conn, &w2.kit), b);
    devices_agree(&w2);
    w2.backup_ok();

    // (b) lost addition half when giver's clock was far ahead of heir's: heir must stamp at `at`, not
    //     giver's high stamp.
    let w3 = system("up-rhalf-src");
    let h3 = held_header(&w3, 40, vec![move_handle("wren", &w3.kit, &w3.kb)], &[]);
    let kit_hi = push(&w3.conn, &w3.s1, set_handles(&w3.s1, 75, &w3.kit, &["wren", "robin"]), T + 10, false);
    resolve(&w3, 80, &h3, "apply");
    let off_op = oplog::by_id(&w3.conn, &derived(&h3, "edits:0")).unwrap().unwrap();
    assert!(off_op.hlc > kit_hi.hlc);

    let mut w4 = system("up-rhalf-dst");
    let h4 = held_header(&w4, 40, vec![move_handle("wren", &w4.kit, &w4.kb)], &[]);
    push(&w4.conn, &w4.s1, set_handles(&w4.s1, 75, &w4.kit, &["wren", "robin"]), T + 10, false);
    reconcile::start(&w4.conn, T + 11).unwrap();
    let (ack, _) = ingest::accept(&w4.conn, &w4.s1, off_op.clone(), T + 11, true).unwrap();
    assert!(ack.error.is_none(), "{:?}", ack.error);
    resolve(&w4, 81, &h4, "apply");
    let on_op = oplog::by_id(&w4.conn, &derived(&h4, "edits:0:to")).unwrap().unwrap();
    let at = Hlc { node: SERVER_NODE, ..h4.hlc };
    assert_eq!(on_op.hlc, at, "heir stamps from its own clock (>= at), not giver's {}", off_op.hlc);
    assert_eq!(handles(&w4.conn, &w4.kb), ["wren"]);
    project::rebuild(&mut w4.conn).unwrap();
    assert_eq!(handles(&w4.conn, &w4.kb), ["wren"]);
    devices_agree(&w4);
    w4.backup_ok();

    // (c) partial swap restore stopped mid-removals: `edits:0`, `edits:1`, `edits:2` survived (advancing
    //     both members' clocks), while `edits:3` (kb still holds `b2`) and all four additions were lost.
    //     Reapplying writes the missing removal and all four additions, rebasing on current lists with
    //     strictly advancing stamps per member.
    let mut w5 = system("up-rswap-partial");
    push(&w5.conn, &w5.s1, set_handles(&w5.s1, 35, &w5.kit, &["a1", "a2"]), T, false);
    push(&w5.conn, &w5.s1, set_handles(&w5.s1, 36, &w5.kb, &["b1", "b2"]), T, false);
    let swap2 = vec![
        move_handle("a1", &w5.kit, &w5.kb),
        move_handle("a2", &w5.kit, &w5.kb),
        move_handle("b1", &w5.kb, &w5.kit),
        move_handle("b2", &w5.kb, &w5.kit),
    ];
    let h5_src = {
        let w_src = system("up-rswap-partial-src");
        push(&w_src.conn, &w_src.s1, set_handles(&w_src.s1, 35, &w_src.kit, &["a1", "a2"]), T, false);
        push(&w_src.conn, &w_src.s1, set_handles(&w_src.s1, 36, &w_src.kb, &["b1", "b2"]), T, false);
        let h = held_header(&w_src, 40, swap2.clone(), &[]);
        resolve(&w_src, 60, &h, "apply");
        (h, made(&w_src.conn))
    };
    let h5 = held_header(&w5, 40, swap2, &[]);
    assert_eq!(h5.id, h5_src.0.id);
    reconcile::start(&w5.conn, T + 5).unwrap();
    let keep: Vec<String> = ["edits:0", "edits:1", "edits:2"].into_iter().map(|n| derived(&h5, n)).collect();
    for o in &h5_src.1 {
        if keep.contains(&o.id) {
            let (ack, _) = ingest::accept(&w5.conn, &w5.s1, o.clone(), T + 5, true).unwrap();
            assert!(ack.error.is_none(), "{:?}", ack.error);
        }
    }
    let kb_before = oplog::by_id(&w5.conn, &derived(&h5, "edits:2")).unwrap().unwrap().hlc;
    let kit_before = oplog::by_id(&w5.conn, &derived(&h5, "edits:1")).unwrap().unwrap().hlc;
    resolve(&w5, 81, &h5, "apply");
    let e3_off = oplog::by_id(&w5.conn, &derived(&h5, "edits:3")).unwrap().unwrap();
    let e0_on = oplog::by_id(&w5.conn, &derived(&h5, "edits:0:to")).unwrap().unwrap();
    let e1_on = oplog::by_id(&w5.conn, &derived(&h5, "edits:1:to")).unwrap().unwrap();
    let e2_on = oplog::by_id(&w5.conn, &derived(&h5, "edits:2:to")).unwrap().unwrap();
    let e3_on = oplog::by_id(&w5.conn, &derived(&h5, "edits:3:to")).unwrap().unwrap();
    assert!(kb_before < e3_off.hlc && e3_off.hlc < e0_on.hlc && e0_on.hlc < e1_on.hlc, "kb stamps strictly advance");
    assert!(kit_before < e2_on.hlc && e2_on.hlc < e3_on.hlc, "kit stamps strictly advance");
    assert_eq!(handles(&w5.conn, &w5.kit), ["b1", "b2"]);
    assert_eq!(handles(&w5.conn, &w5.kb), ["a1", "a2"]);
    project::rebuild(&mut w5.conn).unwrap();
    assert_eq!(handles(&w5.conn, &w5.kit), ["b1", "b2"]);
    assert_eq!(handles(&w5.conn, &w5.kb), ["a1", "a2"]);
    devices_agree(&w5);
    w5.backup_ok();
}

/// D-552: a remap whose handle moves don't depend on each other makes the ops it made before, by id and
/// payload, and by stamp where neither list was edited since. Only their order in the log is another:
/// every removal comes before the first addition.
#[test]
fn ordinary_remap_without_dependent_moves_keeps_ops() {
    let _g = held::enable_ident3_for_test();
    let w = system("up-ordinary");
    let sw = push(&w.conn, &w.s1, switch_op(&w.s1, 35, &w.rin, T), T, false);
    let h = push(&w.conn, &w.s1, header(&w.s1, 40, &w.kit, &[&w.kb], usual(&w), &[&sw.id]), T + 1, false);
    let at = Hlc { node: SERVER_NODE, ..h.hlc };
    let ops = made(&w.conn);
    let summary: Vec<(String, String, Option<String>, Value, Hlc)> =
        ops.iter().map(|o| (o.id.clone(), o.kind.clone(), o.entity_id.clone(), o.payload.clone(), o.hlc)).collect();
    assert_eq!(
        summary,
        vec![
            (derived(&h, "edits:0"), "member.archive".into(), Some(w.kit.clone()), json!({}), at),
            (derived(&h, "edits:1"), "member.set".into(), Some(w.kit.clone()), json!({"handles": []}), at),
            (derived(&h, "edits:1:to"), "member.set".into(), Some(w.kb.clone()), json!({"handles": ["wren"]}), at),
            (derived(&h, "edits:2"), "group.add_member".into(), Some(group()), json!({"member_id": w.kb}), at,),
            (
                derived(&h, "edits:marker"),
                "remap.unpacked".into(),
                None,
                json!({"remap_op_id": h.id, "part": "edits", "outcomes": []}),
                at,
            ),
            (
                derived(&h, "trash:0"),
                "front.change".into(),
                Some(w.acct.clone()),
                json!({"action": "retract", "target_op_id": sw.id}),
                at,
            ),
            (
                derived(&h, "trash:marker"),
                "remap.unpacked".into(),
                None,
                json!({"remap_op_id": h.id, "part": "trash", "outcomes": []}),
                at,
            ),
        ]
    );
    devices_agree(&w);
    w.backup_ok();

    // two disjoint handle moves (no shared members, no recent edits): exact ids, payloads and `at` stamp
    let w = system("up-ordinary-disjoint");
    push(&w.conn, &w.s1, set_handles(&w.s1, 35, &w.rin, &["robin"]), T, false);
    let plan = vec![move_handle("wren", &w.kit, &w.kb), move_handle("robin", &w.rin, &w.kc)];
    let h = push(&w.conn, &w.s1, header(&w.s1, 40, &w.kit, &[&w.kb], plan, &[]), T + 1, false);
    let at = Hlc { node: SERVER_NODE, ..h.hlc };
    let got: Vec<(String, String, Option<String>, Value, Hlc)> =
        made(&w.conn).into_iter().map(|o| (o.id, o.kind, o.entity_id, o.payload, o.hlc)).collect();
    let want = vec![
        (derived(&h, "edits:0"), "member.set".into(), Some(w.kit.clone()), json!({"handles": []}), at),
        (derived(&h, "edits:1"), "member.set".into(), Some(w.rin.clone()), json!({"handles": []}), at),
        (derived(&h, "edits:0:to"), "member.set".into(), Some(w.kb.clone()), json!({"handles": ["wren"]}), at),
        (derived(&h, "edits:1:to"), "member.set".into(), Some(w.kc.clone()), json!({"handles": ["robin"]}), at),
        (
            derived(&h, "edits:marker"),
            "remap.unpacked".into(),
            None,
            json!({"remap_op_id": h.id, "part": "edits", "outcomes": []}),
            at,
        ),
        (
            derived(&h, "trash:marker"),
            "remap.unpacked".into(),
            None,
            json!({"remap_op_id": h.id, "part": "trash", "outcomes": []}),
            at,
        ),
    ];
    assert_eq!(got, want, "in log order");
    devices_agree(&w);
    w.backup_ok();
}

/// The budget for the edits part (SPEC §9, D-548): unpacking 250 edits of an account with 10,000 switches,
/// with four followers who were told every one of them and 100 relations among the members the plan
/// archives: p50 at most 0.5 s. The Apply that causes it folds and projects the whole history besides,
/// plan or no plan; that is printed, as the time the writer is held in all.
///
/// Run with: `cargo test -p chorus-server --profile gate --test identity
/// remap_unpack::unpack_edits_250_10k_switches -- --exact --ignored --nocapture`
#[test]
#[ignore = "release-mode unpack budget (D-548)"]
fn unpack_edits_250_10k_switches() {
    let _g = held::enable_ident3_for_test();
    let mut took = Vec::new();
    for round in 0..7 {
        let w = system(&format!("up-bench-{round}"));
        let conn = &w.conn;
        // as the server's writer has it
        conn.pragma_update(None, "cache_size", -db::WRITER_CACHE_KIB).unwrap();
        let ms: Vec<String> = (0..125).map(|i| uid(1000 + i)).collect();
        let list: Vec<(&str, &str)> = ms.iter().map(|m| (m.as_str(), "M")).collect();
        seed_members(conn, &w.s1, &list, 2000);
        let switches = remap_unpack_trash::long_history(&w, false);
        remap_unpack_trash::audience(&w, 4, &ms, &switches);
        for m in 0..60u64 {
            let own = [format!("handle_{m}")];
            let own: Vec<&str> = own.iter().map(String::as_str).collect();
            push(conn, &w.s1, set_handles(&w.s1, 3000 + m, &ms[m as usize], &own), T, false);
        }
        // 125 archives, 60 handle moves and 65 group additions
        let mut edits: Vec<Value> = ms.iter().map(|m| archive(m)).collect();
        edits.extend((0..60).map(|m| move_handle(&format!("handle_{m}"), &ms[m], &ms[m + 60])));
        edits.extend(ms.iter().take(65).map(|m| add_to(&group(), m)));
        assert_eq!(edits.len(), plan::MAX_EDITS);
        let h = held_header(&w, 200_000, edits, &[]);
        // the unpack alone, as the Apply asks for it, undone again
        let mut ledger = held::load_ledger(conn, &w.acct).unwrap().unwrap();
        ledger.outcomes.remove(&h.id);
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        let start = std::time::Instant::now();
        let ops = remap::plan::after_ledger(conn, &w.acct, &ledger, T + HOUR).unwrap();
        took.push(start.elapsed());
        conn.execute_batch("ROLLBACK").unwrap();
        assert_eq!(ops.len(), 125 + 2 * 60 + 65 + 2);

        let timed = |n: u64, resolution: &str| {
            let start = std::time::Instant::now();
            resolve(&w, n, &h, resolution);
            start.elapsed()
        };
        let first = timed(200_010, "apply");
        assert_eq!(outcomes(conn, &h), Some(json!([])));
        let (_, again) = (timed(200_011, "hold"), timed(200_012, "apply"));
        println!("round {round}: unpack {:?}; Apply with it {first:?}, without {again:?}", took[round]);
    }
    took.sort();
    println!("unpack_edits_250_10k_switches: p50 {:?}, min {:?}, max {:?}", took[3], took[0], took[6]);
    assert!(took[3] <= Duration::from_millis(500), "p50 {:?}", took[3]);
}
