//! Two devices answer the same held change differently at the same time (IDENTITY §8.5, §8.7). With the servers and
//! devices of [`crate::held_e2e`].
use chorus_core::identity::held::{ALREADY_APPLIED, Outcome};
use chorus_server::auth;
use serde_json::json;

use crate::common;
use crate::held_e2e::*;

/// `who` became `heir`, as the device `d` says; its op.
async fn remap(d: &mut Dev, who: &str, heir: &str) -> String {
    let id = chorus_core::id::new_id(chorus_server::now_ms() as u64, rand::random());
    let payload = json!({
        "effective_at": chorus_server::now_ms() - 30_000, "scope": "partial",
        "entries": [{"id": "e1", "from": [who], "to": [heir], "mode": "replaced", "past": "heirs"}],
    });
    let scope = d.own_scope();
    d.write("remap.create", &scope, Some(&id), payload).await
}

/// The phone deletes a waiting change for good while it is offline; meanwhile the laptop applies it. It is history
/// then: the server refuses the deletion, the content stays everywhere, and the phone says that it was refused.
#[tokio::test(flavor = "multi_thread")]
async fn e2e_applied_on_b_while_a_deletes_forever() {
    let dir = common::TestDir::new("held-answers-e2e");
    let s = serve(config(dir.join("data"), &dir.join("backups")), true).await;
    let sys = enrol(&s, auth::InviteKind::System, 71, "stars").await;
    let lap = link(&s, &sys, 72).await;
    let mut phone = Dev::new("phone", &sys, 1);
    let mut laptop = Dev::new("laptop", &lap, 2);
    phone.connect(&s).await;
    phone.drain().await;
    let set = held_account(&mut phone, ["Zed", "Zia", "Zoe", "Kit"]).await;
    laptop.connect(&s).await;
    laptop.drain().await;
    // each device remaps Kit, the laptop without knowing of the phone's: its remap waits
    laptop.drop_socket();
    let first = remap(&mut phone, set.id("Kit"), set.id("Zoe")).await;
    phone.drain().await;
    let change = remap(&mut laptop, set.id("Kit"), set.id("Zia")).await;
    laptop.connect(&s).await;
    committed_by(&s, &mut laptop, &change).await;
    for d in [&mut phone, &mut laptop] {
        caught_up(&s, d, &[first.clone(), change.clone()]).await;
        agree(&s, d, "both wait");
    }
    let item = held_items(&s, &phone.account()).remove(0);
    assert_eq!(item.op_id, change);
    let view = phone.replica.held_view_for_erase().cloned();
    assert!(chorus_core::replica::held::can_erase(view.as_ref(), &item.item_id, false), "as far as the phone knows");

    phone.drop_socket();
    let scope = phone.own_scope();
    let answer = |resolution: &str| json!({"review_id": item.item_id, "resolution": resolution});
    let erase = phone.write("front.review_resolve", &scope, None, answer("erase")).await;
    let apply = laptop.write("front.review_resolve", &scope, None, answer("apply")).await;
    committed_by(&s, &mut laptop, &apply).await;
    laptop.drain().await;
    phone.connect(&s).await;
    phone.drain().await;
    laptop.drain().await;

    assert_eq!(phone.replica.refusals().get(&erase).map(|e| e.code.as_str()), Some(ALREADY_APPLIED));
    assert_eq!(phone.replica.sync_issues().len(), 1, "the person asked for it, and is told");
    for d in [&mut phone, &mut laptop] {
        agree(&s, d, "applied first");
        assert!(d.rows[&change].payload.to_string().contains(set.id("Zia")), "the content stays");
        let ledger = d.replica.held_view().and_then(|v| v.ledger.clone()).unwrap();
        assert_eq!(ledger.outcomes.get(&change), Some(&Outcome::Applied));
    }
    none_lost(&s, &[&phone, &laptop], "end");
}
