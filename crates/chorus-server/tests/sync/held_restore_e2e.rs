//! I2a2c step 9 end to end (IDENTITY §8.7, SYNC §7.3): the server is restored to before changes were deleted for
//! good, with its own record of that and without. Two real devices over real sockets, one of which still has
//! what was deleted, in either order. In the end both show what the server shows, and neither is left with
//! anything to act on.
use crate::common;
use crate::held_e2e::*;

use chorus_core::op::is_held_erased;
use chorus_core::sync::ClientStore;
use chorus_server::{auth, backup, held, oplog};
use serde_json::json;
use std::path::Path;

/// Restore `snap` under `root`, to replace the data directory `old`, and serve it.
async fn restored_over(snap: &Path, root: &common::TestDir, name: &str, old: Option<&Path>) -> Srv {
    let data = root.join(name);
    {
        let _g = held::enable_ident3_for_test();
        backup::restore_over(snap, &data, old).unwrap();
    }
    serve(config(data, &root.join("backups")), true).await
}

/// Connect, and look after every frame that nothing held out is shown.
async fn back(s: &Srv, d: &mut Dev, tag: &str) {
    d.connect(s).await;
    while d.step(Q).await.is_some() {
        own_view_holds(s, d, tag);
    }
}

fn has(s: &Srv, op: &str) -> Option<bool> {
    oplog::by_id(&s.conn(), op).unwrap().map(|o| is_held_erased(&o.payload))
}

/// A server with a backup, and what happened after it: `older` is in the backup, `newer` is not, and the phone
/// deleted both for good while the laptop, which has them, was offline.
struct Deleted {
    phone: Dev,
    laptop: Dev,
    snap: std::path::PathBuf,
    old: std::path::PathBuf,
    older: String,
    newer: String,
    erases: Vec<String>,
}

async fn deleted_since(root: &common::TestDir) -> Deleted {
    let s = serve(config(root.join("a"), &root.join("backups")), true).await;
    let sys = enrol(&s, auth::InviteKind::System, 71, "stars").await;
    let lap = link(&s, &sys, 72).await;
    let (mut phone, mut laptop) = (Dev::new("phone", &sys, 1), Dev::new("laptop", &lap, 2));
    phone.connect(&s).await;
    phone.drain().await;
    let set = held_account(&mut phone, ["Zed", "Zia", "Zoe", "Kit"]).await;
    let zed = set.id("Zed").to_string();
    let older = switch(&mut phone, &zed).await;
    phone.drain().await;
    let snap = backup_now(&s);
    let newer = switch(&mut phone, &zed).await;
    phone.drain().await;
    laptop.connect(&s).await;
    laptop.drain().await;
    laptop.drop_socket();
    assert!([&older, &newer].iter().all(|id| laptop.rows[*id].payload.to_string().contains(&zed)));
    let scope = phone.own_scope();
    let mut erases = Vec::new();
    for item in held_items(&s, &phone.account()) {
        let payload = json!({"review_id": item.item_id, "resolution": "erase"});
        erases.push(phone.write("front.review_resolve", &scope, None, payload).await);
        phone.drain().await;
    }
    assert_eq!([has(&s, &older), has(&s, &newer), Some(erases.len() == 2)], [Some(true); 3]);
    assert!([&older, &newer].iter().all(|id| is_held_erased(&phone.rows[*id].payload)));
    phone.drop_socket();
    let old = s.stop().await.server.data_dir;
    Deleted { phone, laptop, snap, old, older, newer, erases }
}

fn nothing_to_act_on(d: &Dev, tag: &str) {
    assert!(d.replica.refusals().is_empty() && d.replica.sync_issues().is_empty(), "{tag}: {:?}", d.replica.refusals());
    assert!(!d.replica.store.restore_pending(), "{tag}: something still waits");
}

