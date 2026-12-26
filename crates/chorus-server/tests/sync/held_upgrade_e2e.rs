//! I2a2c step 10 (D-556): the server goes back to a program without held review, on a backup from before held review
//! ran, while a device has written what only held review understands. The device is refused, keeps it all, and
//! sends it again once the program is new enough. Real devices over real sockets.
use crate::common;
use crate::held_e2e::*;

use chorus_core::sync::ClientStore;
use chorus_server::{auth, backup, held, oplog};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn e2e_what_an_older_server_refuses_comes_with_the_upgrade() {
    let root = common::TestDir::new("held-e2e-upgrade");
    let s = serve(config(root.join("a"), &root.join("backups")), false).await;
    let sys = enrol(&s, auth::InviteKind::System, 91, "stars").await;
    let mut phone = Dev::new("phone", &sys, 1);
    phone.connect(&s).await;
    phone.drain().await;
    let snap = backup_now(&s);
    phone.drop_socket();
    let s = serve(s.stop().await, true).await;
    phone.connect(&s).await;
    phone.drain().await;
    // since the backup: held review on, a split, a held switch, and a decision about it
    let set = held_account(&mut phone, ["Zed", "Zia", "Zoe", "Kit"]).await;
    let zed = set.id("Zed").to_string();
    switch(&mut phone, &zed).await;
    phone.drain().await;
    let scope = phone.own_scope();
    let item = held_items(&s, &phone.account()).remove(0).item_id;
    let decided = json!({"review_id": item, "resolution": "discard"});
    let decision = phone.write("front.review_resolve", &scope, None, decided).await;
    phone.drain().await;
    let turn_on = phone.rows.values().find(|r| r.kind == "pref.set").expect("the turn-on").id.clone();
    let refused = [turn_on, decision];
    phone.drop_socket();
    s.stop().await;

    // a release without held review, twice, and the app closed in between
    let data = root.join("b");
    {
        let _off = held::disable_ident3_for_test();
        backup::restore(&snap, &data).unwrap();
    }
    let mut s = serve(config(data, &root.join("backups")), false).await;
    for tag in ["at first", "opened again"] {
        phone.reload();
        phone.connect(&s).await;
        phone.drain().await;
        for id in &refused {
            assert!(oplog::by_id(&s.conn(), id).unwrap().is_none(), "{tag}: the server has it");
            assert!(phone.rows.contains_key(id), "{tag}: the device lost it");
        }
        phone.drop_socket();
    }

    // the upgrade, on the same data
    let cfg = s.stop().await;
    s = serve(cfg, true).await;
    phone.reload();
    phone.connect(&s).await;
    phone.drain().await;
    for id in &refused {
        assert!(oplog::by_id(&s.conn(), id).unwrap().is_some(), "it came with the upgrade");
    }
    none_lost(&s, &[&phone], "upgraded");
    assert!(phone.replica.refusals().is_empty(), "{:?}", phone.replica.refusals());
    assert!(!phone.replica.store.restore_pending());
    let _on = held::enable_ident3_for_test();
    agree(&s, &mut phone, "upgraded");
    drop(phone);
    s.stop().await;
}
