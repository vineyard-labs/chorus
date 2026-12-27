//! I2a2c step 9 (E5, IDENTITY §8.7, OPS §4): a restore from a backup, and the held changes that were deleted
//! for good since: through the real push, the real backup and the real restore, on database files. What a device
//! does with the answers is core's `replica/held/tests.rs`; both together are `tests/sync/held_e2e.rs`.
use super::held_erase::*;
use super::*;
use crate::config::Config;
use crate::purge::{HeldErase, OldLog, Replayed, crashes_after};
use chorus_core::identity::held::{ALREADY_ERASED, NO_SUCH_CHANGE, NOT_DELETED_HERE};
use chorus_core::sync::{AckResult, CAP_IDENT2, CAP_IDENT3, CAP_IDENT4};
use std::cell::Cell;
use std::path::{Path, PathBuf};

/// Only the change that is deleted says it.
const SAID: &str = "zqxhsaid";

const CAPS: [&str; 3] = [CAP_IDENT2, CAP_IDENT3, CAP_IDENT4];

/// The account of [`Account::new`], in a file.
fn on_disk() -> Account {
    let a = Account::bare(true);
    a.take(2, a.remap(70, 1, &[2, 3], json!({})));
    a
}

fn noted(a: &Account) -> Op {
    let mut o = a.switch(1);
    o.payload["note"] = json!(SAID);
    let o = a.take(2, o);
    assert!(a.ledger().items.iter().any(|i| i.op_id == o.id), "precondition: it is held");
    o
}

/// The person deletes `held` for good; the decision as stored.
fn delete(a: &Account, held: &Op) -> Op {
    let erase = a.erase(&lineage(held));
    assert_eq!(a.codes(2, vec![erase.clone()]), ["ok"]);
    assert!(a.erased(&held.id));
    a.stored(&erase.id).unwrap()
}

/// A backup, verified as every backup is.
fn backup(a: &Account) -> PathBuf {
    let to = a.dir.0.join(format!("backups-{:08x}", rand::random::<u32>()));
    let snapshot = crate::backup::create(&a.f.s.cfg, Some(&to)).unwrap();
    assert!(crate::backup::is_verified(&snapshot));
    snapshot
}

fn data(a: &Account) -> PathBuf {
    a.f.s.cfg.server.data_dir.clone()
}

/// `snapshot` restored, to replace `old`, and served; its devices are the same.
fn restore(a: &Account, snapshot: &Path, old: Option<&Path>) -> (Account, Replayed) {
    let dir = Dir::new();
    let mut cfg = Config::default();
    cfg.server.data_dir = dir.0.join("data");
    let replayed = crate::backup::restore_over(snapshot, &cfg.server.data_dir, old).unwrap();
    let lock = crate::server_lock::ServerLock::hold(&cfg).unwrap();
    let conn = crate::open_for_server(&cfg, &lock).unwrap();
    let f = Fixture::on(conn, cfg, &[], &[(1, 2), (1, 3), (9, 4)]);
    let next = Cell::new(a.next.get() + 1_000);
    // (the thread's switch is `a`'s, which outlives this one)
    (Account { f, next, _ident3: None, dir }, replayed)
}

/// [`restore`] over `a`'s own data directory.
fn restore_over(a: &Account, snapshot: &Path) -> (Account, Replayed) {
    restore(a, snapshot, Some(&data(a)))
}

/// What a device sends back of `o`, which it had as `o` is: with the stamp it got when it was taken.
fn copy(o: &Op) -> Op {
    Op { seq: None, ..o.clone() }
}

fn marked(o: &Op) -> Op {
    Op { payload: chorus_core::op::held_erased_payload(), ..copy(o) }
}

fn send_back(a: &Account, device: u8, ops: Vec<Op>) -> Vec<AckResult> {
    a.push_as(1, device, &CAPS, ops, true)
}

/// What was sent to the devices since the last time, as it goes over the socket.
fn told(a: &mut Account) -> Vec<String> {
    let mut out = Vec::new();
    for d in &mut a.f.devices {
        let counters = d.queue.counters();
        while let Ok(item) = d.rx.try_recv() {
            let (frame, written) = item.take(&counters);
            written();
            out.push(serde_json::to_string(&frame).unwrap());
        }
    }
    out
}

fn message(r: &AckResult) -> &str {
    r.error.as_ref().map_or("", |e| &e.message)
}

/// The files under `dir` that have `marker` in them.
fn files_with(dir: &Path, marker: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files_with(&p, marker));
        } else if std::fs::read(&p).is_ok_and(|b| b.windows(marker.len()).any(|w| w == marker.as_bytes())) {
            out.push(p);
        }
    }
    out
}

/// The server is whole: a backup of it verifies (its log, played again, gives the same rows and evidence), and
/// neither it nor the copy has anything of what the change said.
fn sound(a: &Account, how: &str) {
    let snapshot = backup(a);
    assert_eq!(files_with(&snapshot, SAID), Vec::<PathBuf>::new(), "{how}");
    assert_eq!(files_with(&data(a), SAID), Vec::<PathBuf>::new(), "{how}");
}

fn deny_list(a: &Account) -> Vec<(String, String)> {
    let conn = a.f.s.db.read(Class::Other);
    let mut st = conn.prepare("SELECT key, value FROM server_meta WHERE key GLOB 'held_erase_deny*'").unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap()
}

fn log_text(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("purge.log")).unwrap_or_default()
}

fn write_log(dir: &Path, text: &str) {
    std::fs::write(dir.join("purge.log"), text).unwrap();
}

/// The log goes on in the new directory, with every line it had, and each deletion is in it once.
#[test]
fn restore_copies_purge_log() {
    let a = on_disk();
    delete(&a, &noted(&a));
    let snapshot = backup(&a);
    delete(&a, &noted(&a));
    let torn = "{\"run\":\"ab\",\"at\":12";
    let old = format!("{{\"run\":\"cli\",\"at\":1,\"asked\":\"op x\",\"ops\":[\"x\"]}}\n{}{torn}", log_text(&data(&a)));
    write_log(&data(&a), &old);
    let (b, replayed) = restore_over(&a, &snapshot);
    assert_eq!(log_text(&data(&a)), old, "the old directory is only read");
    assert!(log_text(&data(&b)).starts_with(&old), "byte for byte");
    assert_eq!((replayed.log, replayed.unreadable), (OldLog::Read, 1));
    let again = b.held_switch();
    delete(&b, &again);
    let text = log_text(&data(&b));
    let lines: Vec<serde_json::Value> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    assert_eq!(lines.len(), 4, "{text}");
    assert_eq!(lines[3]["ops"], json!([again.id]), "{text}");
    let runs: BTreeSet<&str> = lines.iter().filter_map(|l| l["run"].as_str()).collect();
    assert_eq!(runs.len(), 4, "each once");
}

