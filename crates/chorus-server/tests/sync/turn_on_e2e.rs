//! I2a2b step 5 (D-551): the devices of an account around the update that brings held review, with the servers
//! and devices of [`crate::held_e2e`]: what they had queued comes after the turn-on, a remap with a plan is
//! never refused for want of it, and one undone before it was sent never happened.
use chorus_core::identity::held::is_turn_on;
use chorus_core::op::Op;
use chorus_server::{auth, held, oplog};
use serde_json::json;

use crate::common;
use crate::held_e2e::{Dev, Srv, agree, config, enrol, link, member, none_lost, serve, switch};

/// A remap of `kit` to `kb` with a plan that archives `kit`, as the updated sheet writes it.
async fn replace(d: &mut Dev, kit: &str, kb: &str) -> (String, String) {
    let remap = chorus_core::id::new_id(chorus_server::now_ms() as u64, rand::random());
    let payload = json!({
        "effective_at": chorus_server::now_ms(), "scope": "partial",
        "entries": [{"id": "e1", "from": [kit], "to": [kb], "mode": "recreated", "past": "heirs"}],
        "plan": {"edits": [{"kind": "member.archive", "entity_id": kit, "payload": {}}], "trash": []},
    });
    let scope = d.own_scope();
    (d.write("remap.create", &scope, Some(&remap), payload).await, remap)
}

fn op(s: &Srv, id: &str) -> Option<Op> {
    oplog::by_id(&s.conn(), id).unwrap()
}

/// The account's turn-ons on the server, in log order.
fn turn_ons(s: &Srv) -> Vec<Op> {
    let conn = s.conn();
    let mut st = conn.prepare("SELECT id FROM op WHERE kind = 'pref.set' ORDER BY seq").unwrap();
    let ids: Vec<String> = st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    ids.iter().filter_map(|id| oplog::by_id(&conn, id).unwrap()).filter(is_turn_on).collect()
}

fn archived(s: &Srv, who: &str) -> bool {
    s.conn().query_row("SELECT archived_at IS NOT NULL FROM member WHERE id = ?1", [who], |r| r.get(0)).unwrap()
}

/// Two devices write switches, and one a remap with a plan, while the server is away; it comes back with held
/// review enabled. Both connect at once. Whoever's turn-on is first, everything they had queued is judged
/// after it: the remap is taken and its plan made. A device that comes later finds it on and writes none.
#[tokio::test(flavor = "multi_thread")]
async fn e2e_the_turn_on_comes_before_what_was_queued() {
    let dir = common::TestDir::new("turn-on-e2e");
    let s = serve(config(dir.join("data"), &dir.join("backups")), false).await;
    let sys = enrol(&s, auth::InviteKind::System, 81, "stars").await;
    let (lap, tab) = (link(&s, &sys, 82).await, link(&s, &sys, 83).await);
    let mut phone = Dev::new("phone", &sys, 1);
    let mut laptop = Dev::new("laptop", &lap, 2);
    phone.connect(&s).await;
    phone.drain().await;
    let (kit, kb) = (member(&mut phone, "Kit").await, member(&mut phone, "Kb").await);
    phone.drain().await;
    laptop.connect(&s).await;
    laptop.drain().await;
    assert!(turn_ons(&s).is_empty(), "the server does not enable it yet");
    phone.drop_socket();
    laptop.drop_socket();
    let cfg = s.stop().await;

    let on_phone = switch(&mut phone, &kit).await;
    let (header, remap) = replace(&mut phone, &kit, &kb).await;
    let on_laptop = switch(&mut laptop, &kb).await;
    let s = serve(cfg, true).await;
    phone.reload();
    laptop.reload();
    phone.connect(&s).await;
    laptop.connect(&s).await;
    for _ in 0..3 {
        phone.drain().await;
        laptop.drain().await;
    }
    let on = turn_ons(&s);
    assert!((1..=2).contains(&on.len()), "{on:?}");
    for id in [&on_phone, &header, &on_laptop] {
        let at = op(&s, id).unwrap_or_else(|| panic!("{id} was not taken"));
        assert!(at.seq > on[0].seq, "{} came before the turn-on", at.kind);
    }
    {
        let _g = held::enable_ident3_for_test();
        let ledger = held::load_whole_ledger(&s.conn(), &phone.account()).unwrap().unwrap();
        assert_eq!(ledger.t_held, on[0].seq, "the first one counts");
    }
    assert!(archived(&s, &kit), "the plan was made");
    for d in [&mut phone, &mut laptop] {
        assert!(d.replica.sync_issues().is_empty() && d.replica.pending_count() == 0);
        assert_eq!(d.replica.remaps(&d.account()).iter().map(|m| &m.id).collect::<Vec<_>>(), [&remap]);
        agree(&s, d, "after the update");
    }
    none_lost(&s, &[&phone, &laptop], "after the update");

    let mut tablet = Dev::new("tablet", &tab, 3);
    tablet.connect(&s).await;
    tablet.drain().await;
    switch(&mut tablet, &kb).await;
    tablet.drain().await;
    assert_eq!(turn_ons(&s).len(), on.len(), "it is on already");
    agree(&s, &mut tablet, "a new device");
}

/// Owner, 2026-12-24: a remap confirmed and undone offline makes no edits. The server hears of the undo only; the
/// new member is there. The same remap made again is an ordinary one.
#[tokio::test(flavor = "multi_thread")]
async fn e2e_a_remap_undone_offline_makes_no_edits() {
    let dir = common::TestDir::new("undone-e2e");
    let s = serve(config(dir.join("data"), &dir.join("backups")), true).await;
    let sys = enrol(&s, auth::InviteKind::System, 84, "stars").await;
    let mut phone = Dev::new("phone", &sys, 1);
    phone.connect(&s).await;
    phone.drain().await;
    let kit = member(&mut phone, "Kit").await;
    phone.drain().await;
    phone.drop_socket();
    let kb = member(&mut phone, "Kb").await;
    let (header, remap) = replace(&mut phone, &kit, &kb).await;
    let scope = phone.own_scope();
    let undo = phone.write("remap.reverse", &scope, Some(&remap), json!({"reversed": true})).await;
    phone.reload();
    phone.connect(&s).await;
    phone.drain().await;
    assert!(op(&s, &header).is_none() && op(&s, &undo).is_some(), "the undo was sent, the remap was not");
    assert!(!archived(&s, &kit) && !archived(&s, &kb), "no edit was made, and the new member is there");
    assert!(phone.replica.sync_issues().is_empty() && phone.replica.pending_count() == 0);
    agree(&s, &mut phone, "undone");

    let (again, _) = replace(&mut phone, &kit, &kb).await;
    phone.drain().await;
    assert!(op(&s, &again).is_some() && archived(&s, &kit));
    agree(&s, &mut phone, "made again");
}