/// The server's record names both: neither comes back, whichever device is first.
#[tokio::test(flavor = "multi_thread")]
async fn e2e_what_is_on_record_as_deleted_stays_deleted_after_a_restore() {
    for laptop_first in [true, false] {
        let root = common::TestDir::new("held-e2e-record");
        let Deleted { mut phone, mut laptop, snap, old, older, newer, erases } = deleted_since(&root).await;
        let s = restored_over(&snap, &root, "b", Some(&old)).await;
        assert_eq!([has(&s, &older), has(&s, &newer)], [Some(true), None]);
        let order = if laptop_first { [&mut laptop, &mut phone] } else { [&mut phone, &mut laptop] };
        for d in order {
            back(&s, d, "back").await;
        }
        for d in [&mut laptop, &mut phone] {
            d.drain().await;
            agree(&s, d, "both back");
            nothing_to_act_on(d, "both back");
            assert!([&older, &newer].iter().all(|id| is_held_erased(&d.rows[*id].payload)), "{laptop_first}");
        }
        assert_eq!([has(&s, &older), has(&s, &newer)], [Some(true); 2], "{laptop_first}");
        assert!(erases.iter().all(|id| has(&s, id).is_some()), "the decisions came back");
        none_lost(&s, &[&phone, &laptop], "both back");
        check(&s, &backup_now(&s), &root);
        for d in [&mut laptop, &mut phone] {
            d.reload();
            back(&s, d, "opened again").await;
            agree(&s, d, "opened again");
        }
        drop((phone, laptop));
        s.stop().await;
    }
}

/// It names neither: the phone's word alone deletes nothing. What the backup has comes back to the phone, what
/// only the laptop has comes back with the laptop, and the person is asked again. Then the laptop sets one aside,
/// and a second restore finds two devices that agree.
#[tokio::test(flavor = "multi_thread")]
async fn e2e_what_is_not_on_record_comes_back_on_every_device() {
    for laptop_first in [true, false] {
        let root = common::TestDir::new("held-e2e-no-record");
        let Deleted { mut phone, mut laptop, snap, older, newer, erases, .. } = deleted_since(&root).await;
        let s = restored_over(&snap, &root, "b", None).await;
        assert_eq!([has(&s, &older), has(&s, &newer)], [Some(false), None]);
        if laptop_first {
            back(&s, &mut laptop, "the laptop").await;
            back(&s, &mut phone, "the phone").await;
        } else {
            back(&s, &mut phone, "the phone alone").await;
            nothing_to_act_on(&phone, "the phone alone");
            agree(&s, &mut phone, "the phone alone");
            assert!(!is_held_erased(&phone.rows[&older].payload), "the server has it");
            assert!(!phone.rows.contains_key(&newer) && has(&s, &newer).is_none(), "nobody here has it");
            back(&s, &mut laptop, "the laptop").await;
        }
        for d in [&mut laptop, &mut phone] {
            d.drain().await;
            agree(&s, d, "both back");
            nothing_to_act_on(d, "both back");
            assert!([&older, &newer].iter().all(|id| !is_held_erased(&d.rows[*id].payload)), "{laptop_first}");
            assert!(erases.iter().all(|id| !d.rows.contains_key(id)), "a decision that did nothing");
        }
        assert_eq!([has(&s, &older), has(&s, &newer)], [Some(false); 2], "{laptop_first}");
        let items = held_items(&s, &phone.account());
        assert!([&older, &newer].iter().all(|id| items.iter().any(|i| &i.op_id == *id && i.resolution.is_none())));

        let item = items.iter().find(|i| i.op_id == older).unwrap().item_id.clone();
        let scope = laptop.own_scope();
        laptop.write("front.review_resolve", &scope, None, json!({"review_id": item, "resolution": "discard"})).await;
        laptop.drain().await;
        phone.drain().await;
        let second = backup_now(&s);
        phone.drop_socket();
        laptop.drop_socket();
        let old = s.stop().await.server.data_dir;
        let s = restored_over(&second, &root, "c", Some(&old)).await;
        for d in [&mut phone, &mut laptop] {
            d.reload();
            back(&s, d, "the second restore").await;
        }
        for d in [&mut phone, &mut laptop] {
            d.drain().await;
            agree(&s, d, "the second restore");
            nothing_to_act_on(d, "the second restore");
            assert!([&older, &newer].iter().all(|id| !is_held_erased(&d.rows[*id].payload)));
        }
        check(&s, &backup_now(&s), &root);
        drop((phone, laptop));
        s.stop().await;
    }
}