/// A change deleted after the backup is deleted from the restored copy, where the line is of the history the
/// backup is a copy of, and not where it is of another: that one is kept, and the operator is told.
#[test]
fn restore_reapplies_held_erase_same_branch_only() {
    let a = on_disk();
    let (held, other) = (noted(&a), a.held_switch());
    let applied = a.take(2, a.switch(4));
    let snapshot = backup(&a);
    let erase = delete(&a, &held);
    let line = log_text(&data(&a));

    let (b, replayed) = restore_over(&a, &snapshot);
    assert_eq!((&replayed.deleted, &replayed.denied, replayed.kept.len()), (&vec![held.id.clone()], &vec![], 0));
    assert!(b.erased(&held.id) && b.stored(&erase.id).is_none());
    assert!(!b.erased(&other.id) && b.stored(&applied.id).unwrap().payload == applied.payload);
    assert!(b.ledger().items.iter().all(|i| i.op_id != held.id) && !b.ledger().quarantined);
    let evidence = crate::held::evidence::snapshot(&b.f.s.db.read(Class::Other), &id(1), "e").unwrap();
    assert_eq!(evidence.erased, [held.id.clone()].into(), "what the devices are told");
    sound(&b, "replayed");
    assert_eq!(log_text(&data(&b)), line, "it was not deleted a second time");

    // the same backup over the restored server, which went on: its lines are of another history
    let after = noted(&b);
    delete(&b, &after);
    let (c, replayed) = restore_over(&b, &snapshot);
    assert_eq!(replayed.deleted, std::slice::from_ref(&held.id), "the old line still counts");
    assert_eq!(replayed.kept.keys().collect::<Vec<_>>(), [&after.id]);
    assert!(replayed.kept[&after.id].contains("another history"), "{replayed:?}");
    assert!(replayed.report().iter().any(|l| l.contains(&after.id) && l.starts_with("warning")));
    assert_eq!(deny_list(&c), []);
    assert_eq!(codes(&send_back(&c, 3, vec![copy(&after)])), ["ok"]);
    assert_eq!(c.stored(&after.id).unwrap().payload, after.payload, "kept, as the operator was told");

    // a backup of the restored server has the effect of the old line already, and nothing is said of it
    let later = backup(&b);
    let (d, replayed) = restore_over(&b, &later);
    assert_eq!(replayed, Replayed { log: OldLog::Read, ..Default::default() });
    assert!(d.erased(&held.id) && d.erased(&after.id) && replayed.report().is_empty());

    // the line of another history or another server names a change this backup has
    type Change = fn(&mut HeldErase);
    let elsewhere: [(&str, Change); 3] = [
        ("another branch", |r| r.branch_id = "other".into()),
        ("another server", |r| r.instance_id = Some("other".into())),
        ("no server", |r| r.instance_id = None),
    ];
    for (to, change) in elsewhere {
        let misfit = line_of(&a, &held, change);
        write_log(&data(&a), &misfit);
        let (e, replayed) = restore_over(&a, &snapshot);
        assert_eq!(replayed.kept.keys().collect::<Vec<_>>(), [&held.id], "{to}");
        assert_eq!(e.stored(&held.id).unwrap().payload, held.payload, "{to}");
        // beside one that fits, it takes nothing back, and there is nothing to tell
        write_log(&data(&a), &format!("{misfit}{line}"));
        let (e, replayed) = restore_over(&a, &snapshot);
        assert!(replayed.kept.is_empty() && e.erased(&held.id), "{to}: {replayed:?}");
    }
}

/// §4.5: the need of a maintainer (`ident4m`) goes with the last remap that names one, and a restore from before that
/// takes it away again. Its tombstone says nothing of a maintainer, so a need that stayed would fail every backup.
/// `sound` compares.
#[test]
fn a_restore_drops_the_need_of_an_erased_maintainer() {
    use chorus_core::sync::CAP_IDENT4M;
    let _next = crate::held::enable_next_caps_for_test(&[CAP_IDENT4M]);
    let caps = [CAP_IDENT2, CAP_IDENT3, CAP_IDENT4, CAP_IDENT4M];
    let needs = |a: &Account| crate::accounts::needs(&a.f.s.db.read(Class::Other), &id(1)).unwrap();
    let a = on_disk();
    let held = a.held_remap(json!({"maintainer": member(3)}));
    assert_eq!(needs(&a), ["ident2", "ident3", "ident4m"]);
    let snapshot = backup(&a);
    assert_eq!(codes(&a.push_as(1, 2, &caps, vec![a.erase(&whole(&held))], false)), ["ok"]);
    assert!(a.erased(&held.id));
    assert_eq!(needs(&a), ["ident2", "ident3"]);
    sound(&a, "erased");

    let (b, replayed) = restore_over(&a, &snapshot);
    assert_eq!(replayed.deleted, std::slice::from_ref(&held.id));
    assert_eq!(needs(&b), ["ident2", "ident3"], "the replay forgets it as well");
    sound(&b, "replayed");
}

/// A line of `purge.log` about `o`, as the server that `change` describes would have written it.
fn line_of(a: &Account, o: &Op, change: impl Fn(&mut HeldErase)) -> String {
    let conn = a.f.s.db.read(Class::Other);
    let top: i64 = conn.query_row("SELECT max(seq) FROM op", [], |r| r.get(0)).unwrap();
    let mut record = HeldErase {
        run: format!("{:x}", rand::random::<u64>()),
        at: 1,
        account: id(1),
        op: o.id.clone(),
        seq: o.seq.unwrap(),
        group: vec![top + 7],
        instance_id: crate::backup::instance(&conn).unwrap(),
        branch_id: "legacy".into(),
        durable: false,
    };
    change(&mut record);
    format!("{}\n", record.line())
}

