//! The rebuild used by both backup verification and restore. Seed raw log rows to
//! exclude live ingest. Every hundredth late switch used to rewrite the whole prefix.
use chorus_server::{backup, held, project};
use serde_json::json;

use crate::identity_held::{Env, holds_on_op, make_account, mk_op, push, seed_members, switch_op, uid};

#[test]
fn switch_rebuild_budget() {
    use std::time::Instant;
    let _guard = held::enable_ident3_for_test();
    for n in [1000, 5000, 10000] {
        for shape in ["ordered", "late", "held"] {
            let legacy = shape != "held";
            let env = Env::new("switch-rebuild");
            let (_lock, mut conn) = env.open_server();
            let acct = uid(1);
            let (s, _) = make_account(&conn, &acct, "alice");
            let members = [uid(10), uid(11)];
            seed_members(&conn, &s, &[(&members[0], "Kit"), (&members[1], "Rin")], 20);
            let tx = conn.transaction().unwrap();
            for i in 0..n {
                let at = if shape == "late" {
                    1_790_000_000_000 + (i as i64 - if i % 100 == 99 { 2 } else { 0 }) * 300_000
                } else {
                    1_795_000_000_000 + i as i64 * 1000
                };
                let member = &members[i % 2];
                let id = 100 + i as u64;
                let mut op = if legacy {
                    mk_op(
                        &s,
                        id,
                        "front.switch",
                        1,
                        Some(&acct),
                        0,
                        json!({"entries":[{"subject_type":"member","subject_id":member,"level":"front"}]}),
                    )
                } else {
                    switch_op(&s, id, member, at)
                };
                op.device_at = at;
                op.account_id = Some(acct.clone());
                op.occurred_at = Some(at);
                op.received_at = Some(at);
                chorus_server::oplog::insert_with_unproven(&tx, &op, false, false, false).unwrap();
            }
            tx.commit().unwrap();
            if !legacy {
                push(&conn, &s, holds_on_op(&s, 20_000), 1_795_020_000_000, false);
            }
            let mut times = std::collections::BTreeMap::<String, std::time::Duration>::new();
            let start = Instant::now();
            project::rebuild_timed(&mut conn, &mut |k, d| *times.entry(k.to_owned()).or_default() += d).unwrap();
            let elapsed = start.elapsed();
            eprintln!("{n} {shape} rebuild {elapsed:?} {times:?}");
            assert!(elapsed.as_secs_f64() < 15.0, "{n} {shape}: {elapsed:?}");
            if legacy {
                let count: i64 = conn.query_row("SELECT count(*) FROM switch", [], |r| r.get(0)).unwrap();
                assert_eq!(count, n as i64);
            } else {
                assert!(held::has_checkpoint(&conn, &acct).unwrap());
            }
            drop(conn);
            let t = Instant::now();
            let snap = backup::create(&env.cfg, None).unwrap();
            eprintln!("create {:?}", t.elapsed());
            let t = Instant::now();
            backup::check_restorable(&snap, &env.cfg.server.data_dir).unwrap();
            eprintln!("check {:?}", t.elapsed());
            let target = Env::new_restore_target("switch-back");
            let t = Instant::now();
            backup::restore(&snap, &target.cfg.server.data_dir).unwrap();
            eprintln!("restore {:?}", t.elapsed());
        }
    }
}
