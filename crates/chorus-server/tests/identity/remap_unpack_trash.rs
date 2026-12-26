//! I2a2b step 3 (D-548): the switches a remap's plan moves to Trash, and the one pass that stores what
//! an unpack makes (`ingest::store_unpacked` and `close_unpacked`). The edits part is `remap_unpack`'s.

use std::collections::BTreeSet;

use chorus_core::op::Op;
use chorus_server::{activity, held, ingest, notifier, oplog, remap};
use rusqlite::{Connection, params, types::ValueRef};
use serde_json::{Value, json};

use crate::identity_held::{make_account, mk_op, own_body_ids, published_body_ids, push, resolve_op, switch_op, uid};
use crate::identity_held_effects::{T, World, legacy_switch, place, reverse};
use crate::remap_unpack::{
    HOUR, archive, archived, derived, devices_agree, header, held_header, made, refused, release, remap_id, resolve,
    superseded, system, usual, whole,
};

/// The outcomes of the header's Trash record; `None` while the part is open.
fn trash_outcomes(conn: &Connection, h: &Op) -> Option<Value> {
    let o = oplog::by_id(conn, &derived(h, "trash:marker")).unwrap()?;
    assert_eq!((o.kind.as_str(), &o.payload["part"]), ("remap.unpacked", &json!("trash")));
    Some(o.payload["outcomes"].clone())
}

/// The corrections the server wrote: `(kind, entity, payload)`.
fn retracts(conn: &Connection) -> Vec<(String, Option<String>, Value)> {
    let ops = made(conn).into_iter().filter(|o| o.kind.starts_with("front."));
    ops.map(|o| (o.kind, o.entity_id, o.payload)).collect()
}

/// Every row of `sql`, as text.
pub(crate) fn rows(conn: &Connection, sql: &str) -> Vec<String> {
    let mut st = conn.prepare(sql).unwrap();
    let n = st.column_count();
    let rows = st.query_map([], |r| {
        let cell = |i| match r.get_ref_unwrap(i) {
            ValueRef::Null => "-".to_string(),
            ValueRef::Integer(i) => i.to_string(),
            ValueRef::Real(x) => x.to_string(),
            ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
            ValueRef::Blob(b) => format!("{b:?}"),
        };
        Ok((0..n).map(cell).collect::<Vec<_>>().join(" | "))
    });
    rows.unwrap().collect::<Result<_, _>>().unwrap()
}

/// A row of JSON without the numbers drawn at random for its delays.
fn without_draws(row: &str) -> String {
    let mut parts = row.split("\"draws\":{");
    let first = parts.next().unwrap_or_default().to_string();
    parts.fold(first, |out, part| out + part.split_once('}').unwrap().1)
}

/// Everything derived from the log that an unpack can change, but for what is drawn at random (ids and
/// delays; every delay here is fixed) and `front_daily`, which counts up to the wall clock.
fn projected(w: &World) -> Vec<(&'static str, Vec<String>)> {
    let c = &w.conn;
    let mut out = Vec::new();
    for (table, sql) in [
        ("op", "SELECT id, kind, hlc, payload, seq FROM op ORDER BY seq"),
        ("member", "SELECT id, archived_at, handles, clocks FROM member ORDER BY id"),
        ("group", "SELECT * FROM group_membership ORDER BY group_id, member_id"),
        ("switch", "SELECT * FROM switch ORDER BY id"),
        ("front_interval", "SELECT * FROM front_interval ORDER BY id"),
        ("front_review", "SELECT * FROM front_review ORDER BY id"),
        ("front_system_cache", "SELECT * FROM front_system_cache"),
        ("named_front", "SELECT * FROM named_front ORDER BY id"),
        ("front_publication_cache", "SELECT * FROM front_publication_cache"),
        ("front_held", "SELECT * FROM front_held ORDER BY item_id"),
        ("identity_ledger_checkpoint", "SELECT * FROM identity_ledger_checkpoint"),
        ("identity_ledger_win", "SELECT * FROM identity_ledger_win ORDER BY op_id"),
        ("follower_front_view", "SELECT * FROM follower_front_view ORDER BY front_id"),
        ("follower_front_log", "SELECT * FROM follower_front_log ORDER BY rowid"),
        ("space_front_view", "SELECT entries, revealed_at, pending FROM space_front_view ORDER BY space_id"),
        (
            "relation_release",
            "SELECT audience_id, due_at, released, json_remove(staged, '$.proof', '$.seq')
               FROM identity_release_viewer ORDER BY audience_id",
        ),
        // what each reveal that was undone or replaced became (`before` is for its undo, so one that is undone has no
        // more use for it, and op by op it still takes over what an earlier one gives back)
        (
            "told",
            "SELECT json_extract(payload, '$.cause'), json_extract(payload, '$.undone'),
                    iif(json_extract(payload, '$.undone'), '-', coalesce(json_extract(payload, '$.before'), '[]')),
                    delivered_at, cancelled_at IS NULL, source_op_id
               FROM notification WHERE json_extract(payload, '$.cause') IS NOT NULL ORDER BY created_at, rowid",
        ),
    ] {
        out.push((table, rows(c, sql).iter().map(|r| without_draws(r)).collect()));
    }
    out.push(("waiting", waiting(w).into_iter().map(|(row, _)| row).collect()));
    out
}

/// What waits to be shown to bob and to the space, and when it is due. Undoing one by one leaves traces of the steps in between that he
/// never sees: their names, and a silent reveal of what he is shown already. Those are left out.
fn waiting(w: &World) -> Vec<(String, i64)> {
    let mut st = w
        .conn
        .prepare(
            "SELECT json_remove(payload, '$.draws', '$.base', '$.names'), created_at, due_at FROM notification
              WHERE delivered_at IS NULL AND cancelled_at IS NULL ORDER BY 1, 2",
        )
        .unwrap();
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))).unwrap();
    let who = |entries: &Value| -> Vec<(Value, Value)> {
        entries.as_array().into_iter().flatten().map(|e| (e["subject_id"].clone(), e["level"].clone())).collect()
    };
    let mut out = Vec::new();
    for row in rows {
        let (text, made, due) = row.unwrap();
        let mut q: Value = serde_json::from_str(&text).unwrap();
        for carried in q["carries"].as_array_mut().into_iter().flatten() {
            carried.as_object_mut().unwrap().remove("draws");
        }
        let shown = serde_json::from_str(&w.shown(q["front_id"].as_str().unwrap())).unwrap_or_default();
        if q.get("cause").is_none() {
            if who(&q["view"]) == who(&shown) {
                continue;
            }
            q["before"] = json!([]); // what undoing it gives back: it has no op to undo
        }
        if q.get("before").is_none() {
            q["before"] = json!([]);
        }
        out.push((format!("{q} | {made}"), due));
    }
    let mut st = w.conn.prepare("SELECT pending, due_at FROM space_front_view WHERE pending IS NOT NULL").unwrap();
    let space = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?))).unwrap();
    out.extend(space.map(Result::unwrap));
    out
}

/// What bob and the space are shown, his notifications included, once everything due has gone out.
fn observed(w: &World, at: i64) -> Vec<(&'static str, String)> {
    let without_ids = |mut v: Value| {
        for item in v["items"].as_array_mut().into_iter().flatten() {
            item.as_object_mut().map(|o| o.remove("id"));
        }
        v.to_string()
    };
    vec![
        ("view", notifier::follower_view_at(&w.conn, &w.bob, &w.acct, at).unwrap().unwrap_or_default().to_string()),
        ("body", w.shown("")),
        ("work", w.shown(&work())),
        ("notifications", without_ids(notifier::list(&w.conn, &w.bob, 100).unwrap())),
        ("space", w.space_view()),
        ("relations", relations(w)),
    ]
}

/// The relations bob is shown on Kit's and Kb's profiles.
fn relations(w: &World) -> String {
    let of = |member: &String| {
        let seen = chorus_server::identity_release::visible_relations(&w.conn, &w.bob, &w.acct, member).unwrap();
        seen.len()
    };
    format!("Kit {}, Kb {}", of(&w.kit), of(&w.kb))
}