/// Whatever a line says, the change is judged on the backup's own log: only one that never applied, is held, and
/// that nothing is built on is deleted. Everything else keeps its content, and the operator is told.
#[test]
fn restore_replay_rejudges_and_refuses_applied() {
    fn as_it_is(_: &mut HeldErase) {}
    type Case = (&'static str, fn(&Account) -> Op, fn(&mut HeldErase), Option<&'static str>);
    let cases: &[Case] = &[
        ("one that may be", noted, as_it_is, None),
        ("a remap that may be", |a| a.held_remap(json!({})), as_it_is, None),
        (
            "applied by the person",
            |a| {
                let o = a.held_remap(json!({}));
                a.take(2, a.resolve(&whole(&o), "apply"));
                o
            },
            as_it_is,
            Some("already part of your history"),
        ),
        (
            "never held",
            |a| {
                let mut o = a.switch(4);
                o.payload["note"] = json!(SAID);
                a.take(2, o)
            },
            as_it_is,
            Some("already part of your history"),
        ),
        (
            "placed",
            |a| {
                let o = noted(a);
                a.take(2, a.placement(2, &lineage(&o)));
                o
            },
            as_it_is,
            Some("other changes depend on this one"),
        ),
        (
            "no ledger op",
            |a| a.take(2, a.op("member.set", 1, Some(member(4)), json!({"name": SAID}))),
            as_it_is,
            Some(""),
        ),
        ("another account's", noted, |r| r.account = id(9), Some("another change")),
        ("another seq", noted, |r| r.seq = 1, Some("another change")),
        ("deleted before the backup", noted, |r| r.group = vec![1], Some("disagree")),
        ("deleted by nothing", noted, |r| r.group = vec![], Some("disagree")),
    ];
    // a change the backup should have, by its seq, and doesn't: no copy of it is refused for that
    let a = on_disk();
    let o = noted(&a);
    let snapshot = backup(&a);
    let old = a.dir.0.join("old");
    std::fs::create_dir(&old).unwrap();
    let unknown = Op { id: new_id(9_999, [7; 10]), ..o };
    write_log(&old, &line_of(&a, &unknown, as_it_is));
    let (b, replayed) = restore(&a, &snapshot, Some(&old));
    assert!(replayed.kept[&unknown.id].contains("should have it"), "{replayed:?}");
    assert_eq!(deny_list(&b), []);

    for (how, make, change, refused) in cases {
        let a = on_disk();
        let o = make(&a);
        let snapshot = backup(&a);
        // (without the old database, which would say that it has the change)
        let old = a.dir.0.join("old");
        std::fs::create_dir(&old).unwrap();
        write_log(&old, &line_of(&a, &o, change));
        let (b, replayed) = restore(&a, &snapshot, Some(&old));
        match refused {
            None => {
                assert_eq!(replayed.deleted, std::slice::from_ref(&o.id), "{how}: {replayed:?}");
                assert!(b.erased(&o.id), "{how}");
                sound(&b, how);
            }
            Some(why) => {
                assert!(replayed.deleted.is_empty() && replayed.denied.is_empty(), "{how}: {replayed:?}");
                assert!(replayed.kept[&o.id].contains(why), "{how}: {replayed:?}");
                assert!(replayed.report().iter().any(|l| l.contains(&o.id) && l.contains("kept")), "{how}");
                assert_eq!(b.stored(&o.id).unwrap().payload, o.payload, "{how}");
                backup(&b);
            }
        }
        assert!(!b.ledger().quarantined, "{how}");
    }
}

/// The ledger of the backup can't be trusted, or this build can't judge: nothing is deleted.
#[test]
fn a_replay_that_cannot_judge_keeps_the_content() {
    let a = on_disk();
    let held = noted(&a);
    let snapshot = backup(&a);
    delete(&a, &held);
    let cfg = |data_dir: PathBuf| {
        let mut cfg = Config::default();
        cfg.server.data_dir = data_dir;
        cfg
    };
    {
        // as a release that doesn't run held review
        let _off = crate::held::disable_ident3_for_test();
        let into = a.dir.0.join("off");
        std::fs::create_dir(&into).unwrap();
        std::fs::copy(snapshot.join("chorus.db"), cfg(into.clone()).db_path()).unwrap();
        let conn = Connection::open(cfg(into.clone()).db_path()).unwrap();
        let replayed = crate::purge::replay_held_erases(&conn, &data(&a), &into).unwrap();
        assert!(replayed.kept[&held.id].contains("not enabled"), "{replayed:?}");
        assert_eq!(crate::oplog::by_id(&conn, &held.id).unwrap().unwrap().payload, held.payload);
    }
    // an earlier restore of the same history: what the backup of that has from before it can't be erased
    let (b, _) = restore(&a, &snapshot, None);
    let second = backup(&b);
    let branch = crate::backup::branch(&b.f.s.db.read(Class::Other)).unwrap();
    let old = b.dir.0.join("old");
    std::fs::create_dir(&old).unwrap();
    write_log(&old, &line_of(&b, &held, |r| r.branch_id = branch.clone()));
    let (c, replayed) = restore(&b, &second, Some(&old));
    assert!(replayed.kept[&held.id].contains("came back from a backup"), "{replayed:?}");
    assert_eq!(c.stored(&held.id).unwrap().payload, held.payload);
}

