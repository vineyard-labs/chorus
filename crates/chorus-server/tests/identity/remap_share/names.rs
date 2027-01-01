//! The owner's item says who a live share names (I3x R6/R7 review, Medium 1): a device that has not got the
//! remap can still tell two of them apart and ask before it stops one.
use super::*;

fn named(item: &share::Item) -> (Option<&str>, Option<&str>) {
    (item.from_name.as_deref(), item.to_name.as_deref())
}

#[test]
fn a_live_share_carries_both_names_and_an_off_one_none() {
    let on = share::enable_for_test();
    let w = system("share_names");
    let (ash, birch) = (uid(81), uid(82));
    push(&w.conn, &w.s1, mk_op(&w.s1, 35, "member.create", 1, Some(&ash), 0, json!({"name": "Ash"})), T, false);
    let full = json!({"name": "birch", "display_name": "Birch"});
    push(&w.conn, &w.s1, mk_op(&w.s1, 36, "member.create", 1, Some(&birch), 0, full), T, false);
    let rid = uid(210);
    push(&w.conn, &w.s1, simple_remap(&w.s1, 37, &rid, &ash, &birch, T - 1000), T, false);
    let item = || share::list(&w.conn, &w.acct, T).unwrap().items.into_iter().find(|i| i.remap_id == rid).unwrap();

    let off = item();
    assert_eq!(named(&off), (None, None));
    let live = share::put(&w.conn, &w.acct, &rid, Some(&off.expect), &json!({"mode": "friends"}), T).unwrap();
    assert_eq!(named(&live), (Some("Ash"), Some("Birch")), "the name the owner sees");
    assert_eq!(item(), live, "GET and PUT say the same");
    match share::put(&w.conn, &w.acct, &rid, Some("old"), &json!({"mode": "friends"}), T).unwrap_err() {
        share::ShareError::Changed(present) => assert_eq!(*present, live, "and so does the 409"),
        other => panic!("expected Changed, got {other:?}"),
    }

    // the remap itself is damaged, as on a device without it; then a member's row is gone: still listed
    w.conn.execute("UPDATE remap SET effective_at = NULL WHERE id = ?1", [&rid]).unwrap();
    assert_eq!(named(&item()), (Some("Ash"), Some("Birch")));
    w.conn.execute("UPDATE remap_share SET to_id = 'gone' WHERE remap_id = ?1", [&rid]).unwrap();
    assert_eq!((named(&item()), item().state), ((Some("Ash"), None), "on"));

    // with the switch off Stop still works, so the names are there for it
    drop(on);
    let _off = share::disable_for_test();
    assert_eq!(item().from_name.as_deref(), Some("Ash"));
    assert_eq!(named(&share::stop(&w.conn, &w.acct, &rid, T).unwrap()), (None, None));
}