/// [`observed`] without the times at which each thing was revealed.
fn timeless(seen: &[(&'static str, String)]) -> Vec<(&'static str, Vec<String>)> {
    let texts = |list: &str| {
        let v: Value = serde_json::from_str(list).unwrap();
        let mut texts: Vec<_> = v["items"].as_array().unwrap().iter().map(|i| i["text"].to_string()).collect();
        texts.sort();
        texts
    };
    let seen = seen.iter().filter(|(what, _)| *what != "view");
    seen.map(|(what, v)| (*what, if *what == "notifications" { texts(v) } else { vec![v.clone()] })).collect()
}

/// A second front, which bob is granted.
fn work() -> String {
    uid(5)
}

/// [`system`] with the second front, a relation of Kit's and one of Kb's that bob may see, and `delay_s` before bob is
/// shown a switch.
pub(crate) fn shared(tag: &str, delay_s: i64) -> World {
    let w = system(tag);
    let set = "UPDATE follow SET ceiling = json_set(ceiling, '$.fronts', json(?1), '$.delay', json(?2))";
    let delay = json!({"min_s": delay_s, "max_s": delay_s});
    w.conn.execute(set, params![json!([work()]).to_string(), delay.to_string()]).unwrap();
    let define = json!({"name": "Work", "notification_layers": ["front", "cocon"]});
    push(&w.conn, &w.s1, w.define(33, &work(), define), T, false);
    push(&w.conn, &w.s1, mk_op(&w.s1, 34, "reltype.set", 1, Some(&uid(60)), 0, json!({"name": "partner"})), T, false);
    for (n, member) in [&w.kit, &w.kb, &w.rin].into_iter().enumerate() {
        let open = json!({"visibility": {"mode": "followers"}});
        push(&w.conn, &w.s1, mk_op(&w.s1, 960 + n as u64, "member.set", 1, Some(member), 0, open), T, false);
    }
    for (n, from) in [(61, &w.kit), (62, &w.kb)] {
        let relation = json!({"from_member_id": from, "to_kind": "member", "to_id": w.rin, "type_id": uid(60),
                              "note": "n", "visibility": {"mode": "followers"}});
        push(&w.conn, &w.s1, mk_op(&w.s1, n, "relationship.set", 1, Some(&uid(n)), 0, relation), T, false);
    }
    assert!(!rows(&w.conn, "SELECT 1 FROM identity_release_viewer WHERE staged IS NOT NULL").is_empty());
    w
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, n: u64) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % n
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fronts {
    Legacy,
    Named,
    Both,
}

/// One change of a front, an hour after the last: mostly a switch, on Body or on Work.
fn change(w: &World, n: u64, at: i64, fronts: Fronts, d: &mut Dice) -> Op {
    let who = [&w.kit, &w.kb, &w.kc, &w.rin][d.roll(4) as usize];
    let legacy = fronts == Fronts::Legacy || (fronts == Fronts::Both && d.roll(2) == 0);
    let action = ["switch", "switch", "switch", "add", "remove"][d.roll(5) as usize];
    let quiet = d.roll(5) == 0;
    let mut o = if legacy {
        let entry = json!({"subject_type": "member", "subject_id": who, "level": "front"});
        let payload = match action {
            "switch" => json!({"entries": [entry]}),
            "add" => json!({"entry": entry}),
            _ => json!({"subject_type": "member", "subject_id": who}),
        };
        let mut o = mk_op(&w.s1, n, &format!("front.{action}"), 1, Some(&w.acct), 0, payload);
        o.device_at = at;
        o
    } else {
        let entry = json!({"subject_type": "member", "subject_id": who, "layer_id": "front"});
        let mut payload = match action {
            "switch" => json!({"entries": [entry]}),
            "add" => json!({"entry": entry}),
            _ => json!({"subject_type": "member", "subject_id": who}),
        };
        payload["action"] = json!(action);
        payload["effective_at"] = json!(at);
        let front = if d.roll(3) == 0 { work() } else { w.acct.clone() };
        mk_op(&w.s1, n, "front.change", 1, Some(&front), 0, payload)
    };
    if quiet {
        o.payload["notify"] = json!("silent");
    }
    o
}

/// A history of `steps` changes, shown to bob and the space now and then, in which Alice now and then
/// changes whom bob may see; then a remap that moves some of them to Trash, the oldest first (as a device
/// writes them by hand). The same `seed` makes the same world; `never` are changes that it leaves out. From
/// [`SEQUENCE`] on, bob is told of one switch after another, not only of the latest.
fn history(tag: &str, seed: u64, fronts: Fronts, steps: u64, never: &[String]) -> (World, Op, i64) {
    let mut d = Dice(seed);
    let delay = [0, 5_400, 7_200][d.roll(3) as usize];
    let w = shared(tag, delay);
    if seed >= SEQUENCE {
        w.conn.execute("UPDATE follow SET ceiling = json_set(ceiling, '$.stacking', 'sequence')", []).unwrap();
    }
    let mut ops = Vec::new();
    let mut now = T;
    for i in 0..steps {
        now += HOUR;
        if d.roll(4) == 0 {
            // bob may see this one no more, or again
            let who = [&w.kit, &w.kb, &w.kc, &w.rin][d.roll(4) as usize];
            announce(&w, 130 + i, who, ["nobody", "everyone"][d.roll(2) as usize], now - HOUR / 4);
        }
        let o = change(&w, 100 + i, now, fronts, &mut d);
        ops.push(o.id.clone());
        if !never.contains(&o.id) {
            push(&w.conn, &w.s1, o, now, false);
        }
        if d.roll(2) == 0 {
            w.deliver(now + HOUR / 2);
        }
    }
    let share = 1 + d.roll(3);
    let mut trash: Vec<&str> = ops.iter().filter(|_| d.roll(4) < share).map(String::as_str).collect();
    if trash.is_empty() || d.roll(3) == 0 {
        trash.retain(|t| *t != ops[ops.len() - 1]);
        trash.push(&ops[ops.len() - 1]); // whoever is in front now, in most cases
    }
    let edits = if d.roll(2) == 0 { usual(&w) } else { Vec::new() };
    let h = header(&w.s1, 200, &w.kit, &[&w.kb], edits, &trash);
    (w, h, now + 60_000)
}

const SEQUENCE: u64 = 12;

/// Runs `f` with every unpacked op stored as a pushed op is, all its hooks included.
fn op_by_op<R>(f: impl FnOnce() -> R) -> R {
    struct Off;
    impl Drop for Off {
        fn drop(&mut self) {
            ingest::unpack_op_by_op_for_test(false);
        }
    }
    let _off = Off;
    ingest::unpack_op_by_op_for_test(true);
    f()
}

/// The members in a stored or planned view, by front.
fn members(front: &str, entries: &str) -> Vec<(String, String)> {
    let v: Value = serde_json::from_str(entries).unwrap_or_default();
    let ids = v.as_array().into_iter().flatten().filter_map(|e| e["subject_id"].as_str());
    ids.map(|id| (front.to_string(), id.to_string())).collect()
}

/// Whom bob is shown, by front.
fn shown_to_bob(w: &World) -> BTreeSet<(String, String)> {
    ["".to_string(), work()].iter().flat_map(|f| members(f, &w.shown(f))).collect()
}

/// One world of the differential test, unpacked.
struct Unpacked {
    projected: Vec<(&'static str, Vec<String>)>,
    /// every time a reveal had before the unpack, and what waits after it
    times: Vec<String>,
    waits: Vec<(String, i64)>,
    /// what bob and the space see soon, and a day later
    soon: Vec<(&'static str, String)>,
    later: Vec<(&'static str, String)>,
    trash: Vec<String>,
    /// whom bob was shown at the start, and a day later
    start: BTreeSet<(String, String)>,
    shown: BTreeSet<(String, String)>,
    log: String,
}

/// The worker runs all the time: what it has to plan again gets its turn too.
fn a_day_passes(w: &World, now: i64) {
    for hours in [6, 12, 18, 24] {
        w.deliver(now + hours * HOUR);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum How {
    Together,
    /// the plan names the last switch first
    TogetherReversed,
    Singly,
}

fn unpack(seed: u64, fronts: Fronts, steps: u64, how: How) -> Unpacked {
    let (w, mut h, now) = history(&format!("tr-{fronts:?}-{seed}-{how:?}"), seed, fronts, steps, &[]);
    if how == How::TogetherReversed {
        h.payload["plan"]["trash"].as_array_mut().unwrap().reverse();
    }
    let start = shown_to_bob(&w);
    let times = "SELECT due_at FROM notification UNION SELECT due_at FROM space_front_view";
    let times = rows(&w.conn, times);
    let accept = || push(&w.conn, &w.s1, h.clone(), now, false);
    let h = if how == How::Singly { op_by_op(accept) } else { accept() };
    assert_eq!(trash_outcomes(&w.conn, &h), Some(json!([])));
    let (projected, waits) = (projected(&w), waiting(&w));
    w.deliver(now + 1000);
    let soon = observed(&w, now + 1000);
    a_day_passes(&w, now);
    Unpacked {
        projected,
        times,
        waits,
        soon,
        later: observed(&w, now + 24 * HOUR),
        trash: serde_json::from_value(h.payload["plan"]["trash"].clone()).unwrap(),
        start,
        shown: shown_to_bob(&w),
        log: rows(&w.conn, "SELECT payload FROM op ORDER BY seq").join("\n"),
    }
}

/// Whom bob is shown a day later if the switches that go to Trash had never been made.
fn without_the_switches(seed: u64, fronts: Fronts, steps: u64, trash: &[String]) -> BTreeSet<(String, String)> {
    let (w, mut h, now) = history(&format!("tr-{fronts:?}-{seed}-without"), seed, fronts, steps, trash);
    h.payload["plan"]["trash"] = json!([]);
    push(&w.conn, &w.s1, h, now, false);
    a_day_passes(&w, now);
    shown_to_bob(&w)
}

/// The one pass that closes a part gives the answer of storing its ops one by one, the oldest switch
/// first, each with its own fold and hooks: the same rows for the fronts, the ledger, relations, what
/// waits for followers and what they were told, and the same for bob and the space to see, then and a
/// day later. The order in which the plan names the switches changes nothing.
///
/// One by one, a step in between can take somebody away for good who is in front again once all is done.
/// The one pass has no such steps, so it may show bob more. Either way he is shown nobody whom he was not
/// shown before and would not have been had the switches never been made, which is what an undo is for
/// (NOTIFICATIONS §3). That holds because these histories have no layer change between two switches, and
/// everything is undone in one push; otherwise somebody the rules of that moment allow may come in (D-548).
#[test]
fn unpack_one_pass_equals_n_passes() {
    let _g = held::enable_ident3_for_test();
    let (mut worlds, mut stayed) = (0, 0);
    for fronts in [Fronts::Legacy, Fronts::Named, Fronts::Both] {
        for seed in 0..SEQUENCE + 8 {
            let [one, reversed, many] =
                [How::Together, How::TogetherReversed, How::Singly].map(|how| unpack(seed, fronts, 8, how));
            let at = format!("{fronts:?} {seed}");
            worlds += 1;
            let but_the_log = |u: &Unpacked| {
                let log = ["op", "front_review", "front_system_cache", "front_publication_cache"];
                u.projected.iter().filter(|(table, _)| !log.contains(table)).cloned().collect::<Vec<_>>()
            };
            for ((table, a), (_, b)) in but_the_log(&one).into_iter().zip(but_the_log(&reversed)) {
                assert_eq!(a, b, "{at}: {table}: the plan's order matters (left: oldest first)\n{}", one.log);
            }
            assert_eq!(one.later, reversed.later, "{at}: the plan's order matters (left: oldest first)\n{}", one.log);

            let allowed: BTreeSet<_> =
                one.start.union(&without_the_switches(seed, fronts, 8, &one.trash)).cloned().collect();
            assert!(allowed.is_superset(&one.shown), "{at}: shown {:?}, not {allowed:?}\n{}", one.shown, one.log);
            let more: Vec<_> = one.shown.difference(&many.shown).collect();
            if !more.is_empty() {
                stayed += 1;
                assert!(one.shown.is_superset(&many.shown), "{at}\n{}", one.log);
            }
            for ((table, a), (_, b)) in one.projected.iter().zip(&many.projected) {
                if !more.is_empty() && ["waiting", "told"].contains(table) {
                    continue;
                }
                let diff =
                    |x: &[String], y: &[String]| x.iter().filter(|r| !y.contains(r)).cloned().collect::<Vec<_>>();
                let (here, there) = (diff(a, b), diff(b, a));
                assert!(a == b, "{at}: {table}\none pass: {here:#?}\nop by op: {there:#?}\n{}", one.log);
            }
            if !more.is_empty() {
                continue;
            }
            // a reveal that only a step in between would have changed keeps the time it was given
            for ((row, due), (_, later)) in one.waits.iter().zip(&many.waits) {
                let kept = due < later && one.times.contains(&due.to_string());
                assert!(due == later || kept, "{at}: due {due}, op by op {later}: {row}\n{}", one.log);
            }
            if one.waits == many.waits {
                assert_eq!(one.soon, many.soon, "{at}: at once (left: one pass)\n{}", one.log);
                assert_eq!(one.later, many.later, "{at}: a day later (left: one pass)\n{}", one.log);
            } else {
                let (a, b) = (timeless(&one.later), timeless(&many.later));
                assert_eq!(a, b, "{at}: a day later, but for when (left: one pass)\n{}", one.log);
            }
        }
    }
    println!("{stayed} of {worlds} worlds kept somebody");
    assert!(stayed * 8 <= worlds, "{stayed} of {worlds}");
}

/// A switch on a named front is taken back there; one from before named fronts by the older kind, as a
/// device would.
#[test]
fn trash_retract_kind_follows_target() {
    let _g = held::enable_ident3_for_test();
    let w = shared("tr-kind", 0);
    let mut on_work = switch_op(&w.s1, 41, &w.rin, T + 2);
    on_work.entity_id = Some(work());
    let (old, body) = (legacy_switch(&w.s1, 40, &w.kc, T + 1), switch_op(&w.s1, 42, &w.kit, T + 3));
    let ids = [&old, &on_work, &body].map(|o| o.id.clone());
    for o in [old, on_work, body] {
        push(&w.conn, &w.s1, o, T + 4, false);
    }
    let targets: Vec<&str> = ids.iter().map(String::as_str).collect();
    let h = push(&w.conn, &w.s1, header(&w.s1, 50, &w.kit, &[&w.kb], vec![], &targets), T + HOUR, false);
    assert_eq!(trash_outcomes(&w.conn, &h), Some(json!([])));
    let by = derived(&h, "trash:0");
    let retract = |id: &str| json!({"action": "retract", "target_op_id": id});
    let want = [
        ("front.retract".to_string(), Some(by), json!({"target_op_id": ids[0]})),
        ("front.change".to_string(), Some(work()), retract(&ids[1])),
        ("front.change".to_string(), Some(w.acct.clone()), retract(&ids[2])),
    ];
    assert_eq!(retracts(&w.conn), want);
    let made: Vec<String> = made(&w.conn).into_iter().map(|o| o.id).collect();
    assert_eq!(
        made,
        ["edits:marker", "trash:0", "trash:1", "trash:2", "trash:marker"].map(|n| derived(&h, n)),
        "the edits first, and the record last: its fold sees them all"
    );
    assert!(own_body_ids(&w.conn, &w.acct).is_empty());
    w.backup_ok();
}

/// What is no switch of the account answers with one code, whatever it is instead: another account's
/// switch as one that does not exist. The rest is moved.
#[test]
fn trash_target_gone_refused_gone() {
    let _g = held::enable_ident3_for_test();
    let w = shared("tr-gone", 0);
    let (carol, _) = make_account(&w.conn, &uid(82), "carol");
    let robin = uid(80);
    push(&w.conn, &carol, mk_op(&carol, 83, "member.create", 1, Some(&robin), 0, json!({"name": "R"})), T, false);
    let theirs = push(&w.conn, &carol, switch_op(&carol, 84, &robin, T), T, false);
    let first = push(&w.conn, &w.s1, switch_op(&w.s1, 40, &w.rin, T), T, false);
    let undone = json!({"action": "retract", "target_op_id": first.id});
    let undo = push(&w.conn, &w.s1, mk_op(&w.s1, 41, "front.change", 1, Some(&w.acct), 0, undone), T, false);
    let sw = push(&w.conn, &w.s1, switch_op(&w.s1, 42, &w.kit, T + 2), T + 2, false);
    let targets = [uid(99), theirs.id, undo.id, uid(34), sw.id];
    let targets: Vec<&str> = targets.iter().map(String::as_str).collect();
    let h = push(&w.conn, &w.s1, header(&w.s1, 50, &w.kit, &[&w.kb], vec![], &targets), T + HOUR, false);
    assert_eq!(trash_outcomes(&w.conn, &h), Some(json!([refused("gone", &[0, 1, 2, 3])])));
    assert_eq!(retracts(&w.conn).len(), 1, "nothing is written about the others");
    assert_eq!(own_body_ids(&w.conn, &carol.account_id), [robin], "carol's front is her own");
    assert!(own_body_ids(&w.conn, &w.acct).is_empty());
}

/// Taken out of Trash after the remap was confirmed: the person's later choice stands. One they moved
/// to Trash before is moved again, which changes nothing.
#[test]
fn trash_leaves_a_switch_restored_since() {
    let _g = held::enable_ident3_for_test();
    for legacy in [false, true] {
        let w = shared(&format!("tr-restored-{legacy}"), 0);
        let correct = |n: u64, what: &str, target: &str| {
            if legacy {
                mk_op(&w.s1, n, &format!("front.{what}"), 1, Some(&uid(n)), 0, json!({"target_op_id": target}))
            } else {
                let p = json!({"action": what, "target_op_id": target});
                mk_op(&w.s1, n, "front.change", 1, Some(&w.acct), 0, p)
            }
        };
        let sw = |n: u64, m: &str| {
            let o =
                if legacy { legacy_switch(&w.s1, n, m, T + n as i64) } else { switch_op(&w.s1, n, m, T + n as i64) };
            push(&w.conn, &w.s1, o, T + n as i64, false).id
        };
        let (a, b) = (sw(36, &w.rin), sw(37, &w.kc));
        let h = held_header(&w, 40, vec![], &[&a, &b]);
        for (n, what) in [(50, "retract"), (51, "unretract")] {
            push(&w.conn, &w.s1, correct(n, what, &b), T + HOUR, false);
        }
        resolve(&w, 60, &h, "apply");
        assert_eq!(trash_outcomes(&w.conn, &h), Some(json!([superseded(&[1])])), "legacy={legacy}");
        let targets: Vec<Value> = retracts(&w.conn).into_iter().map(|(.., p)| p["target_op_id"].clone()).collect();
        assert_eq!(targets, [json!(a)], "legacy={legacy}");
    }
}

/// The person corrected a switch while the remap waited: their later word stands, as with an edit. One
/// corrected before the remap was confirmed is moved, correction and all.
#[test]
fn trash_leaves_a_switch_corrected_since() {
    let _g = held::enable_ident3_for_test();
    for legacy in [false, true] {
        let w = shared(&format!("tr-amended-{legacy}"), 0);
        let sw = |n: u64, m: &str| {
            let o =
                if legacy { legacy_switch(&w.s1, n, m, T + n as i64) } else { switch_op(&w.s1, n, m, T + n as i64) };
            push(&w.conn, &w.s1, o, T + n as i64, false).id
        };
        let amend = |n: u64, target: &str| {
            let o = if legacy {
                let entry = json!({"subject_type": "member", "subject_id": w.kb, "level": "front"});
                mk_op(&w.s1, n, "front.amend", 1, Some(&uid(n)), 0, json!({"target_op_id": target, "entries": [entry]}))
            } else {
                let entry = json!({"subject_type": "member", "subject_id": w.kb, "layer_id": "front"});
                let p = json!({"action": "amend", "target_op_id": target, "entries": [entry]});
                mk_op(&w.s1, n, "front.change", 1, Some(&w.acct), 0, p)
            };
            push(&w.conn, &w.s1, o, T + HOUR, false);
        };
        let (a, b) = (sw(35, &w.rin), sw(36, &w.kc));
        amend(38, &a);
        let h = held_header(&w, 40, vec![], &[&a, &b]);
        amend(50, &b);
        resolve(&w, 60, &h, "apply");
        assert_eq!(trash_outcomes(&w.conn, &h), Some(json!([superseded(&[1])])), "legacy={legacy}");
        let targets: Vec<Value> = retracts(&w.conn).into_iter().map(|(.., p)| p["target_op_id"].clone()).collect();
        assert_eq!(targets, [json!(a)], "legacy={legacy}");
        w.backup_ok();
    }
}

/// The moves to Trash are the remap's own: they are made when it folds and participates, once, and never
/// by "discard, but keep the other edits".
#[test]
fn trash_only_on_fold_never_on_release() {
    let _g = held::enable_ident3_for_test();
    let w = shared("tr-fold", 0);
    let sw = push(&w.conn, &w.s1, switch_op(&w.s1, 36, &w.rin, T), T, false);
    let h = held_header(&w, 40, usual(&w), &[&sw.id]);
    push(&w.conn, &w.s1, release(&w, 80, &h), T + HOUR, false);
    assert!(archived(&w.conn, &w.kit), "precondition: the edits are made");
    assert_eq!((retracts(&w.conn), trash_outcomes(&w.conn, &h)), (vec![], None), "a release");
    push(&w.conn, &w.s1, resolve_op(&w.s1, 81, &whole(&h), "hold"), T + HOUR, false);
    push(&w.conn, &w.s1, reverse(&w.s1, 82, &remap_id(), true), T + HOUR, false);
    resolve(&w, 83, &h, "apply");
    assert_eq!((retracts(&w.conn), trash_outcomes(&w.conn, &h)), (vec![], None), "applied, but reversed");
    push(&w.conn, &w.s1, reverse(&w.s1, 84, &remap_id(), false), T + HOUR, false);
    assert_eq!((retracts(&w.conn).len(), trash_outcomes(&w.conn, &h)), (1, Some(json!([]))), "it folds");
    let first = made(&w.conn);
    for (n, r) in [(85, "discard"), (86, "apply"), (87, "hold"), (88, "apply")] {
        resolve(&w, n, &h, r);
    }
    assert_eq!(made(&w.conn), first, "once");
    devices_agree(&w);
    w.backup_ok();
}

/// The server came back from a backup made before the unpack, and a device sent back some of what it had
/// of the moves to Trash. Nothing is moved by that; when the person applies the remap again only what is
/// missing is written, as it was, and the switches are in Trash for everybody.
#[test]
fn a_partial_restore_writes_only_the_missing_moves_to_trash() {
    let _g = held::enable_ident3_for_test();
    // one switch before Kit's, which is the one `held_header` makes (40)
    let trash = [uid(36), uid(40)];
    let start = |tag: &str| {
        let w = shared(tag, 0);
        push(&w.conn, &w.s1, switch_op(&w.s1, 36, &w.rin, T), T, false);
        let h = held_header(&w, 40, vec![archive(&w.kc)], &[&trash[0], &trash[1]]);
        w.deliver(T + HOUR / 2);
        assert_eq!(members("", &w.shown("")), [(String::new(), w.kit.clone())], "precondition: bob is shown Kit");
        (w, h)
    };
    let (w, h) = start("tr-restore-first");
    resolve(&w, 60, &h, "apply");
    let first = made(&w.conn);
    let ids: Vec<String> = first.iter().map(|o| o.id.clone()).collect();
    assert_eq!(ids, ["edits:0", "edits:marker", "trash:0", "trash:1", "trash:marker"].map(|n| derived(&h, n)));
    // what the order of the log gives a copy: everything else about it must be the same
    let same = |o: &Op| Op { seq: None, seen_seq: 0, received_at: None, ..o.clone() };
    for kept in [vec![], vec![2], vec![3], vec![2, 3], vec![0, 1], vec![0, 1, 3], vec![0, 1, 2, 3], vec![4]] {
        let at = format!("{kept:?}");
        let (w, again) = start(&format!("tr-restore-{}", kept.iter().map(|i| i.to_string()).collect::<String>()));
        assert_eq!(again.id, h.id);
        chorus_server::reconcile::start(&w.conn, T + 3).unwrap();
        for i in &kept {
            let (ack, accepted) = ingest::accept(&w.conn, &w.s1, first[*i].clone(), T + 3, true).unwrap();
            assert!(ack.error.is_none() && accepted.unwrap().derived.is_empty(), "{at}: {:?}", ack.error);
        }
        assert_eq!(made(&w.conn).len(), kept.len(), "{at}: a restore unpacks nothing");
        resolve(&w, 90, &h, "apply");
        let closed = kept.contains(&4); // the record says the part is done
        let mut now: Vec<Op> = made(&w.conn).iter().map(same).collect();
        let mut want: Vec<Op> = first.iter().map(same).collect();
        if closed {
            want.retain(|o| !o.kind.starts_with("front."));
        }
        now.sort_by(|a, b| a.id.cmp(&b.id));
        want.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(now, want, "{at}");
        if !closed {
            assert_eq!(own_body_ids(&w.conn, &w.acct), Vec::<String>::new(), "{at}: nobody is left in front");
            w.deliver(T + 24 * HOUR);
            assert_eq!(members("", &w.shown("")), [], "{at}");
            assert!(!w.space_view().contains(&w.kit), "{at}: {}", w.space_view());
            devices_agree(&w);
        }
        w.backup_ok();
    }
}

/// The switch to move is held itself: it names Kit, who became two members, and waits to be placed. It
/// goes to Trash as by hand: nobody is shown it, and what waits, what is in front and what bob and the
/// space see are the same as if it had been undone by hand; also when the person places it all the same,
/// which is a later choice of theirs and stands.
#[test]
fn a_held_switch_goes_to_trash_as_by_hand() {
    let _g = held::enable_ident3_for_test();
    let run = |by_hand: bool| {
        let w = shared(&format!("tr-target-held-{by_hand}"), 0);
        push(&w.conn, &w.s1, switch_op(&w.s1, 36, &w.rin, T), T, false);
        let split = crate::identity_held::split_op(&w.s1, 37, &uid(51), &w.kit, &w.kb, &w.kc, 0);
        push(&w.conn, &w.s1, split, T + 1, false);
        let sw = push(&w.conn, &w.s1, switch_op(&w.s1, 38, &w.kit, T + 2), T + 2, false);
        let held = || rows(&w.conn, "SELECT item_id, reason, resolution FROM front_held ORDER BY item_id");
        assert_eq!(held().len(), 1, "precondition: the switch waits to be placed: {:?}", held());
        w.deliver(T + HOUR);
        let seen = || {
            let shown = shown_to_bob(&w);
            let (own, published) = (own_body_ids(&w.conn, &w.acct), published_body_ids(&w.conn, &w.acct));
            (shown, own, published, w.space_view(), held())
        };
        let mut out = vec![seen()];
        if by_hand {
            let retract = json!({"action": "retract", "target_op_id": sw.id});
            push(&w.conn, &w.s1, mk_op(&w.s1, 50, "front.change", 1, Some(&w.acct), 0, retract), T + HOUR, false);
        } else {
            let h = header(&w.s1, 50, &w.rin, &[&w.kc], vec![], &[&sw.id]);
            let h = push(&w.conn, &w.s1, h, T + HOUR, false);
            assert_eq!(trash_outcomes(&w.conn, &h), Some(json!([])));
        }
        w.deliver(T + 2 * HOUR);
        out.push(seen());
        let item = chorus_core::identity::held::item_id(&sw.id, &chorus_core::identity::held::Part::Lineage);
        place(&w, 70, &item, &w.kb, T + 3 * HOUR);
        w.deliver(T + 9 * HOUR);
        out.push(seen());
        w.backup_ok();
        (out, w.rin.clone(), w.kb.clone())
    };
    let ((plan, rin, kb), (hand, ..)) = (run(false), run(true));
    assert_eq!(plan, hand);
    for ((shown, own, published, ..), who) in plan.iter().zip([&rin, &rin, &kb]) {
        assert_eq!((&own[..], &published[..]), (std::slice::from_ref(who), std::slice::from_ref(who)));
        assert_eq!(*shown, [(String::new(), who.clone())].into());
    }
}

/// Rin is in front and shown to bob; then Alice lets in a switch that was held: as it was (a restore had
/// brought it back, on hold; the decision came first, so that the switch never counted in between), or placed
/// as Kb. Returns the op that folds for it, and whom it puts in front.
fn let_in(w: &World, placed: bool, at: i64) -> (String, String) {
    use chorus_core::identity::held::{Part, item_id};
    push(&w.conn, &w.s1, switch_op(&w.s1, 36, &w.rin, T), T, false);
    w.deliver(T + HOUR);
    let rin = [(String::new(), w.rin.clone())];
    assert_eq!(members("", &w.shown("")), rin, "precondition: bob is shown Rin");
    let (n, who) = if placed {
        let split = crate::identity_held::split_op(&w.s1, 37, &uid(51), &w.kit, &w.kb, &w.kc, 0);
        push(&w.conn, &w.s1, split, T + HOUR, false);
        let sw = push(&w.conn, &w.s1, switch_op(&w.s1, 38, &w.kit, T + 1), T + HOUR, false);
        place(w, 70, &item_id(&sw.id, &Part::Lineage), &w.kb, at);
        (70, &w.kb)
    } else {
        let sw = switch_op(&w.s2, 38, &w.kit, T + 1);
        let item = item_id(&sw.id, &Part::Restored);
        push(&w.conn, &w.s2, resolve_op(&w.s2, 39, &item, "hold"), T + HOUR, true);
        let sw = push(&w.conn, &w.s2, sw, T + HOUR, true);
        let ledger = held::load_ledger(&w.conn, &w.acct).unwrap().unwrap();
        assert!(ledger.mask.out.contains(&sw.id), "precondition: it waits");
        push(&w.conn, &w.s1, resolve_op(&w.s1, 70, &item, "apply"), at, false);
        (38, &w.kit)
    };
    assert_eq!(published_body_ids(&w.conn, &w.acct), std::slice::from_ref(who), "precondition: let in");
    (uid(n), who.clone())
}

fn correct(w: &World, n: u64, action: &str, target: &str, at: i64) {
    let payload = json!({"action": action, "target_op_id": target});
    push(&w.conn, &w.s1, mk_op(&w.s1, n, "front.change", 1, Some(&w.acct), 0, payload), at, false);
}

/// A held switch that was let in is told as any other, and taken back as any other, by hand or by a
/// plan: bob goes on seeing whom he knew before it, or sees them again, nobody is said to have left, and
/// a redo tells it again.
#[test]
fn a_released_switch_is_taken_back_as_any_other() {
    let _g = held::enable_ident3_for_test();
    for i in 0..8 {
        let (placed, was_shown, by_hand) = (i & 1 != 0, i & 2 != 0, i & 4 != 0);
        let at = format!("placed={placed} was_shown={was_shown} by_hand={by_hand}");
        let w = shared(&format!("tr-released-{placed}-{was_shown}-{by_hand}"), 1800);
        w.conn
            .execute(
                "UPDATE follow SET ceiling = json_set(ceiling, '$.announce_leaving', json('true')),
                   prefs = json_set(prefs, '$.switch_outs', json('true'))",
                [],
            )
            .unwrap();
        let (switch, who) = let_in(&w, placed, T + 2 * HOUR);
        let only = |m: &String| [(String::new(), m.clone())];
        let mut now = T + 2 * HOUR + HOUR / 6;
        if was_shown {
            now = T + 4 * HOUR;
            w.deliver(now);
            assert_eq!(members("", &w.shown("")), only(&who), "{at}: precondition");
        }
        let told = || rows(&w.conn, "SELECT id FROM notification WHERE delivered_at IS NOT NULL ORDER BY id");
        let before = told();
        if by_hand {
            correct(&w, 80, "retract", &switch, now);
        } else {
            let h = push(&w.conn, &w.s1, header(&w.s1, 80, &w.rin, &[&w.kc], vec![], &[&switch]), now, false);
            assert_eq!(trash_outcomes(&w.conn, &h), Some(json!([])), "{at}");
        }
        assert_eq!(own_body_ids(&w.conn, &w.acct), std::slice::from_ref(&w.rin), "{at}");
        for hours in [1, 24] {
            w.deliver(now + hours * HOUR);
            assert_eq!(members("", &w.shown("")), only(&w.rin), "{at}: {hours} h later");
        }
        assert_eq!((told(), waiting(&w)), (before, vec![]), "{at}: nobody is told anything");

        let later = now + 25 * HOUR;
        correct(&w, 90, "unretract", &switch, later);
        assert_eq!(published_body_ids(&w.conn, &w.acct), std::slice::from_ref(&who), "{at}");
        w.deliver(later + HOUR);
        assert_eq!(members("", &w.shown("")), only(&who), "{at}: after a redo");
        w.backup_ok();
    }
}

/// With `sequence` two reveals wait: of a switch that Alice let in, and of the next one. She sets the first
/// aside again, which changes nobody who is in front now, and takes its reveal back all the same. Or a restored
/// device brings back an undo of it: that only withdraws, so its reveal waits on. When it comes due it doesn't
/// show whom only that switch put there.
#[test]
fn a_switch_set_aside_again_is_in_no_reveal_that_waits() {
    use chorus_core::identity::held::{Part, item_id};
    let _g = held::enable_ident3_for_test();
    for (placed, restored) in [(false, false), (true, false), (false, true), (true, true)] {
        let w = shared(&format!("tr-set-aside-{placed}-{restored}"), 1800);
        w.conn.execute("UPDATE follow SET ceiling = json_set(ceiling, '$.stacking', 'sequence')", []).unwrap();
        let at = T + 2 * HOUR;
        let (switch, who) = let_in(&w, placed, at);
        push(&w.conn, &w.s1, switch_op(&w.s1, 75, &w.kc, at + 1000), at + 1000, false);
        let waits = |n: usize| {
            let mut waits = waiting(&w);
            waits.retain(|(row, _)| row.starts_with('{')); // bob's, not the space's
            assert!(waits.len() == n && waits.iter().any(|(row, _)| row.contains(&who)) == (n == 2), "{n}: {waits:?}");
        };
        waits(2);
        if restored {
            let payload = json!({"action": "retract", "target_op_id": switch});
            let undo = mk_op(&w.s2, 76, "front.change", 1, Some(&w.acct), 0, payload);
            push(&w.conn, &w.s2, undo, at + 2000, true);
            waits(2);
        } else {
            let item = item_id(&uid(38), &if placed { Part::Lineage } else { Part::Restored });
            push(&w.conn, &w.s1, resolve_op(&w.s1, 76, &item, "discard"), at + 2000, false);
            waits(1);
        }
        for minutes in 1..120 {
            w.deliver(at + minutes * 60_000);
            assert!(!w.shown("").contains(&who), "placed={placed} {restored}: shown after {minutes} minutes");
        }
        assert_eq!(members("", &w.shown("")), [(String::new(), w.kc.clone())], "placed={placed} {restored}");
        w.backup_ok();
    }
}

/// Alice let a switch in, and sets it aside again: that takes it back as an undo does. Whoever was there before
/// is in front again, and bob goes on seeing them, or sees them again, and is told nothing.
#[test]
fn a_switch_set_aside_again_gives_back_who_was_there() {
    use chorus_core::identity::held::{Part, item_id};
    let _g = held::enable_ident3_for_test();
    for i in 0..16 {
        let (placed, was_shown, on_hold, in_order) = (i & 1 != 0, i & 2 != 0, i & 4 != 0, i & 8 != 0);
        let at = format!("placed={placed} was_shown={was_shown} on_hold={on_hold} in_order={in_order}");
        let w = shared(&format!("tr-aside-{i}"), 1800);
        if in_order {
            w.conn.execute("UPDATE follow SET ceiling = json_set(ceiling, '$.stacking', 'sequence')", []).unwrap();
        }
        let let_in_at = T + 2 * HOUR;
        let_in(&w, placed, let_in_at);
        let item = item_id(&uid(38), &if placed { Part::Lineage } else { Part::Restored });
        let mut now = let_in_at + HOUR / 6;
        if placed {
            // placed again, as somebody else: both placements are taken back
            place(&w, 72, &item, &w.kc, now);
            now += HOUR / 6;
        }
        if was_shown {
            now += 2 * HOUR;
            w.deliver(now);
            assert!(!w.shown("").contains(&w.rin), "{at}: precondition");
        }
        let told = || rows(&w.conn, "SELECT id FROM notification WHERE delivered_at IS NOT NULL ORDER BY id");
        let before = told();
        push(&w.conn, &w.s1, resolve_op(&w.s1, 76, &item, if on_hold { "hold" } else { "discard" }), now, false);
        assert_eq!(own_body_ids(&w.conn, &w.acct), std::slice::from_ref(&w.rin), "{at}");
        for hours in [1, 24] {
            w.deliver(now + hours * HOUR);
            assert_eq!(members("", &w.shown("")), [(String::new(), w.rin.clone())], "{at}: {hours} h later");
            assert!(w.space_view().contains(&w.rin), "{at}: the space, {hours} h later");
        }
        let quiet = "SELECT count(*) FROM notification WHERE delivered_at IS NOT NULL
                      AND json_extract(payload, '$.notify') <> 'silent' ORDER BY id";
        if !was_shown {
            assert_eq!(told(), before, "{at}: nothing happened that bob knew of");
        }
        assert_eq!(rows(&w.conn, quiet), [(1 + usize::from(was_shown)).to_string()], "{at}: nobody is told of it");
        w.backup_ok();
    }
}

/// A restored switch was let in as it was, then corrected to name Kit, who had become two: it was held again, and
/// placed as Kb. Setting it aside takes back both forms of it, and gives bob back whom he knew before the first.
#[test]
fn a_switch_let_in_then_placed_is_taken_back_whole() {
    use chorus_core::identity::held::{Part, item_id};
    let _g = held::enable_ident3_for_test();
    for i in 0..8 {
        let (was_shown, on_hold, in_order) = (i & 1 != 0, i & 2 != 0, i & 4 != 0);
        let at = format!("was_shown={was_shown} on_hold={on_hold} in_order={in_order}");
        let w = shared(&format!("tr-both-forms-{i}"), 1800);
        w.conn
            .execute(
                "UPDATE follow SET ceiling = json_set(ceiling, '$.announce_leaving', json('true'), '$.stacking', ?1),
                   prefs = json_set(prefs, '$.switch_outs', json('true'))",
                [if in_order { "sequence" } else { "collapse" }],
            )
            .unwrap();
        push(&w.conn, &w.s1, switch_op(&w.s1, 36, &w.rin, T), T, false);
        w.deliver(T + HOUR);
        let split = crate::identity_held::split_op(&w.s1, 37, &uid(51), &w.kit, &w.kb, &w.kc, 0);
        push(&w.conn, &w.s1, split, T + HOUR, false);
        let mut now = T + 2 * HOUR;
        push(&w.conn, &w.s2, resolve_op(&w.s2, 39, &restored_item(38), "hold"), now, true);
        push(&w.conn, &w.s2, switch_op(&w.s2, 38, &w.kc, T + 1), now, true);
        let mut later = || {
            now += HOUR / 6;
            if was_shown {
                now += 2 * HOUR;
                w.deliver(now);
            }
            now
        };
        push(&w.conn, &w.s1, resolve_op(&w.s1, 70, &restored_item(38), "apply"), later(), false);
        assert_eq!(published_body_ids(&w.conn, &w.acct), std::slice::from_ref(&w.kc), "{at}: let in");
        let kit = json!([{"subject_type": "member", "subject_id": w.kit, "layer_id": "front"}]);
        let amend = json!({"action": "amend", "target_op_id": uid(38), "entries": kit});
        push(&w.conn, &w.s1, mk_op(&w.s1, 71, "front.change", 1, Some(&w.acct), 0, amend), later(), false);
        let item = item_id(&uid(38), &Part::Lineage);
        place(&w, 72, &item, &w.kb, later());
        assert_eq!(published_body_ids(&w.conn, &w.acct), std::slice::from_ref(&w.kb), "{at}: placed");
        let now = later();
        let told = || rows(&w.conn, "SELECT id FROM notification WHERE delivered_at IS NOT NULL ORDER BY id");
        let before = told();
        push(&w.conn, &w.s1, resolve_op(&w.s1, 76, &item, if on_hold { "hold" } else { "discard" }), now, false);
        assert_eq!(own_body_ids(&w.conn, &w.acct), std::slice::from_ref(&w.rin), "{at}");
        for hours in [1, 24] {
            w.deliver(now + hours * HOUR);
            assert_eq!(members("", &w.shown("")), [(String::new(), w.rin.clone())], "{at}: {hours} h later");
        }
        assert_eq!(told(), before, "{at}: bob is told nothing");
        w.backup_ok();
    }
}

/// Rin is shown to bob. A device that was restored brings back switches of its own, `n` from 38 on, all from after
/// Rin's: while they are not judged, nobody is shown to be in front.
fn brought_back(w: &World, n: u64, at: i64) {
    push(&w.conn, &w.s1, switch_op(&w.s1, 36, &w.rin, T), T, false);
    w.deliver(T + HOUR);
    for (i, who) in (0..n).zip([&w.kit, &w.kb]) {
        push(&w.conn, &w.s2, switch_op(&w.s2, 38 + i, who, T + 1 + i as i64), at, true);
    }
    assert!(!published_body_ids(&w.conn, &w.acct).contains(&w.rin), "precondition: Rin may have left");
    assert!(w.shown("").contains(&w.rin) && w.space_view().contains(&w.rin), "precondition: both see Rin");
}

/// Everything that waits to be told, to bob and to the space, also what [`waiting`] leaves out: who, and when.
fn untold(w: &World) -> Vec<String> {
    let sql = "SELECT json_extract(payload, '$.view'), due_at FROM notification
                WHERE delivered_at IS NULL AND cancelled_at IS NULL
               UNION ALL SELECT pending, due_at FROM space_front_view WHERE pending IS NOT NULL";
    rows(&w.conn, sql)
}

fn restored_item(n: u64) -> String {
    chorus_core::identity::held::item_id(&uid(n), &chorus_core::identity::held::Part::Restored)
}

/// Rin was in front when the restored switches came, and is again once the device's own decisions, that set each of
/// them aside, have come too. What was to take her away has not been told yet, and never is. Kb, who came in
/// beside her and waits to be told, is told in time.
#[test]
fn restored_switches_set_aside_in_time_take_nobody_away() {
    let _g = held::enable_ident3_for_test();
    for (n, how, joined) in
        [(1, "hold", false), (1, "discard", false), (2, "hold", false), (2, "discard", false), (1, "hold", true)]
    {
        let at = format!("{n} switches, {how}, joined={joined}");
        let w = shared(&format!("tr-restored-{n}-{how}-{joined}"), 1800);
        let now = T + 2 * HOUR;
        if joined {
            push(&w.conn, &w.s1, switch_op(&w.s1, 36, &w.rin, T), T, false);
            w.deliver(T + HOUR);
            let entry = json!({"subject_type": "member", "subject_id": w.kc, "layer_id": "front"});
            let payload = json!({"action": "add", "effective_at": now - 1000, "entry": entry});
            push(&w.conn, &w.s1, mk_op(&w.s1, 85, "front.change", 1, Some(&w.acct), 0, payload), now - 1000, false);
            push(&w.conn, &w.s2, switch_op(&w.s2, 38, &w.kit, T + 1), now, true);
        } else {
            brought_back(&w, n, now);
        }
        let told = || rows(&w.conn, "SELECT id FROM notification WHERE delivered_at IS NOT NULL ORDER BY id");
        let before = told();
        for i in 0..n {
            let later = now + (i as i64 + 1) * HOUR / 12;
            push(&w.conn, &w.s2, resolve_op(&w.s2, 45 + i, &restored_item(38 + i), how), later, true);
        }
        let rest = published_body_ids(&w.conn, &w.acct);
        assert!(rest.contains(&w.rin) && rest.len() == if joined { 2 } else { 1 }, "{at}: {rest:?}");
        assert_eq!(untold(&w).is_empty(), !joined, "{at}: nothing else is left to tell");
        for minutes in (0..60).chain([24 * 60]) {
            w.deliver(now + minutes * 60_000);
            assert!(w.shown("").contains(&w.rin), "{at}: gone after {minutes} minutes");
            assert!(w.space_view().contains(&w.rin), "{at}: gone from the space after {minutes} minutes");
        }
        assert_eq!(members("", &w.shown("")).len(), rest.len(), "{at}");
        assert_eq!(told().len(), before.len() + usize::from(joined), "{at}");
        w.backup_ok();
    }
}

/// Rin was made the primary one, by a switch or a correction, and that waits to be told, when a restored device
/// brings back an old switch. It is told as planned, and Rin is there once.
#[test]
fn a_change_of_who_is_primary_waits_through_a_restore() {
    let _g = held::enable_ident3_for_test();
    for amended in [false, true] {
        let w = shared(&format!("tr-primary-{amended}"), 1800);
        push(&w.conn, &w.s1, switch_op(&w.s1, 36, &w.rin, T), T, false);
        w.deliver(T + HOUR);
        let now = T + 2 * HOUR;
        let mut primary = switch_op(&w.s1, 85, &w.rin, now);
        primary.payload["entries"][0]["is_primary"] = json!(true);
        if amended {
            let entries = primary.payload["entries"].clone();
            primary.payload = json!({"action": "amend", "target_op_id": uid(36), "entries": entries});
        }
        push(&w.conn, &w.s1, primary, now, false);
        let before = untold(&w);
        assert!(before.len() == 2 && before.iter().all(|row| row.contains("\"is_primary\":true")), "{before:?}");
        push(&w.conn, &w.s2, switch_op(&w.s2, 38, &w.kit, T - HOUR), now + 1000, true);
        assert_eq!(untold(&w), before, "amended={amended}");
        w.deliver(now + 2 * HOUR);
        for view in [w.shown(""), w.space_view()] {
            assert_eq!(view.matches(&w.rin).count(), 1, "amended={amended}: {view}");
        }
    }
}

/// **Not solved** (held review, `ident3`; found in I2a2b step 4). Restored switches that aren't judged yet withdraw
/// who was there before; the device's own decision that set them aside comes later than that was told, or Rin's
/// own reveal still waited when they came and lost her. She is in front again, and bob is shown nobody until the
/// next switch. It can also alert wrongly, which this test doesn't show: if Kai's arrival waited with its default
/// alert, bob is told "Kai is fronting · Rin left" (with `announce_leaving` and `switch_outs`) while she is in
/// front. The report of the step has the design.
#[test]
#[ignore = "known gap under ident3: a withdrawal already told, or one from a reveal still waiting, isn't taken back"]
fn restored_switches_set_aside_late_give_back_who_was_there() {
    let _g = held::enable_ident3_for_test();
    let mut lost = Vec::new();
    for waits in [false, true] {
        let w = shared(&format!("tr-restored-late-{waits}"), 1800);
        let now = T + if waits { HOUR / 6 } else { 2 * HOUR };
        push(&w.conn, &w.s1, switch_op(&w.s1, 36, &w.rin, T), T, false);
        w.deliver(now);
        push(&w.conn, &w.s2, switch_op(&w.s2, 38, &w.kit, T + 1), now, true);
        let later = now + if waits { 1000 } else { 2 * HOUR };
        w.deliver(later);
        push(&w.conn, &w.s2, resolve_op(&w.s2, 45, &restored_item(38), "hold"), later, true);
        assert_eq!(published_body_ids(&w.conn, &w.acct), std::slice::from_ref(&w.rin));
        w.deliver(later + 2 * HOUR);
        for (who, view) in [("bob", w.shown("")), ("the space", w.space_view())] {
            lost.extend((!view.contains(&w.rin)).then_some((waits, who)));
        }
    }
    assert_eq!(lost, [], "who doesn't see Rin");
}

/// A held switch placed as two: taking back one of them leaves the other told, and gives bob back whom he
/// knew; taking back both leaves nothing of it.
#[test]
fn a_switch_placed_as_two_can_lose_one_of_them() {
    use chorus_core::identity::held::{Part, item_id};
    let _g = held::enable_ident3_for_test();
    for (was_shown, together) in [(false, false), (false, true), (true, false), (true, true)] {
        let at = format!("was_shown={was_shown} together={together}");
        let w = shared(&format!("tr-placed-as-two-{was_shown}-{together}"), 1800);
        push(&w.conn, &w.s1, switch_op(&w.s1, 36, &w.rin, T), T, false);
        w.deliver(T + HOUR);
        let split = crate::identity_held::split_op(&w.s1, 37, &uid(51), &w.kit, &w.kb, &w.kc, 0);
        push(&w.conn, &w.s1, split, T + HOUR, false);
        let sw = push(&w.conn, &w.s1, switch_op(&w.s1, 38, &w.kit, T + 1), T + HOUR, false);
        let item = item_id(&sw.id, &Part::Lineage);
        let entry = |m: &str| json!({"subject_type": "member", "subject_id": m, "layer_id": "front"});
        for (n, who) in [
            (70, json!({"action": "switch", "entries": [entry(&w.kb)]})),
            (71, json!({"action": "add", "entry": entry(&w.kc)})),
        ] {
            let mut payload = who;
            payload["history_only"] = json!(true);
            payload["effective_at"] = json!(T + n as i64);
            payload["replaces"] = json!([item]);
            push(&w.conn, &w.s1, mk_op(&w.s1, n, "front.change", 2, Some(&w.acct), 0, payload), T + 2 * HOUR, false);
        }
        let mut placed = resolve_op(&w.s1, 72, &item, "replaced");
        placed.payload["by"] = json!([uid(70), uid(71)]);
        push(&w.conn, &w.s1, placed, T + 2 * HOUR, false);
        let front = |who: &[&String]| who.iter().map(|m| (String::new(), m.to_string())).collect::<BTreeSet<_>>();
        let mut now = T + 2 * HOUR + HOUR / 6;
        if was_shown {
            now = T + 4 * HOUR;
            w.deliver(now);
        }
        let before = if was_shown { front(&[&w.kb, &w.kc]) } else { front(&[&w.rin]) };
        assert_eq!(shown_to_bob(&w), before, "{at}: precondition");
        if together {
            push(&w.conn, &w.s1, header(&w.s1, 80, &w.rin, &[&w.kc], vec![], &[&uid(70), &uid(71)]), now, false);
        } else {
            correct(&w, 80, "retract", &uid(70), now);
            w.deliver(now + HOUR);
            assert_eq!(shown_to_bob(&w), front(&[&w.rin, &w.kc]), "{at}: Kc is still added");
            now += 2 * HOUR;
            // a redo of the one tells it again, like any other, and it can be undone again
            correct(&w, 85, "unretract", &uid(70), now);
            w.deliver(now + HOUR / 3);
            assert_eq!(shown_to_bob(&w), front(&[&w.rin, &w.kc]), "{at}: a redo has its own delay");
            w.deliver(now + HOUR);
            assert_eq!(shown_to_bob(&w), front(&[&w.kb, &w.kc]), "{at}: a redo");
            now += 2 * HOUR;
            correct(&w, 86, "retract", &uid(70), now);
            w.deliver(now + HOUR);
            assert_eq!(shown_to_bob(&w), front(&[&w.rin, &w.kc]), "{at}: undone again");
            now += 2 * HOUR;
            correct(&w, 81, "retract", &uid(71), now);
        }
        for hours in [1, 24] {
            w.deliver(now + hours * HOUR);
            assert_eq!(shown_to_bob(&w), front(&[&w.rin]), "{at}: {hours} h later");
        }
        w.backup_ok();
    }
}

/// With `sequence` the reveal of a placement waits before that of the next switch, when the placement stops
/// counting and yet nothing is held or placed any more: the held switch counts as it was. Bob is not told of it. (No
/// item that exists today can be placed and then applied, so the test makes the row by hand: of a switch to Kb, and as
/// coming from an op that is a placement and folds nowhere.)
#[test]
fn a_reveal_of_a_release_asks_the_past_with_nothing_held() {
    use sha2::{Digest, Sha256};
    let _g = held::enable_ident3_for_test();
    let w = shared("tr-released-nothing-held", 1800);
    w.conn.execute("UPDATE follow SET ceiling = json_set(ceiling, '$.stacking', 'sequence')", []).unwrap();
    let entry = json!([{"subject_type": "member", "subject_id": w.kb, "layer_id": "front"}]);
    let payload = json!({"action": "switch", "history_only": true, "effective_at": T, "entries": entry,
        "replaces": [chorus_core::identity::held::item_id(&uid(36), &chorus_core::identity::held::Part::Lineage)]});
    let placement = mk_op(&w.s1, 70, "front.change", 2, Some(&w.acct), 0, payload);
    push(&w.conn, &w.s1, placement, T, false);
    for (n, who, at) in [(36, &w.kb, T + 1), (37, &w.kc, T + 5 * 60_000)] {
        push(&w.conn, &w.s1, switch_op(&w.s1, n, who, at), at, false);
    }
    assert_eq!(rows(&w.conn, "SELECT id FROM notification WHERE delivered_at IS NULL").len(), 2, "precondition");
    let ledger = held::load_ledger(&w.conn, &w.acct).unwrap().unwrap();
    assert_eq!(ledger.mask, Default::default(), "precondition: nothing is held or placed");
    let of_kb = "due_at = (SELECT min(due_at) FROM notification)";
    let cause = format!("{:x}", Sha256::digest(uid(70)));
    let sql = format!(
        "UPDATE notification SET source_op_id = NULL,
           payload = json_set(payload, '$.cause', ?1, '$.released', 'x') WHERE {of_kb}"
    );
    assert_eq!(w.conn.execute(&sql, [cause]).unwrap(), 1);
    for minutes in 25..40 {
        w.deliver(T + minutes * 60_000);
        assert!(!w.shown("").contains(&w.kb), "shown after {minutes} minutes: {}", w.shown(""));
    }
    assert_eq!(members("", &w.shown("")), [(String::new(), w.kc.clone())]);
}

/// One release is told once, whoever asks again: also when its row is from before rows had a field for
/// it, and named the release where they now name the switch.
#[test]
fn a_release_is_told_once_by_rows_of_either_shape() {
    use chorus_core::identity::held::{Part, item_id};
    use sha2::{Digest, Sha256};
    let _g = held::enable_ident3_for_test();
    let w = shared("tr-told-once", 0);
    let before = notifier::Before::load(&w.conn, &w.acct).unwrap();
    let (switch, kit) = let_in(&w, false, T + 2 * HOUR);
    w.deliver(T + 3 * HOUR);
    let item = item_id(&switch, &Part::Restored);
    let again = |resolution: &str| {
        // as if bob had seen nothing yet: what is told is new to him
        w.conn.execute("DELETE FROM follower_front_view", []).unwrap();
        let cause = held::ReleasedCause {
            item_id: item.clone(),
            resolution_op_id: resolution.into(),
            target_op_id: switch.clone(),
            folds: vec![switch.clone()],
            instead: Vec::new(),
            front_id: w.acct.clone(),
            occurred_at: T + 1,
            tz_offset_min: 0,
            notify: chorus_core::front::Notify::Default,
        };
        notifier::on_released_causes(&w.conn, &w.acct, &[cause], &before, T + 4 * HOUR).unwrap();
        waiting(&w).len()
    };
    let released = "SELECT count(*) FROM notification WHERE json_extract(payload, '$.released') IS NOT NULL";
    assert_eq!((again(&uid(70)), rows(&w.conn, released)), (0, vec!["1".into()]));
    let key = format!("{:x}", Sha256::digest(format!("released:{item}:{}", uid(70))));
    let old = "UPDATE notification SET payload = json_set(json_remove(payload, '$.released'), '$.cause', ?1)
                WHERE json_extract(payload, '$.released') IS NOT NULL";
    assert_eq!(w.conn.execute(old, [&key]).unwrap(), 1);
    assert_eq!(again(&uid(70)), 0, "a row of the old shape");
    assert_eq!(again(&uid(71)), 1, "another decision is told: {kit}");
}

/// The switch that put someone in front goes to Trash: whoever was there before is in front again, on
/// every surface, at once for the account and by the usual rules for bob and the space.
#[test]
fn unpacked_retract_of_current_switch_refreshes_current_front() {
    let _g = held::enable_ident3_for_test();
    for legacy in [false, true] {
        let w = shared(&format!("tr-current-{legacy}"), 0);
        let make = |n: u64, m: &str, at: i64| {
            if legacy { legacy_switch(&w.s1, n, m, at) } else { switch_op(&w.s1, n, m, at) }
        };
        push(&w.conn, &w.s1, make(40, &w.rin, T), T, false);
        w.deliver(T + HOUR);
        let sw = push(&w.conn, &w.s1, make(41, &w.kit, T + 2 * HOUR), T + 2 * HOUR, false);
        w.deliver(T + 3 * HOUR);
        assert!(w.shown("").contains(&w.kit), "precondition: Kit is shown");
        let open = || rows(&w.conn, "SELECT subject_id FROM front_interval WHERE end_at IS NULL");
        assert_eq!(open(), if legacy { vec![w.kit.clone()] } else { vec![] });
        let pool = |at: i64| -> Vec<String> {
            let pool = chorus_server::access::identity::present_pool_current(&w.conn, &w.acct, "", "mentions", at);
            pool.unwrap().into_iter().map(|e| e.member).collect()
        };
        let now = T + 4 * HOUR;
        assert_eq!(pool(now), std::slice::from_ref(&w.kit), "the pool is cached");
        let h = push(&w.conn, &w.s1, header(&w.s1, 50, &w.kit, &[&w.kb], usual(&w), &[&sw.id]), now, false);
        assert_eq!(trash_outcomes(&w.conn, &h), Some(json!([])));
        assert_eq!(own_body_ids(&w.conn, &w.acct), std::slice::from_ref(&w.rin), "legacy={legacy}");
        assert_eq!(published_body_ids(&w.conn, &w.acct), std::slice::from_ref(&w.rin), "legacy={legacy}");
        assert_eq!(open(), if legacy { vec![w.rin.clone()] } else { vec![] });
        assert_eq!(pool(now), std::slice::from_ref(&w.rin), "legacy={legacy}");
        w.deliver(now + HOUR);
        for view in [w.shown(""), w.space_view()] {
            assert!(view.contains(&w.rin) && !view.contains(&w.kit), "legacy={legacy}: {view}");
        }
        w.backup_ok();
    }
}

/// Whether followers are told of `member`.
fn announce(w: &World, n: u64, member: &str, who: &str, at: i64) {
    let policy = json!({"notify_policy": {"announce": who}});
    let mut o = mk_op(&w.s1, n, "member.set", 1, Some(member), 0, policy);
    o.device_at = at;
    push(&w.conn, &w.s1, o, at, false);
}

/// Kit has been in front since before bob was allowed to see them, and bob has never been shown Kit: only
/// a real switch would (D-531). Two later switches go to Trash. The later one was told after the earlier
/// one had been planned, with Kit in it; taking both back gives bob what he had before both, which is
/// nobody, in whichever order the plan names them. It is a run of switches with nothing between them, undone
/// in one push: a layer change between them, or a push for each, can bring Kit in after the delay (D-548).
#[test]
fn taking_back_two_switches_brings_in_nobody_who_was_never_shown() {
    let _g = held::enable_ident3_for_test();
    for newest_first in [false, true] {
        let w = shared(&format!("tr-never-shown-{newest_first}"), 1800);
        const MIN: i64 = 60_000;
        announce(&w, 39, &w.kit, "nobody", T);
        push(&w.conn, &w.s1, switch_op(&w.s1, 40, &w.kit, T + 1), T + 1, false);
        w.deliver(T + HOUR);
        assert_eq!(members("", &w.shown("")), [], "precondition: bob is not told of Kit");
        announce(&w, 41, &w.kit, "everyone", T + 2 * HOUR);
        let mut both = switch_op(&w.s1, 42, &w.kit, T + 3 * HOUR);
        let entry = |m: &str| json!({"subject_type": "member", "subject_id": m, "layer_id": "front"});
        both.payload["entries"] = json!([entry(&w.kit), entry(&w.rin)]);
        let both = push(&w.conn, &w.s1, both, T + 3 * HOUR, false);
        let at = T + 3 * HOUR + 10 * MIN;
        let alone = push(&w.conn, &w.s1, switch_op(&w.s1, 43, &w.kb, at), at, false);
        w.deliver(T + 4 * HOUR);
        let only_kb = [(String::new(), w.kb.clone())];
        assert_eq!(members("", &w.shown("")), only_kb, "precondition: Kit's reveal was replaced");
        let mut trash = [both.id.as_str(), alone.id.as_str()];
        if newest_first {
            trash.reverse();
        }
        let h = push(&w.conn, &w.s1, header(&w.s1, 50, &w.rin, &[&w.kb], vec![], &trash), T + 5 * HOUR, false);
        assert_eq!(trash_outcomes(&w.conn, &h), Some(json!([])));
        assert_eq!(own_body_ids(&w.conn, &w.acct), std::slice::from_ref(&w.kit), "Kit is in front");
        w.deliver(T + 24 * HOUR);
        assert_eq!(members("", &w.shown("")), [], "newest first: {newest_first}");
    }
}

/// With `sequence` two switches can be shown in one pass of the worker, at one time. The first of them and a
/// later one go to Trash: whom the second brought in, which stays, is in front again and bob sees them.
#[test]
fn taking_back_the_first_of_two_shown_at_once_keeps_the_second() {
    let _g = held::enable_ident3_for_test();
    for by_hand in [false, true] {
        for newest_first in [false, true] {
            let at = format!("by_hand={by_hand} newest_first={newest_first}");
            let w = shared(&format!("tr-at-once-{by_hand}-{newest_first}"), 1800);
            w.conn.execute("UPDATE follow SET ceiling = json_set(ceiling, '$.stacking', 'sequence')", []).unwrap();
            let kit = push(&w.conn, &w.s1, switch_op(&w.s1, 40, &w.kit, T + 1), T + 1, false);
            push(&w.conn, &w.s1, switch_op(&w.s1, 41, &w.rin, T + 60_000), T + 60_000, false);
            w.deliver(T + HOUR);
            let shown = "SELECT count(*), count(DISTINCT json_extract(payload, '$.revealed_at')) FROM notification";
            assert_eq!(rows(&w.conn, shown), ["2 | 1"], "{at}: precondition: both in one pass");
            let kb = push(&w.conn, &w.s1, switch_op(&w.s1, 42, &w.kb, T + 2 * HOUR), T + 2 * HOUR, false);
            w.deliver(T + 3 * HOUR);
            assert_eq!(members("", &w.shown("")), [(String::new(), w.kb.clone())], "{at}: precondition");
            let mut trash = [kit.id.as_str(), kb.id.as_str()];
            if newest_first {
                trash.reverse();
            }
            let now = T + 4 * HOUR;
            if by_hand {
                correct(&w, 50, "retract", trash[0], now);
                correct(&w, 51, "retract", trash[1], now);
            } else {
                push(&w.conn, &w.s1, header(&w.s1, 50, &w.kit, &[&w.kc], vec![], &trash), now, false);
            }
            assert_eq!(own_body_ids(&w.conn, &w.acct), std::slice::from_ref(&w.rin), "{at}");
            w.deliver(now + HOUR);
            assert_eq!(members("", &w.shown("")), [(String::new(), w.rin.clone())], "{at}");
            w.backup_ok();
        }
    }
}

/// A handover waits for the next switch: Kit was in front already when it was written, so Kit's switch
/// after it is none. With the switch before it in Trash, Kit came only after it: it rings, once, as it
/// does when that switch is undone by hand.
#[test]
fn a_handover_that_a_trashed_switch_held_back_rings() {
    let _g = held::enable_ident3_for_test();
    for legacy in [false, true] {
        for by_hand in [false, true] {
            let at = format!("legacy={legacy} by_hand={by_hand}");
            let w = shared(&format!("tr-handover-{legacy}-{by_hand}"), 0);
            // only a person is given a space of their own to hold the channel
            for kind in ["person", "system"] {
                w.conn.execute("UPDATE account SET kind = ?1 WHERE id = ?2", [kind, &w.acct]).unwrap();
                chorus_server::handover::ensure(&w.conn, &w.acct, T).unwrap();
            }
            let switch = |n: u64, m: &str, at: i64| {
                let o = if legacy { legacy_switch(&w.s1, n, m, at) } else { switch_op(&w.s1, n, m, at) };
                push(&w.conn, &w.s1, o, at, false)
            };
            switch(40, &w.rin, T);
            let kit = switch(41, &w.kit, T + HOUR);
            let of = "SELECT c.id, 'space:' || c.space_id FROM channel c WHERE c.special = 'handover'";
            let (channel, scope): (String, String) = w.conn.query_row(of, [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            let said = json!({"channel_id": channel, "authors": [w.kit], "text": "Feed the cat", "entities": [],
                              "handover": {"deliver": "next_switch"}});
            let mut said = mk_op(&w.s1, 42, "message.send", 1, Some(&uid(42)), 0, said);
            (said.scope, said.device_at) = (scope, T + 2 * HOUR);
            push(&w.conn, &w.s1, said, T + 2 * HOUR, false);
            switch(43, &w.kit, T + 3 * HOUR);
            let rung = |now: i64| {
                activity::process_due(&w.conn, now).unwrap();
                rows(
                    &w.conn,
                    "SELECT delivered_at FROM notification WHERE kind = 'handover' AND delivered_at IS NOT NULL",
                )
            };
            assert_eq!(rung(T + 4 * HOUR), Vec::<String>::new(), "{at}: precondition: it waits");
            let now = T + 5 * HOUR;
            if by_hand {
                let undo = json!({"target_op_id": kit.id});
                push(&w.conn, &w.s1, mk_op(&w.s1, 50, "front.retract", 1, Some(&uid(50)), 0, undo), now, false);
            } else {
                push(&w.conn, &w.s1, header(&w.s1, 50, &w.kit, &[&w.kb], vec![], &[&kit.id]), now, false);
            }
            assert_eq!(rung(now), [now.to_string()], "{at}");
            assert_eq!(rung(now + 24 * HOUR), [now.to_string()], "{at}: once");
        }
    }
}

/// Two remaps that move the same switch become due at once: both plans are made and say so, and the
/// switch is in Trash.
#[test]
fn two_due_remaps_can_name_the_same_switch() {
    let _g = held::enable_ident3_for_test();
    let w = shared("tr-two", 0);
    let sw = push(&w.conn, &w.s1, switch_op(&w.s1, 36, &w.rin, T), T, false);
    w.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
    let hs: Vec<Op> = (0..2)
        .map(|i| {
            let mut o = header(&w.s1, 40 + i, &w.kit, &[&w.kb], vec![], &[&sw.id]);
            o.entity_id = Some(uid(150 + i));
            push(&w.conn, &w.s1, o, T + 1, false)
        })
        .collect();
    assert!(held::repair_account(&w.conn, &w.acct).unwrap().repaired);
    let ledger = held::load_ledger(&w.conn, &w.acct).unwrap().unwrap();
    let ops = remap::plan::after_ledger(&w.conn, &w.acct, &ledger, T + HOUR).unwrap();
    assert_eq!(ops.len(), 2 * (1 + 2));
    assert!(hs.iter().all(|h| trash_outcomes(&w.conn, h) == Some(json!([]))));
    assert!(own_body_ids(&w.conn, &w.acct).is_empty());
    w.backup_ok();
}

/// The plan archives Kit. Bob was shown a relation of Kit's, and one of another account's member with Kit:
/// he no longer is. What the edits do to relations is worked out once, when the part is closed.
#[test]
fn an_unpacked_archive_takes_the_members_relations_away() {
    let _g = held::enable_ident3_for_test();
    let w = shared("tr-relations", 0);
    let (dora, moss) = (uid(320), uid(321));
    make_account(&w.conn, &dora, "dora");
    crate::identity_held::add_follow(&w.conn, &uid(322), &w.bob, &dora);
    let open = r#"{"mode":"followers"}"#;
    for (sql, args) in [
        (
            "INSERT INTO member(id, account_id, name, visibility, created_at) VALUES (?1, ?2, 'Moss', ?3, 0)",
            [&moss, &dora, open],
        ),
        ("INSERT INTO relationship_type(id, account_id, name) VALUES (?1, ?2, ?3)", [&uid(323), &dora, "friend"]),
    ] {
        w.conn.execute(sql, args).unwrap();
    }
    let relation = "INSERT INTO relationship(id, account_id, from_member_id, to_kind, to_id, type_id, note, visibility, created_at)
                    VALUES (?1, ?2, ?3, 'member', ?4, ?5, 'n', ?6, 0)";
    w.conn.execute(relation, [&uid(324), &dora, &moss, &w.kit, &uid(323), open]).unwrap();
    chorus_server::identity_release::stage_relations(&w.conn, &dora, T).unwrap();
    let of_moss = || chorus_server::identity_release::visible_relations(&w.conn, &w.bob, &dora, &moss).unwrap().len();
    w.deliver(T + HOUR);
    assert_eq!((relations(&w).as_str(), of_moss()), ("Kit 1, Kb 1", 1));
    push(&w.conn, &w.s1, header(&w.s1, 70, &w.kit, &[&w.kb], usual(&w), &[]), T + 2 * HOUR, false);
    let released = rows(&w.conn, "SELECT released FROM identity_release_viewer").join("\n");
    assert!(released.contains(&uid(62)));
    assert!(!released.contains(&uid(61)) && !released.contains(&uid(324)), "taken back, not only hidden: {released}");
    w.deliver(T + 3 * HOUR);
    assert_eq!((relations(&w).as_str(), of_moss()), ("Kit 0, Kb 1", 0));
}

/// The plan archives Kit and moves the switch that put Kit in front to Trash, and nobody was there
/// before: bob and the space are shown nobody, without a word.
#[test]
fn trash_of_an_archived_members_switch_withdraws_them() {
    let _g = held::enable_ident3_for_test();
    let w = shared("tr-archived", 0);
    let sw = push(&w.conn, &w.s1, switch_op(&w.s1, 40, &w.kit, T), T, false);
    w.deliver(T + HOUR);
    assert!(w.shown("").contains(&w.kit) && w.space_view().contains(&w.kit), "precondition: Kit is shown");
    let told = || notifier::list(&w.conn, &w.bob, 100).unwrap()["items"].as_array().unwrap().len();
    let before = told();
    let h = header(&w.s1, 50, &w.kit, &[&w.kb], usual(&w), &[&sw.id]);
    push(&w.conn, &w.s1, h, T + 2 * HOUR, false);
    w.deliver(T + 3 * HOUR);
    assert!(archived(&w.conn, &w.kit));
    assert!(!w.shown("").contains(&w.kit) && !w.space_view().contains(&w.kit), "{}", w.shown(""));
    assert_eq!(told(), before);
}

/// 10,000 switches, one a second, between Kc and Rin, straight into the log: their ids.
pub(crate) fn long_history(w: &World, legacy: bool) -> Vec<String> {
    const FROM: i64 = 1_795_000_000_000;
    let tx = w.conn.unchecked_transaction().unwrap();
    let mut ids = Vec::new();
    for i in 0..10_000u64 {
        let (at, who) = (FROM + (i as i64) * 1000, if i % 2 == 0 { &w.kc } else { &w.rin });
        let n = 100_000 + i;
        let mut o = if legacy { legacy_switch(&w.s1, n, who, at) } else { switch_op(&w.s1, n, who, at) };
        o.account_id = Some(w.acct.clone());
        (o.occurred_at, o.received_at) = (Some(at), Some(at));
        oplog::insert_with_unproven(&tx, &o, false, false, false).unwrap();
        ids.push(o.id);
    }
    tx.commit().unwrap();
    chorus_server::fronts::rebuild_account(&w.conn, &w.acct).unwrap();
    chorus_server::project::account_front(&w.conn, &format!("account:{}", w.acct)).unwrap();
    ids
}

/// `followers` in all, bob the first, each told every one of `switches`, and 100 relations they may see
/// among `members`: what an unpack has to work out for others.
pub(crate) fn audience(w: &World, followers: usize, members: &[String], switches: &[String]) {
    use sha2::{Digest, Sha256};
    let tx = w.conn.unchecked_transaction().unwrap();
    let mut follows = vec![(uid(4), w.bob.clone())];
    for n in 0..followers as u64 - 1 {
        let (follow, follower) = (uid(340 + n), uid(370 + n));
        make_account(&tx, &follower, &format!("follower{n}"));
        crate::identity_held::add_follow(&tx, &follow, &follower, &w.acct);
        follows.push((follow, follower));
    }
    tx.execute(
        "INSERT INTO relationship_type(id, account_id, name) VALUES (?1, ?2, 'partner')",
        params![uid(60), w.acct],
    )
    .unwrap();
    for n in 0..100usize {
        tx.execute(
            "INSERT INTO relationship(id, account_id, from_member_id, to_kind, to_id, type_id, note, visibility, created_at)
             VALUES (?1, ?2, ?3, 'member', ?4, ?5, 'n', '{\"mode\":\"followers\"}', 0)",
            params![uid(400 + n as u64), w.acct, members[n % members.len()], members[(n + 1) % members.len()], uid(60)],
        )
        .unwrap();
    }
    tx.execute("UPDATE member SET visibility = '{\"mode\":\"followers\"}' WHERE account_id = ?1", [&w.acct]).unwrap();
    for (follow, follower) in &follows {
        for (n, op) in switches.iter().enumerate() {
            let at = 1_795_000_000_000i64 + n as i64 * 1000;
            let who = |n: usize| {
                let id = if n.is_multiple_of(2) { &w.kc } else { &w.rin };
                json!([{"t": "subject", "subject_type": "member", "subject_id": id, "level": "front", "is_primary": false}])
            };
            let payload = json!({
                "target_account_id": w.acct, "follow_id": follow, "view": who(n), "names": {}, "diff_arrived": who(n),
                "diff_left": [], "occurred_at": at, "tz_offset_min": 0, "notify": "default",
                "draws": {"delay": 1, "extra": 2, "late": 3, "jitter": 4}, "state": "delivered",
                "text": "Kc is fronting", "displayed": null, "cause": format!("{:x}", Sha256::digest(op)),
                "before": who(n + 1), "base": n.checked_sub(1).map(|n| (1_795_000_000_000i64 + n as i64 * 1000).to_string()),
                "revealed_at": at,
            });
            tx.execute(
                "INSERT INTO notification(id, recipient_account_id, kind, payload, created_at, due_at, delivered_at)
                 VALUES (?1, ?2, 'switch', ?3, ?4, ?4, ?4)",
                params![format!("{follow}-{n}"), follower, payload.to_string(), at],
            )
            .unwrap();
        }
    }
    tx.commit().unwrap();
    chorus_server::identity_release::stage_relations(&w.conn, &w.acct, T).unwrap();
    assert_eq!(rows(&w.conn, "SELECT 1 FROM identity_release_viewer WHERE staged IS NOT NULL").len(), followers);
}

/// Moves are timed on one world again and again: each round is rolled back.
pub(crate) fn rolled_back<R>(conn: &Connection, f: impl FnOnce() -> R) -> (std::time::Duration, R) {
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let start = std::time::Instant::now();
    let out = f();
    let took = start.elapsed();
    conn.execute_batch("ROLLBACK").unwrap();
    (took, out)
}

/// The budget for the Trash part (D-548): moving 5,000 switches of an account with 10,000 to Trash, with
/// four followers who were told every one of them. The limit is on one number: p50 at most 2 s for the
/// unpack alone, on named fronts. Printed without a limit: the same on switches from before named fronts,
/// with twenty followers, and with none; the whole push of the Apply that causes it, and once with its
/// commit; the same Apply without a plan; and how long another account's push waits for the writer
/// meanwhile (as long as the whole push takes). The server also sends the ops out before it lets the
/// writer go, which is not in any of them.
/// It means something on a quiet machine only.
///
/// Run with: `cargo test -p chorus-server --profile gate --test identity
/// remap_unpack_trash::unpack_trash_5000_of_10k_switches -- --exact --ignored --nocapture`
#[test]
#[ignore = "release-mode unpack budget (D-548)"]
fn unpack_trash_5000_of_10k_switches() {
    let _g = held::enable_ident3_for_test();
    const ROUNDS: usize = 9;
    let mut limited = std::time::Duration::ZERO;
    for (legacy, followers) in [(true, 4), (false, 4), (false, 20), (false, 0)] {
        let w = system(&format!("tr-bench-{legacy}-{followers}"));
        let conn = &w.conn;
        // as the server's writer has it
        conn.pragma_update(None, "cache_size", -chorus_server::db::WRITER_CACHE_KIB).unwrap();
        let ids = long_history(&w, legacy);
        if followers > 0 {
            audience(&w, followers, &[w.kit.clone(), w.kb.clone(), w.kc.clone(), w.rin.clone()], &ids);
        }
        let trash: Vec<&str> = ids.iter().skip(1).step_by(2).map(String::as_str).collect();
        assert_eq!(trash.len(), chorus_core::identity::plan::MAX_TRASH);
        let h = held_header(&w, 200_000, vec![], &trash);
        let mut due = held::load_ledger(conn, &w.acct).unwrap().unwrap();
        due.outcomes.remove(&h.id);
        let apply = || {
            let (ack, accepted) =
                ingest::accept(conn, &w.s1, resolve_op(&w.s1, 200_010, &whole(&h), "apply"), T + HOUR, false).unwrap();
            assert!(ack.error.is_none());
            accepted.unwrap().derived.len()
        };
        let (mut alone, mut push_took, mut waited) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..ROUNDS {
            let (took, ops) =
                rolled_back(conn, || remap::plan::after_ledger(conn, &w.acct, &due, T + HOUR).unwrap().len());
            assert_eq!(ops, trash.len() + 2);
            alone.push(took);
        }
        let (bob, _) = make_account(conn, &uid(320), "dora");
        for n in 0..3u64 {
            let (took, wait) = std::thread::scope(|s| {
                let (go, ready) = std::sync::mpsc::channel();
                let (path, bob) = (w.env.cfg.db_path(), &bob);
                let other = s.spawn(move || {
                    let c = chorus_server::db::open(&path).unwrap();
                    c.busy_timeout(std::time::Duration::from_secs(120)).unwrap();
                    ready.recv().unwrap();
                    let start = std::time::Instant::now();
                    c.execute_batch("BEGIN IMMEDIATE").unwrap();
                    let pref = json!({"device": "", "key": "theme", "value": n});
                    push(&c, bob, mk_op(bob, 330 + n, "pref.set", 1, None, 0, pref), T + HOUR, false);
                    c.execute_batch("COMMIT").unwrap();
                    start.elapsed()
                });
                let (took, ops) = rolled_back(conn, || {
                    go.send(()).unwrap();
                    apply()
                });
                assert_eq!(ops, trash.len() + 2);
                (took, other.join().unwrap())
            });
            push_took.push(took);
            waited.push(wait);
        }
        let start = std::time::Instant::now();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        apply();
        conn.execute_batch("COMMIT").unwrap();
        let committed = start.elapsed();
        assert_eq!(trash_outcomes(conn, &h), Some(json!([])));
        resolve(&w, 200_011, &h, "hold");
        let (without, ()) = rolled_back(conn, || resolve(&w, 200_012, &h, "apply"));
        [&mut alone, &mut push_took, &mut waited].iter_mut().for_each(|v| v.sort());
        println!(
            "legacy {legacy} followers {followers}: unpack alone p50 {:?} max {:?}; whole push p50 {:?}, with its commit \
             {committed:?}; another push waited p50 {:?} max {:?}; the Apply without a plan {without:?}",
            alone[ROUNDS / 2],
            alone[ROUNDS - 1],
            push_took[1],
            waited[1],
            waited[2]
        );
        if followers == 4 && !legacy {
            limited = alone[ROUNDS / 2];
        }
    }
    assert!(limited <= std::time::Duration::from_secs(2), "p50 {limited:?}");
}

/// What a due reveal costs the writer when it has to ask the past (`Sharing::seen_now`): somebody it names
/// has left again and something is held, so the 10,000 front ops of the account are read and folded, once
/// for the tick, whoever follows. Next to it the same with nothing held, which doesn't ask. The limit is on
/// one number: p50 at most 1 s with one follower, on named fronts (measured: 0.3 s, and under 2 ms with
/// nothing held). It means something on a quiet machine only.
///
/// Run with: `cargo test -p chorus-server --profile gate --test identity
/// remap_unpack_trash::a_due_reveal_that_asks_the_past_of_10k_switches -- --exact --ignored --nocapture`
#[test]
#[ignore = "release-mode reveal timing (I2a2b)"]
fn a_due_reveal_that_asks_the_past_of_10k_switches() {
    use chorus_core::identity::held::{Part, item_id};
    let _g = held::enable_ident3_for_test();
    const ROUNDS: usize = 9;
    let mut limited = None;
    for (legacy, holds, followers) in
        [(false, false, 1), (false, true, 1), (false, true, 20), (true, false, 1), (true, true, 1)]
    {
        let w = shared(&format!("tr-past-{legacy}-{holds}-{followers}"), 1800);
        let conn = &w.conn;
        conn.pragma_update(None, "cache_size", -chorus_server::db::WRITER_CACHE_KIB).unwrap();
        conn.execute("UPDATE follow SET ceiling = json_set(ceiling, '$.stacking', 'sequence')", []).unwrap();
        for n in 0..followers as u64 - 1 {
            make_account(conn, &uid(370 + n), &format!("follower{n}"));
            conn.execute(
                "INSERT INTO follow(id, follower_account_id, target_account_id, status, ceiling, prefs, created_at)
                 SELECT ?1, ?2, target_account_id, status, ceiling, prefs, created_at FROM follow WHERE id = ?3",
                params![uid(340 + n), uid(370 + n), uid(4)],
            )
            .unwrap();
        }
        long_history(&w, legacy);
        let at = T + 3 * HOUR;
        let switch = |n: u64, member: &str, at: i64| {
            if legacy { legacy_switch(&w.s1, n, member, at) } else { switch_op(&w.s1, n, member, at) }
        };
        if holds {
            let sw = push(conn, &w.s2, switch(200_001, &w.kit, at), at, true);
            let hold = resolve_op(&w.s2, 200_002, &item_id(&sw.id, &Part::Restored), "hold");
            push(conn, &w.s2, hold, at, true);
            assert!(held::load_ledger(conn, &w.acct).unwrap().unwrap().mask.out.contains(&sw.id));
        }
        push(conn, &w.s1, switch(200_003, &w.kb, at + 1), at + 1, false);
        push(conn, &w.s1, switch(200_004, &w.kc, at + 60_000), at + 60_000, false);
        let due = at + 1 + 1_800_000 + chorus_core::notify::DEFAULT_SETTLE_MS;
        let mut took: Vec<_> = (0..ROUNDS)
            .map(|_| {
                let (took, handled) = rolled_back(conn, || notifier::process_due(conn, due).unwrap().handled);
                assert_eq!(handled, followers);
                took
            })
            .collect();
        took.sort();
        println!(
            "legacy {legacy} something held {holds} followers {followers}: p50 {:?} max {:?}",
            took[ROUNDS / 2],
            took[ROUNDS - 1]
        );
        if (legacy, holds, followers) == (false, true, 1) {
            limited = Some(took[ROUNDS / 2]);
        }
        notifier::process_due(conn, due).unwrap();
        assert_eq!(members("", &w.shown("")), [(String::new(), w.kb.clone())], "who came and went");
    }
    let limited = limited.expect("measured");
    assert!(limited <= std::time::Duration::from_secs(1), "p50 {limited:?}");
}

/// D-549: a held switch that Alice places is older than the arrival that waits, and brings it no closer, also when
/// she edited her sharing in between, so that what she places counts from now.
#[test]
fn an_older_switch_let_in_brings_no_newer_one_forward() {
    use chorus_core::identity::held::{Part, item_id};
    let _g = held::enable_ident3_for_test();
    for edited in [false, true] {
        let w = shared(&format!("tr-older-{edited}"), 1800);
        w.conn.execute("UPDATE follow SET ceiling = json_set(ceiling, '$.stacking', 'collapse')", []).unwrap();
        push(&w.conn, &w.s1, switch_op(&w.s1, 36, &w.rin, T), T, false);
        w.deliver(T + HOUR);
        let split = crate::identity_held::split_op(&w.s1, 37, &uid(51), &w.kit, &w.kb, &w.kc, 0);
        push(&w.conn, &w.s1, split, T + HOUR, false);
        let sw = push(&w.conn, &w.s1, switch_op(&w.s1, 38, &w.kit, T + 1), T + HOUR, false);
        let add = |n: u64, more: Value, now: i64| {
            let entry = |m: &str| json!({"subject_type": "member", "subject_id": m, "layer_id": "front"});
            let mut payload = json!({"action": "add", "entry": entry(if n == 70 { &w.kc } else { &w.kb })});
            payload.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let v = if n == 70 { 2 } else { 1 };
            push(&w.conn, &w.s1, mk_op(&w.s1, n, "front.change", v, Some(&w.acct), 0, payload), now, false);
        };
        let came = T + 2 * HOUR;
        let slow = json!({"min_s": 3600, "max_s": 3600});
        w.conn
            .execute("UPDATE follow SET ceiling = json_set(ceiling, '$.extra_delay', json(?1))", [slow.to_string()])
            .unwrap();
        add(85, json!({"effective_at": came, "notify": "extra_delay"}), came);
        let due =
            || rows(&w.conn, "SELECT due_at FROM notification WHERE delivered_at IS NULL AND cancelled_at IS NULL");
        let before = due();
        assert_eq!(before.len(), 1, "precondition: Kb waits");
        if edited {
            let policy = json!({"notify_policy": {"announce": "everyone"}});
            let mut edit = mk_op(&w.s1, 86, "member.set", 1, Some(&w.kb), 0, policy);
            edit.device_at = came + 1000;
            push(&w.conn, &w.s1, edit, came + 1000, false);
        }
        let item = item_id(&sw.id, &Part::Lineage);
        add(70, json!({"history_only": true, "effective_at": T + 2, "replaces": [item]}), came + 2000);
        let mut placed = resolve_op(&w.s1, 71, &item, "replaced");
        placed.payload["by"] = json!([uid(70)]);
        push(&w.conn, &w.s1, placed, came + 3000, false);
        assert_eq!(published_body_ids(&w.conn, &w.acct).len(), 3, "precondition: Kc is let in");
        assert_eq!(due(), before, "edited={edited}");
    }
}