/// The change was made and deleted after the backup: the restored log has neither, and no copy of it is taken
/// again, whoever sends it, how and when. Its tombstone is stored in its place, and everybody is sent that.
#[test]
fn restore_replay_erase_of_op_after_snapshot() {
    type Send = fn(&Account, &Op) -> Vec<AckResult>;
    let ways: &[(&str, Send)] = &[
        ("a tablet's restore copy", |a, o| send_back(a, 3, vec![copy(o)])),
        ("a restore copy without a stamp", |a, o| {
            send_back(
                a,
                3,
                vec![Op { account_id: None, device_id: None, occurred_at: None, received_at: None, ..copy(o) }],
            )
        }),
        ("its first push again, the ack was lost", |a, o| {
            a.push(3, vec![Op { account_id: None, device_id: None, occurred_at: None, received_at: None, ..copy(o) }])
        }),
        ("a copy after the window closed", |a, o| {
            crate::reconcile::close(&a.f.s.db.write(Class::Other)).unwrap();
            send_back(a, 3, vec![copy(o)])
        }),
        ("the first device's tombstone", |a, o| send_back(a, 2, vec![marked(o)])),
        ("a tombstone after the window closed", |a, o| {
            crate::reconcile::close(&a.f.s.db.write(Class::Other)).unwrap();
            send_back(a, 2, vec![marked(o)])
        }),
        ("an operator's tombstone", |a, o| send_back(a, 3, vec![Op { payload: json!({"purged": true}), ..copy(o) }])),
        ("a device below the account's level", |a, o| a.push_as(1, 3, &[], vec![copy(o)], true)),
    ];
    for (how, send) in ways {
        let a = on_disk();
        let snapshot = backup(&a);
        let held = noted(&a);
        let erase = delete(&a, &held);
        let (mut b, replayed) = restore_over(&a, &snapshot);
        assert_eq!((&replayed.deleted, &replayed.denied), (&vec![], &vec![held.id.clone()]), "{how}");
        assert!(replayed.kept.is_empty() && b.stored(&held.id).is_none(), "{how}");
        let listed = [(format!("held_erase_deny:{}", held.id), id(1))];
        assert_eq!(deny_list(&b), listed, "{how}: ids only");
        if *how == ways[0].0 {
            // it stays on the list over the next restore, whose backup knows of the deletion: nothing to tell
            let (c, replayed) = restore_over(&b, &backup(&b));
            assert_eq!(replayed, Replayed { log: OldLog::Read, ..Default::default() });
            assert_eq!(deny_list(&c), listed);
        }

        told(&mut b);
        assert_eq!(codes(&send(&b, &held)), ["ok"], "{how}");
        assert!(b.erased(&held.id), "{how}: the tombstone, not the content");
        let conn = b.f.s.db.read(Class::Other);
        let [unproven, notes]: [i64; 2] = conn
            .query_row("SELECT unproven, (SELECT count(*) FROM notification) FROM op WHERE id = ?1", [&held.id], |r| {
                Ok([r.get(0)?, r.get(1)?])
            })
            .unwrap();
        assert_eq!([unproven, notes], [1, 0], "{how}: a copy from before, and nobody is told anything");
        drop(conn);
        let sent = told(&mut b);
        assert!(sent.iter().any(|s| s.contains(&held.id)), "{how}: the other devices are told");
        assert!(sent.iter().all(|s| !s.contains(SAID)), "{how}: {sent:?}");

        // the decision comes back too, and another device's own one, and nothing happens a second time
        assert_eq!(codes(&send_back(&b, 2, vec![copy(&erase)])), ["ok"], "{how}");
        assert_eq!(b.codes(3, vec![b.erase(&lineage(&held))]), ["ok"], "{how}");
        assert_eq!(codes(&send(&b, &held)), ["ok"], "{how}: again");
        assert_eq!(b.log().len(), 1, "{how}");
        assert_eq!(b.codes(3, vec![b.placement(2, &lineage(&held))]), [ALREADY_ERASED], "{how}");
        sound(&b, how);
    }
}

/// The decision, or a placement, comes before any copy of the change: the record answers for it.
#[test]
fn what_names_a_change_on_the_deny_list_is_answered_by_the_record() {
    let a = on_disk();
    let snapshot = backup(&a);
    let held = noted(&a);
    let erase = delete(&a, &held);
    let (b, _) = restore_over(&a, &snapshot);
    assert_eq!(b.codes(3, vec![b.placement(2, &lineage(&held))]), [ALREADY_ERASED]);
    assert_eq!(codes(&send_back(&b, 2, vec![copy(&erase)])), ["ok"], "kept as a decision about what is gone");
    assert_eq!(b.codes(3, vec![b.erase(&lineage(&held))]), ["ok"], "a second device's, made now");
    // another account learns nothing: neither that it is on the record, nor by taking its id
    let theirs = |o: Op| Op { scope: format!("account:{}", id(9)), ..o };
    let no = b.push_as(9, 4, &CAPS, vec![theirs(b.erase(&lineage(&held)))], false);
    assert_eq!(message(&no[0]), NO_SUCH_CHANGE);
    // and then the change itself, after its decision
    assert_eq!(codes(&send_back(&b, 3, vec![copy(&held)])), ["ok"]);
    assert!(b.erased(&held.id));
    sound(&b, "the decision first");
}

/// The first device sends its decision back about a change that the replay deleted already.
#[test]
fn repushed_erase_on_marked_op_is_noop_ack() {
    let a = on_disk();
    let held = noted(&a);
    let snapshot = backup(&a);
    let erase = delete(&a, &held);
    let (b, _) = restore_over(&a, &snapshot);
    let state = |b: &Account| (b.log(), b.stored(&held.id).unwrap(), b.ledger().items.len());
    let before = state(&b);
    let first = send_back(&b, 2, vec![marked(&held), copy(&erase)]);
    assert_eq!(codes(&first), ["ok", "ok"]);
    assert_eq!(b.stored(&erase.id).unwrap().payload, erase.payload, "kept");
    assert_eq!(state(&b), before);
    assert_eq!(send_back(&b, 3, vec![copy(&held), copy(&erase)]), first, "and so the second device's");
    assert_eq!(state(&b), before);
    sound(&b, "sent back");
}

/// The server's own record does not name the change: one device's word deletes nothing. Its tombstone never
/// becomes the record, and what another device still has is taken.
#[test]
fn a_tombstone_that_is_not_on_record_is_refused_and_the_content_is_taken() {
    let a = on_disk();
    let present = noted(&a);
    let snapshot = backup(&a);
    let made_later = noted(&a);
    let erases = [delete(&a, &present), delete(&a, &made_later)];
    let (b, replayed) = restore(&a, &snapshot, None);
    assert_eq!(replayed, Replayed::default());
    assert!(replayed.report().iter().any(|l| l.contains("--old-data")), "the operator is told");
    assert!(!data(&b).join("purge.log").exists());
    for restore_window in [true, false] {
        if !restore_window {
            crate::reconcile::close(&b.f.s.db.write(Class::Other)).unwrap();
        }
        let ops = vec![marked(&present), marked(&made_later), copy(&erases[0]), copy(&erases[1])];
        let answers = send_back(&b, 2, ops);
        assert_eq!(codes(&answers[..1]), ["ok"], "the server has it: its content goes to the device");
        assert!(answers[1..].iter().all(|r| r.error.as_ref().is_some_and(|e| !e.retry)), "{answers:?}");
        assert_eq!(message(&answers[2]), NOT_DELETED_HERE);
        assert_eq!(message(&answers[3]), NO_SUCH_CHANGE);
        assert_eq!(b.stored(&present.id).unwrap().payload, present.payload);
        assert!(b.stored(&made_later.id).is_none());
    }
    crate::reconcile::start(&b.f.s.db.write(Class::Other), crate::now_ms()).unwrap();
    assert_eq!(codes(&send_back(&b, 3, vec![copy(&made_later)])), ["ok"]);
    assert_eq!(b.stored(&made_later.id).unwrap().payload, made_later.payload);

    // Both came back from a backup or from a device, so neither can be deleted for good any more: this is told as
    // what it is, and each can be set aside.
    for held in [&present, &made_later] {
        let no = b.push(2, vec![b.erase(&lineage(held))]);
        assert_eq!(codes(&no), ["forbidden"]);
        assert!(message(&no[0]).contains("it came back from a backup"), "{no:?}");
        assert!(!b.erased(&held.id));
        assert_eq!(b.codes(2, vec![b.resolve(&lineage(held), "discard")]), ["ok"]);
    }
    backup(&b);
}

/// Every state a `purge.log` can be in. The restore goes through in each, and says what it could not know.
#[test]
fn a_purge_log_that_is_missing_torn_older_or_newer() {
    let made = || {
        let a = on_disk();
        let (one, two) = (noted(&a), noted(&a));
        let snapshot = backup(&a);
        delete(&a, &one);
        (a, one, two, snapshot)
    };
    let warned = |r: &Replayed, what: &str| r.report().iter().any(|l| l.starts_with("warning") && l.contains(what));

    // missing: the database may still have records that were to go into it
    let (a, one, two, snapshot) = made();
    delete(&a, &two);
    std::fs::remove_file(data(&a).join("purge.log")).unwrap();
    let (b, replayed) = restore_over(&a, &snapshot);
    let named = BTreeSet::from([one.id.clone(), two.id.clone()]);
    assert_eq!(replayed, Replayed { log: OldLog::Missing, uncovered: named, ..Default::default() });
    assert!(warned(&replayed, "no purge.log"));
    assert!(!b.erased(&one.id) && !b.erased(&two.id));

    // torn: what is whole counts
    let (a, one, two, snapshot) = made();
    let whole = log_text(&data(&a));
    delete(&a, &two);
    let text = log_text(&data(&a));
    write_log(&data(&a), &text[..whole.len() + 40]);
    let (b, replayed) = restore_over(&a, &snapshot);
    assert_eq!((&replayed.deleted, replayed.unreadable), (&vec![one.id.clone()], 1));
    assert!(warned(&replayed, "1 damaged line"));
    assert!(b.erased(&one.id) && !b.erased(&two.id));
    // a line that is JSON, but not this one's shape
    let (a, one, _, snapshot) = made();
    write_log(&data(&a), &log_text(&data(&a)).replace("\"seq\":", "\"sec\":"));
    let (b, replayed) = restore_over(&a, &snapshot);
    assert_eq!((replayed.deleted.len(), replayed.unreadable, b.erased(&one.id)), (0, 1, false));

    // older than the database: the deletion was committed, and its line was still to be written
    let (a, one, two, snapshot) = made();
    crashes_after(21);
    delete(&a, &two);
    crashes_after(0);
    assert_eq!(a.log().len(), 1);
    let (b, replayed) = restore_over(&a, &snapshot);
    assert_eq!(replayed.deleted, [one.id.clone(), two.id.clone()]);
    assert!(b.erased(&two.id) && replayed.kept.is_empty());
    assert_eq!(b.log().len(), 2, "and now it is in it: {:?}", b.log());
    assert_eq!(a.log().len(), 1, "the old directory is only read");

    // newer than the database it is beside, which somebody put back by other means: that has the last word
    let (a, one, _, snapshot) = made();
    let old = a.dir.0.join("old");
    std::fs::create_dir(&old).unwrap();
    std::fs::copy(snapshot.join("chorus.db"), old.join("chorus.db")).unwrap();
    write_log(&old, &log_text(&data(&a)));
    let (b, replayed) = restore(&a, &snapshot, Some(&old));
    assert!(replayed.kept[&one.id].contains("older than the log") && !b.erased(&one.id), "{replayed:?}");
    assert!(warned(&replayed, &one.id));

    // the database that is replaced is gone, or can't be read: the log alone says it
    for damaged in [false, true] {
        let old = a.dir.0.join(format!("old-{damaged}"));
        std::fs::create_dir(&old).unwrap();
        if damaged {
            std::fs::write(old.join("chorus.db"), "no database at all").unwrap();
        }
        write_log(&old, &log_text(&data(&a)));
        let (b, replayed) = restore(&a, &snapshot, Some(&old));
        assert!(b.erased(&one.id) && replayed.deleted == [one.id.clone()], "{damaged}: {replayed:?}");
    }

    // the operator named a directory that is not there: nothing is restored
    let into = a.dir.0.join("nothing");
    let gone = crate::backup::restore_over(&snapshot, &into, Some(&a.dir.0.join("no such")));
    assert!(gone.unwrap_err().to_string().contains("does not exist") && !into.exists());
}

/// Held review was never on: a restore with the old directory writes what one without writes, and a push is
/// answered as before.
#[test]
fn a_restore_without_held_review_differs_in_nothing() {
    let off = crate::held::disable_ident3_for_test();
    let dir = Dir::new();
    let mut cfg = Config::default();
    cfg.server.data_dir = dir.0.join("data");
    std::fs::create_dir_all(&cfg.server.data_dir).unwrap();
    let conn = {
        let lock = crate::server_lock::ServerLock::hold(&cfg).unwrap();
        crate::open_for_server(&cfg, &lock).unwrap()
    };
    let f = Fixture::on(conn, cfg, &[1, 9], &[(1, 2), (1, 3), (9, 4)]);
    let a = Account { f, next: Cell::new(100), _ident3: Some(off), dir };
    assert!(!crate::held::is_enabled());
    a.take(2, a.op("member.create", 1, Some(member(1)), json!({"name": "m"})));
    let snapshot = backup(&a);
    let later = a.take(2, a.switch(1));
    let cli = "{\"run\":\"cli\",\"at\":1,\"asked\":\"op x\",\"ops\":[\"x\"],\"blobs_deleted\":[]}\n";
    write_log(&data(&a), cli);
    let mut answers = Vec::new();
    for old in [None, Some(data(&a))] {
        let (b, replayed) = restore(&a, &snapshot, old.as_deref());
        assert!(replayed.deleted.is_empty() && replayed.denied.is_empty() && replayed.kept.is_empty());
        assert_eq!(deny_list(&b), []);
        let keys: Vec<String> =
            b.f.s
                .db
                .read(Class::Other)
                .prepare("SELECT key FROM server_meta ORDER BY key")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
        let sent = send_back(&b, 3, vec![copy(&later), marked(&b.switch(1))]);
        assert_eq!(b.stored(&later.id).unwrap().payload, later.payload);
        assert_eq!(codes(&sent), ["ok", "forbidden"]);
        answers.push((keys, sent.into_iter().map(|r| (r.seq, r.error.map(|e| e.code))).collect::<Vec<_>>()));
    }
    assert_eq!(answers[0], answers[1]);
}

/// The one door into the log knows the record too, so that no path that forgets to ask brings the content back.
#[test]
fn the_log_takes_nothing_but_the_tombstone_of_a_change_on_record() {
    let a = on_disk();
    let snapshot = backup(&a);
    let held = noted(&a);
    delete(&a, &held);
    let (b, _) = restore_over(&a, &snapshot);
    let conn = b.f.s.db.write(Class::Other);
    let insert = |o: &Op| crate::oplog::insert(&conn, o, false, true);
    assert!(insert(&held).unwrap_err().to_string().contains("deleted for good"));
    let other = Op { id: new_id(1, [1; 10]), ..marked(&held) };
    assert!(insert(&other).unwrap_err().to_string().contains("tombstone"));
    assert!(insert(&marked(&held)).is_ok());
}

/// An account that is not in the backup comes back from its own export: what is on record as deleted comes as its
/// tombstone, whatever the export has.
#[test]
fn an_import_brings_the_tombstone_of_a_change_on_record() {
    let a = on_disk();
    let (deleted, kept) = (noted(&a), noted(&a));
    let mut cfg = Config::default();
    cfg.server.data_dir = a.dir.0.join("exported");
    let conn = a.f.s.db.read(Class::Other);
    crate::export_job::build(&cfg, &conn, "job1", &id(1), crate::now_ms(), &mut |_| true).unwrap();
    let zip = crate::export_job::dir(&cfg).join("job1.zip");
    let mut empty = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut empty).unwrap();
    crate::db::rotate_generation(&empty).unwrap();
    crate::db::set_meta(&empty, &format!("held_erase_deny:{}", deleted.id), &id(1)).unwrap();
    crate::import::import_account(&cfg, &mut empty, &zip, &Default::default(), crate::now_ms()).unwrap();
    let payload = |o: &Op| crate::oplog::by_id(&empty, &o.id).unwrap().unwrap().payload;
    assert_eq!(payload(&deleted), chorus_core::op::held_erased_payload());
    assert_eq!(payload(&kept), kept.payload);
}

/// A log that ends early, or is from between two deletions, looks whole. What is replaced knows better: each
/// deletion there that the restored copy does not have is named. Without a warning both agree.
#[test]
fn a_deletion_that_the_log_lacks_is_told() {
    let a = on_disk();
    let (one, two) = (noted(&a), noted(&a));
    let snapshot = backup(&a);
    let three = noted(&a);
    delete(&a, &one);
    let early = log_text(&data(&a));
    delete(&a, &two);
    delete(&a, &three);
    let whole = log_text(&data(&a));
    let warnings = |r: &Replayed| r.report().into_iter().filter(|l| l.starts_with("warning")).collect::<Vec<_>>();
    let ids = |of: &[&Op]| of.iter().map(|o| o.id.clone()).collect::<BTreeSet<_>>();

    let (b, replayed) = restore_over(&a, &snapshot);
    assert_eq!((warnings(&replayed), replayed.uncovered.len()), (vec![], 0), "{replayed:?}");
    for (log, lacks) in [(early.as_str(), vec![&two, &three]), ("", vec![&one, &two, &three])] {
        // the server itself, and one restored before that has some of them on its deny-list only
        for old in [&a, &b] {
            write_log(&data(old), log);
            let (c, replayed) = restore_over(old, &snapshot);
            assert_eq!(replayed.uncovered, ids(&lacks), "{log}");
            let said = warnings(&replayed);
            assert!(said.len() == 1 && lacks.iter().all(|o| said[0].contains(&o.id)), "{said:?}");
            assert_eq!(c.stored(&two.id).unwrap().payload, two.payload, "the content stays");
            assert!(c.stored(&three.id).is_none() && deny_list(&c).is_empty());
        }
    }
    // what a line names and does not fit is told once, with the reason
    write_log(&data(&a), &format!("{early}{}", line_of(&a, &two, |r| r.branch_id = "other".into())));
    let (_, replayed) = restore_over(&a, &snapshot);
    assert_eq!((replayed.uncovered, replayed.kept.len()), (ids(&[&three]), 1));
    write_log(&data(&a), &whole);
    assert_eq!(warnings(&restore_over(&a, &snapshot).1), Vec::<String>::new());
}

/// Whether the log is whole can only be told by the database it is beside. One that is no help is a warning, and
/// what the log says still counts.
#[test]
fn an_old_database_that_says_nothing_is_told() {
    let a = on_disk();
    let (one, two) = (noted(&a), noted(&a));
    let snapshot = backup(&a);
    delete(&a, &one);
    let log = log_text(&data(&a));
    delete(&a, &two);
    let now = backup(&a);
    let meta = |key: &'static str, value: &'static str| {
        move |db: &Path| {
            std::fs::copy(now.join("chorus.db"), db).unwrap();
            crate::db::set_meta(&Connection::open(db).unwrap(), key, value).unwrap();
        }
    };
    type Make = Box<dyn Fn(&Path)>;
    let cases: [(&str, Make, bool); 5] = [
        ("missing", Box::new(|_| {}), false),
        ("no database", Box::new(|db| std::fs::write(db, "no database at all").unwrap()), false),
        ("another server's", Box::new(meta.clone()("instance_id", "other")), false),
        ("no server's", Box::new(meta.clone()("instance_id", "")), false),
        ("its waiting records can't be read", Box::new(meta("held_erase_audit", "[{")), true),
    ];
    for (how, make, compared) in cases {
        let old = a.dir.0.join(format!("old-{:x}", rand::random::<u64>()));
        std::fs::create_dir(&old).unwrap();
        make(&old.join("chorus.db"));
        write_log(&old, &log);
        let (b, replayed) = restore(&a, &snapshot, Some(&old));
        assert!(replayed.unchecked.is_some(), "{how}: {replayed:?}");
        let said = replayed.report();
        assert!(said.iter().any(|l| l.starts_with("warning") && l.contains("purge.log is whole")), "{how}: {said:?}");
        assert_eq!(replayed.deleted, std::slice::from_ref(&one.id), "{how}");
        assert_eq!(b.stored(&two.id).unwrap().payload, two.payload, "{how}");
        assert_eq!(replayed.uncovered.contains(&two.id), compared, "{how}: what can be read is compared");
    }
}

/// A line counts only as it was written: one changed character, and it names nothing. What is no held line and not
/// clearly an operator's is damaged too.
#[test]
fn a_line_that_was_changed_counts_as_damaged() {
    let a = on_disk();
    let (x, y) = (noted(&a), noted(&a));
    let snapshot = backup(&a);
    let later = noted(&a);
    delete(&a, &x);
    let line = log_text(&data(&a));
    let without = |key: &str| {
        let mut line: serde_json::Value = serde_json::from_str(&line).unwrap();
        line.as_object_mut().unwrap().remove(key);
        line.to_string()
    };
    let digit = |n: &str| format!("{}{}", &n[..n.len() - 1], if n.ends_with('7') { '6' } else { '7' });
    let group = |l: &str| l.split("\"group\":[").nth(1).unwrap().split(']').next().unwrap().to_string();
    let operator = |more: &str| format!("{{\"at\":1,\"asked\":\"op x\",\"ops\":[\"x\"]{more}}}");
    let cases = [
        ("it names another change", line.replace(&x.id, &y.id), 1),
        ("one that nobody has", line.replace(&x.id, &digit(&x.id)), 1),
        ("one from after the backup", line.replace(&x.id, &later.id), 1),
        ("other seqs", line.replace(&group(&line), &digit(&group(&line))), 1),
        ("no checksum", without("sum"), 1),
        ("a key is damaged", line.replace("held_change", "held_changf"), 1),
        ("a key is gone", without("held_change"), 1),
        (
            "only what an operator's has",
            operator(&format!(",\"run\":\"{}\"", "r")).replace("op x", "delete a held change for good"),
            1,
        ),
        ("one key too many", line.replacen('{', "{\"note\":1,", 1), 1),
        ("an operator's with one too many", operator(",\"blobs_delete\":[]"), 1),
        ("an operator's whose ops are none", operator("").replace("[\"x\"]", "\"x\""), 1),
        ("no object", "null".into(), 1),
        ("nothing in it", "{}".into(), 1),
        ("an operator's", operator(",\"run\":\"r\",\"blobs_deleted\":[]"), 0),
        ("an operator's from before runs had ids", operator(",\"blobs_deleted\":[\"h\"]"), 0),
    ];
    for (how, text, damaged) in cases {
        let old = a.dir.0.join(format!("old-{:x}", rand::random::<u64>()));
        std::fs::create_dir(&old).unwrap();
        write_log(&old, &format!("{}\n", text.trim_end()));
        let (b, replayed) = restore(&a, &snapshot, Some(&old));
        assert_eq!(replayed.unreadable, damaged, "{how}: {replayed:?}");
        assert!(replayed.deleted.is_empty() && replayed.denied.is_empty(), "{how}: {replayed:?}");
        assert!([&x, &y].iter().all(|o| b.stored(&o.id).unwrap().payload == o.payload), "{how}");
        assert_eq!(deny_list(&b), [], "{how}");
    }
}

/// A line that is damaged keeps the id of its run. The whole one is written all the same, and the next restore of
/// this backup finds it.
#[test]
fn a_damaged_line_does_not_stand_for_the_whole_one() {
    let a = on_disk();
    let one = noted(&a);
    let snapshot = backup(&a);
    crashes_after(21);
    delete(&a, &one);
    crashes_after(0);
    let waits = crate::purge::held_erases_unlogged(&a.f.s.db.read(Class::Other)).unwrap();
    write_log(&data(&a), &format!("{}\n", waits[0].line().replace(&one.id, "no-such-op")));
    let (b, replayed) = restore_over(&a, &snapshot);
    assert_eq!((&replayed.deleted, replayed.unreadable), (&vec![one.id.clone()], 1));
    assert_eq!(b.log().len(), 2);
    let (_, replayed) = restore_over(&b, &snapshot);
    assert_eq!((&replayed.deleted, replayed.unreadable), (&vec![one.id.clone()], 1), "by the line alone");
}

/// An account is answered about another's change as about one that nobody has: it can't ask what is on the record.
#[test]
fn another_account_cannot_ask_the_record() {
    let a = on_disk();
    let snapshot = backup(&a);
    let held = noted(&a);
    let erase = delete(&a, &held);
    let (b, _) = restore_over(&a, &snapshot);
    let unknown = new_id(9_998, [7; 10]);
    let bare = |o: Op| Op { account_id: None, device_id: None, occurred_at: None, received_at: None, ..o };
    let ways: [(&str, Op); 6] = [
        ("its tombstone", marked(&held)),
        ("its content", copy(&held)),
        ("an operator's tombstone", Op { payload: json!({"purged": true}), ..copy(&held) }),
        ("no payload of its kind", Op { payload: json!({"x": 1}), ..copy(&held) }),
        ("another kind", Op { kind: "member.set".into(), entity_id: Some(member(1)), ..copy(&held) }),
        ("a decision about it", copy(&erase)),
    ];
    for (how, o) in ways {
        for restore in [false, true] {
            for o in [o.clone(), bare(o.clone())] {
                let said = |target: &str| {
                    let id = if o.id == held.id { target.to_string() } else { o.id.clone() };
                    let payload = o.payload.to_string().replace(&held.id, target);
                    let o = Op { id, payload: serde_json::from_str(&payload).unwrap(), ..o.clone() };
                    let answers = b.push_as(9, 4, &CAPS, vec![o], restore);
                    serde_json::to_string(&answers).unwrap().replace(target, "<id>")
                };
                assert_eq!(said(&held.id), said(&unknown), "{how}, restore: {restore}");
                assert!(b.stored(&held.id).is_none() && b.stored(&unknown).is_none(), "{how}");
            }
        }
    }
}

/// An operator's own purges are not done again. Those the backup doesn't have are named, by run.
#[test]
fn the_operators_purges_that_the_backup_lacks_are_named() {
    let a = on_disk();
    let [early, shown, waiting] = [1, 2, 3].map(|_| noted(&a));
    let purge = |o: &Op| {
        let target = crate::purge::Target::Op(o.id.clone());
        crate::purge::run(&a.f.s.cfg, &mut a.f.s.db.write(Class::Other), &target, "op")
    };
    purge(&early).unwrap();
    let snapshot = backup(&a);
    purge(&shown).unwrap();
    let old_line = json!({"at": 77, "asked": "op", "ops": ["made-later"], "blobs_deleted": []});
    write_log(&data(&a), &format!("{}{old_line}\n", log_text(&data(&a))));
    crashes_after(1);
    assert!(purge(&waiting).is_err(), "its line is still to be written");
    crashes_after(0);
    let run = serde_json::from_str::<serde_json::Value>(&a.log()[1]).unwrap()["run"].as_str().unwrap().to_string();
    let conn = a.f.s.db.read(Class::Other);
    let pending: String = conn
        .query_row("SELECT value ->> 'run' FROM server_meta WHERE key = 'purge_pending'", [], |r| r.get(0))
        .unwrap();
    drop(conn);
    let (b, replayed) = restore_over(&a, &snapshot);
    assert_eq!(replayed.operator, [run.clone(), "at 77".to_string(), pending.clone()]);
    let said = replayed.report();
    let line = said.iter().find(|l| l.contains("3 of the operator's own purges")).unwrap_or_else(|| panic!("{said:?}"));
    assert!(line.starts_with("warning") && [&run, &pending].iter().all(|r| line.contains(*r)), "{line}");
    assert_eq!(b.stored(&shown.id).unwrap().payload, shown.payload, "named, not done again");
    // the unfinished one has a record now, which is not that of a finished one and says nothing of the content
    assert_eq!(replayed.unfinished, std::slice::from_ref(&pending));
    assert!(said.iter().any(|l| l.contains("unfinished_run") && l.contains(&pending)), "{said:?}");
    let recorded = |a: &Account| {
        let log = log_text(&data(a));
        let line = log.lines().find(|l| l.contains(&pending)).unwrap_or_else(|| panic!("{log}")).to_string();
        assert!(!log.contains(SAID));
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    };
    let record = recorded(&b);
    assert_eq!((&record["unfinished_run"], &record["to_purge"]), (&json!(pending), &json!([waiting.id])));
    assert!(record.get("run").is_none() && record.get("ops").is_none() && record.get("asked").is_none());
    // restored again, now over the first restored directory: it is still known, and once
    let (c, again) = restore_over(&b, &snapshot);
    assert_eq!((again.operator.clone(), again.unfinished.clone()), (replayed.operator.clone(), vec![pending.clone()]));
    assert_eq!((again.unreadable, recorded(&c)), (0, record));
    assert_eq!(log_text(&data(&c)), log_text(&data(&b)));
    // over a directory where it was finished since, both lines stand and it is named as any other
    let finished = json!({"run": pending, "at": 1, "asked": "op", "ops": [waiting.id], "blobs_deleted": []});
    write_log(&data(&c), &format!("{}{finished}\n", log_text(&data(&c))));
    let (_, last) = restore_over(&c, &snapshot);
    assert_eq!((last.operator.len(), last.unfinished.len(), last.unreadable), (3, 0, 0));
    assert!(last.operator.contains(&pending));
    // the backup has them all: nothing to name
    crate::purge::finish_pending(&a.f.s.cfg, &a.f.s.db.write(Class::Other)).unwrap();
    write_log(&data(&a), &log_text(&data(&a)).replace(&format!("{old_line}\n"), ""));
    let (_, replayed) = restore_over(&a, &backup(&a));
    assert_eq!(replayed, Replayed { log: OldLog::Read, ..Default::default() });
}

/// One that stopped after its line was written is finished: the restore writes no other line.
#[test]
fn a_purge_that_has_its_line_is_not_recorded_as_unfinished() {
    let a = on_disk();
    let one = noted(&a);
    let snapshot = backup(&a);
    let target = crate::purge::Target::Op(one.id.clone());
    crashes_after(5);
    let stopped = crate::purge::run(&a.f.s.cfg, &mut a.f.s.db.write(Class::Other), &target, "op");
    crashes_after(0);
    assert!(stopped.is_err());
    assert!(crate::db::meta(&a.f.s.db.read(Class::Other), "purge_pending").unwrap().is_some(), "precondition");
    assert_eq!(a.log().len(), 1, "precondition");
    let (b, replayed) = restore_over(&a, &snapshot);
    assert_eq!((replayed.operator.len(), replayed.unfinished.len()), (1, 0));
    assert_eq!(b.log(), a.log());
}

/// What the operator is told is also in the restored directory before that has its name, so a stop just after
/// can't take it back.
#[test]
fn what_a_restore_says_stays_beside_the_data() {
    let a = on_disk();
    let one = noted(&a);
    let snapshot = backup(&a);
    delete(&a, &one);
    write_log(&data(&a), "");
    for old in [None, Some(data(&a))] {
        let (b, replayed) = restore(&a, &snapshot, old.as_deref());
        let kept = std::fs::read_to_string(data(&b).join("restore-report.txt")).unwrap();
        assert_eq!(kept.lines().collect::<Vec<_>>(), replayed.report());
        assert_eq!(kept.contains(&one.id), old.is_some());
        assert!(!kept.contains(SAID));
    }
}
