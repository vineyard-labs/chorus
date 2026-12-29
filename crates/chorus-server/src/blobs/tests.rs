use super::*;

/// The expiry sweep's cursor is process-wide (as it is in the server, which has one sweep), and
/// cargo runs these tests in parallel threads: a test whose sweep moves it would make another
/// test's next pass start part way through its own rows (GLM's review, finding 2). Every test that
/// sweeps holds this for its whole sequence, starting from an empty cursor.
fn sweep_lock() -> std::sync::MutexGuard<'static, ()> {
    static SWEEPS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = SWEEPS.lock().unwrap_or_else(|e| e.into_inner());
    *EXPIRY_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *CLEANUP_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
    guard
}

/// Round 4 finding 2 (D-098, D-443): an attachment on a reply in a thread under a purged public
/// parent is still readable. `can_read` delegates to `CurrentView::message`, which must follow
/// the parent's tombstone rather than treating the missing row as invisible.
#[test]
fn an_attachment_on_a_reply_under_a_purged_public_parent_stays_readable() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    let now = 1_790_000_000_000i64;
    let a = "0192f8c2-0000-7000-8000-0000000000a1";
    let b = "0192f8c2-0000-7000-8000-0000000000b2";
    let space = "0192f8c2-0000-7000-8000-0000000000d1";
    let general = "0192f8c2-0000-7000-8000-0000000000c1";
    let thread = "0192f8c2-0000-7000-8000-0000000000c2";
    let parent = "0192f8c2-0000-7000-8000-000000000301";
    let reply = "0192f8c2-0000-7000-8000-000000000302";
    let attachment = "0192f8c2-0000-7000-8000-000000000401";
    let hash = format!("{:x}", Sha256::digest(b"purged-parent-attachment"));
    for who in [a, b] {
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
        conn.execute(
            "INSERT INTO scope_access(account_id,scope) VALUES (?1,?2)",
            params![who, format!("space:{space}")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO space_member(space_id,account_id,role,joined_hlc) VALUES (?1,?2,'admin','0000000000000001')",
            params![space, who],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO space(id,kind,owner_account_id,name,created_at) VALUES (?1,'shared',?2,'S',0)",
        params![space, a],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO channel(id,space_id,kind,name,created_at) VALUES (?1,?2,'text','general',0)",
        params![general, space],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO channel(id,space_id,kind,name,parent_message_id,created_at) VALUES (?1,?2,'thread','t',?3,0)",
        params![thread, space, parent],
    )
    .unwrap();
    // the purged parent: no message row, a structured tombstone with where and who could see it
    conn.execute(
        "INSERT INTO op(seq,id,scope,kind,entity_id,payload,v,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at,status)
         VALUES (1,'0192f8c2-0000-7000-8000-000000000501',?1,'message.send',?2,?3,1,'0000000000000001',?4,'d',?5,?5,0,?5,'applied')",
        params![
            format!("space:{space}"),
            parent,
            format!("{{\"purged\":true,\"channel_id\":\"{general}\",\"visibility\":{{\"mode\":\"all\"}}}}"),
            a,
            now
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO message(id,channel_id,account_id,occurred_at,received_at,text) VALUES (?1,?2,?3,?4,?4,'reply')",
        params![reply, thread, a, now],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete) VALUES (?1,5,'text/plain',0,?2,5,1)",
        params![hash, a],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO attachment(id,account_id,blob_hash,filename,mime,size,created_at) VALUES (?1,?2,?3,'f.txt','text/plain',5,0)",
        params![attachment, a, hash],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO item_attachment(owner_type,owner_id,attachment_id,position) VALUES ('message',?1,?2,0)",
        params![reply, attachment],
    )
    .unwrap();
    crate::access::chain::fill_roots(&conn).unwrap();

    assert!(
        can_read(&conn, b, &hash, a).unwrap(),
        "an attachment on a reply in a thread under a purged public parent must stay readable"
    );
}

/// Round 4 finding 9b: no holder/upload/promotion survives, but a living account names the
/// hash in a live op. `blob.uploaded_by` must not stay naming the deleted account.
#[test]
fn reattributing_a_deleted_uploader_falls_back_to_a_live_op() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    let hash = format!("{:064x}", 55u32);
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
    conn.execute(
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
         VALUES (?1,4,'text/plain',0,'gone',4,1)",
        [&hash],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO op(seq,id,scope,kind,entity_id,payload,v,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at,status)
         VALUES (1,'0192f8c2-0000-7000-8000-000000000901','space:s','message.send','m',
                 ?1,1,'0000000000000001','b','d',0,0,0,0,'applied')",
        [format!("{{\"blob_hash\":\"{hash}\"}}")],
    )
    .unwrap();
    reattribute_uploader(&conn, &hash, &["gone".to_string()]).unwrap();
    let now: String = conn.query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(now, "b", "the file still names the deleted uploader");
}

/// D-443 (round 3 finding 7): one table over the same seeded states for every caller that asks
/// "may this destination go" - the rule itself, a purge's file phase, an upload being dropped,
/// the orphan-promotion repair and the cleanup sweep. Every cell must agree about the file.
/// One row of [`every_caller_answers_the_destination_question_the_same_way`]: the seeded state
/// and what every caller must answer about its destination file.
struct MatrixCell {
    state: ClaimState,
    may_go_a: bool,
    may_go_empty: bool,
    purge_deletes: bool,
    upload_deletes: Option<bool>,
    repair_deletes: bool,
    promotion_kept: bool,
    sweep_deletes: bool,
}

impl MatrixCell {
    #[allow(clippy::too_many_arguments)]
    fn new(
        state: ClaimState,
        may_go_a: bool,
        may_go_empty: bool,
        purge_deletes: bool,
        upload_deletes: Option<bool>,
        repair_deletes: bool,
        promotion_kept: bool,
        sweep_deletes: bool,
    ) -> Self {
        Self {
            state,
            may_go_a,
            may_go_empty,
            purge_deletes,
            upload_deletes,
            repair_deletes,
            promotion_kept,
            sweep_deletes,
        }
    }
}

#[test]
fn every_caller_answers_the_destination_question_the_same_way() {
    use ClaimState::*;
    let _sweep = sweep_lock();
    // (state, may go with A going, may go with nothing going, purge deletes, upload drop
    //  deletes (None = no upload of A to drop), orphan repair deletes, A's promotion stays,
    //  sweep deletes)
    let table = &[
        MatrixCell::new(Unreferenced, true, true, true, None, false, false, true),
        MatrixCell::new(GoingUploader, true, false, true, None, false, false, false),
        MatrixCell::new(SurvivingUploader, false, false, false, None, false, false, false),
        MatrixCell::new(SurvivingHolder, false, false, false, None, false, false, false),
        MatrixCell::new(LiveUpload, false, false, false, None, false, false, false),
        MatrixCell::new(LivePromotion, false, false, false, None, false, false, false),
        MatrixCell::new(SameAccountRePromotion, true, false, true, Some(true), false, true, false),
        MatrixCell::new(OrphanPromotion, true, false, true, None, true, false, false),
        MatrixCell::new(OrphanPromotionWithSurvivor, false, false, false, None, false, false, false),
    ];
    for cell in table {
        let state = cell.state;
        let (may_go_a, may_go_empty) = (cell.may_go_a, cell.may_go_empty);
        let (purge_deletes, upload_deletes, repair_deletes, promotion_kept, sweep_deletes) =
            (cell.purge_deletes, cell.upload_deletes, cell.repair_deletes, cell.promotion_kept, cell.sweep_deletes);
        let going_a = [A.to_string()];

        let s = seeded(state);
        assert_eq!(
            destination_may_go(&s.conn, &s.hash, &going_a, None).unwrap(),
            may_go_a,
            "{state:?}: the rule with A going"
        );
        assert_eq!(
            destination_may_go(&s.conn, &s.hash, &[], None).unwrap(),
            may_go_empty,
            "{state:?}: the rule with nothing going"
        );

        let s = seeded(state);
        let mut named = None;
        let deleted = crate::purge::drop_unused_blob(&s.cfg, &s.conn, &s.hash, &going_a, &mut named).unwrap();
        assert_eq!(deleted, purge_deletes, "{state:?}: the purge's file phase");
        assert_eq!(s.dest.exists(), !purge_deletes, "{state:?}: the purge deleted the wrong file answer");

        let s = seeded(state);
        let probe = probe_upload(&s.conn, &s.cfg, &s.hash, A).unwrap();
        match upload_deletes {
            Some(deletes) => {
                let probe = probe.unwrap_or_else(|| panic!("{state:?}: the upload is there to drop"));
                drop_upload(&s.conn, &probe).unwrap();
                assert_eq!(s.dest.exists(), !deletes, "{state:?}: dropping the upload");
            }
            None => assert!(probe.is_none(), "{state:?}: a probe for an account with no upload"),
        }

        let s = seeded(state);
        repair_single_orphan_promotion(&s.conn, &s.cfg, &s.hash, A).unwrap();
        assert_eq!(s.dest.exists(), !repair_deletes, "{state:?}: the repair gave the wrong destination answer");
        let left: i64 = s
            .conn
            .query_row(
                "SELECT count(*) FROM blob_promotion WHERE hash = ?1 AND account_id = ?2",
                rusqlite::params![s.hash, A],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, i64::from(promotion_kept), "{state:?}: unexpected blob_promotion count after repair");

        let s = seeded(state);
        s.conn
            .execute(
                "INSERT INTO blob_cleanup(hash,account_id,name,at) VALUES (?1,?2,?1,0)",
                rusqlite::params![s.hash, A],
            )
            .unwrap();
        let open = std::sync::Mutex::new(std::collections::HashSet::new());
        sweep_cleanup(&s.conn, &s.cfg, &open, 100).unwrap();
        assert_eq!(s.dest.exists(), !sweep_deletes, "{state:?}: the cleanup sweep");
    }
}

/// The accounts and the destination file every matrix state starts from.
const A: &str = "0192f8c2-0000-7000-8000-0000000000f1";
const B: &str = "0192f8c2-0000-7000-8000-0000000000f2";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClaimState {
    Unreferenced,
    GoingUploader,
    SurvivingUploader,
    SurvivingHolder,
    LiveUpload,
    LivePromotion,
    SameAccountRePromotion,
    OrphanPromotion,
    OrphanPromotionWithSurvivor,
}

struct Seeded {
    conn: rusqlite::Connection,
    cfg: crate::config::Config,
    _dir: TempDir,
    hash: String,
    dest: std::path::PathBuf,
}

fn seeded(state: ClaimState) -> Seeded {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-matrix-{}", rand::random::<u64>())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    for (who, handle) in [(A, "a"), (B, "b")] {
        conn.execute(
            "INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?2,0)",
            rusqlite::params![who, handle],
        )
        .unwrap();
    }
    let hash = format!("{:064x}", 0xABu8);
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, b"destination bytes").unwrap();
    let hash_ref = hash.as_str();
    match state {
        ClaimState::Unreferenced => {}
        ClaimState::GoingUploader => {
            conn.execute(
                "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                 VALUES (?1,17,'image/png',0,?2,17,1)",
                rusqlite::params![hash_ref, A],
            )
            .unwrap();
        }
        ClaimState::SurvivingUploader => {
            conn.execute(
                "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                 VALUES (?1,17,'image/png',0,?2,17,1)",
                rusqlite::params![hash_ref, B],
            )
            .unwrap();
        }
        ClaimState::SurvivingHolder => {
            conn.execute(
                "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,?2,17,1,1)",
                rusqlite::params![hash_ref, B],
            )
            .unwrap();
        }
        ClaimState::LiveUpload => {
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,?2,17,'image/png',17,0,'receiving')",
                rusqlite::params![hash_ref, B],
            )
            .unwrap();
        }
        ClaimState::LivePromotion => {
            conn.execute(
                "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,?2,17,'image/png',0)",
                rusqlite::params![hash_ref, B],
            )
            .unwrap();
        }
        ClaimState::SameAccountRePromotion => {
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,?2,17,'image/png',17,0,'renamed')",
                rusqlite::params![hash_ref, A],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,?2,17,'image/png',0)",
                rusqlite::params![hash_ref, A],
            )
            .unwrap();
        }
        ClaimState::OrphanPromotion => {
            conn.execute(
                "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,?2,17,'image/png',0)",
                rusqlite::params![hash_ref, A],
            )
            .unwrap();
        }
        ClaimState::OrphanPromotionWithSurvivor => {
            conn.execute(
                "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,?2,17,'image/png',0)",
                rusqlite::params![hash_ref, A],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,?2,17,1,1)",
                rusqlite::params![hash_ref, B],
            )
            .unwrap();
        }
    }
    Seeded { conn, cfg, _dir: dir, hash, dest }
}

/// Finding 1 (round 4): a suspended second uploader entering `finish_verified` must not strip
/// another account's parked `renamed` `blob_promotion`, which would turn `FinishRename` into
/// `Retire` and destroy A's verified bytes on recovery.
#[test]
fn a_suspended_second_uploader_does_not_strip_a_parked_renamed_promotion() {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-parked-promo-{}", rand::random::<u64>())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    for (who, handle) in [(A, "a"), (B, "b")] {
        conn.execute(
            "INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?2,0)",
            rusqlite::params![who, handle],
        )
        .unwrap();
    }
    crate::accounts::suspend(&conn, B, "suspended", 1).unwrap();

    let bytes = vec![0x42u8; 64];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let size = bytes.len() as u64;
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, &bytes).unwrap();
    // A's parked renamed upload (no part, no blob row, live blob_upload + blob_promotion)
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
         VALUES (?1,?2,?3,'image/png',?3,0,'renamed')",
        rusqlite::params![hash, A, size as i64],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,?2,?3,'image/png',0)",
        rusqlite::params![hash, A, size as i64],
    )
    .unwrap();
    // Suspended B's verified part of the same hash
    let b_part = part_for(&dest, B);
    std::fs::write(&b_part, &bytes).unwrap();
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
         VALUES (?1,?2,?3,'image/png',?3,0,'receiving')",
        rusqlite::params![hash, B, size as i64],
    )
    .unwrap();

    let open = std::sync::Mutex::new(std::collections::HashSet::new());
    let outcome = finish_verified(&conn, &cfg, &open, &hash, B, size, "image/png", &b_part, false, 10).unwrap();
    assert_eq!(outcome, FinishOutcome::Suspended);

    let promo_owner = promotion_owner_raw(&conn, &hash).unwrap();
    assert_eq!(promo_owner.as_deref(), Some(A), "A's parked promotion must stay intact");
    let probe = probe_upload(&conn, &cfg, &hash, A).unwrap().unwrap();
    assert_eq!(probe.recovery(), Recovery::FinishRename);
    assert!(dest.exists());
}

/// Finding 14 (round 3): `recover_upload` caught every error as "the rename is refused for
/// now", which swallowed SQLite errors too. Only `FinishOutcome::RenameRefused` defers now.
#[test]
fn a_database_error_in_recovery_is_not_a_refused_rename() {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-recov-db-{}", rand::random::<u64>())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let bytes = vec![0x71u8; 64];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let size = bytes.len() as i64;
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, &bytes).unwrap();
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
         VALUES (?1,'a',?2,'image/png',?2,0,'renamed')",
        rusqlite::params![hash, size],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',?2,'image/png',0)",
        rusqlite::params![hash, size],
    )
    .unwrap();
    let probe = probe_upload(&conn, &cfg, &hash, "a").unwrap().unwrap();
    assert!(matches!(probe.recovery(), Recovery::FinishRename));
    // the database stops answering the query the finish needs
    conn.execute("DROP TABLE blob_upload", []).unwrap();
    let open = std::sync::Mutex::new(std::collections::HashSet::new());
    let result = recover_upload(&conn, &cfg, &open, &probe, 0);
    assert!(result.is_err(), "a database error was swallowed as a refused rename");
}

/// A directory that removes itself when the test ends, pass or fail.
struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Finding 3 (round 3): "no account is being erased" is not "delete regardless". A live claim
/// in any of the four blob tables keeps the file; an empty `going` used to return `Ok(true)`.
#[test]
fn destination_may_go_with_empty_going_keeps_any_live_claim() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
    let held = format!("{:064x}", 5u8);
    conn.execute(
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
         VALUES (?1,1,'image/png',0,'b',1,1)",
        [&held],
    )
    .unwrap();
    assert!(!destination_may_go(&conn, &held, &[], None).unwrap(), "an empty going set deleted a live file");
    // the same answer for a holder, an upload in progress and a rename attribution
    let holder = format!("{:064x}", 6u8);
    conn.execute(
        "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,'b',1,1,1)",
        [&holder],
    )
    .unwrap();
    assert!(!destination_may_go(&conn, &holder, &[], None).unwrap());
    let uploading = format!("{:064x}", 7u8);
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
         VALUES (?1,'b',1,'image/png',1,0,'receiving')",
        [&uploading],
    )
    .unwrap();
    assert!(!destination_may_go(&conn, &uploading, &[], None).unwrap());
    let promoting = format!("{:064x}", 8u8);
    conn.execute(
        "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'b',1,'image/png',0)",
        [&promoting],
    )
    .unwrap();
    assert!(!destination_may_go(&conn, &promoting, &[], None).unwrap());
    // and a destination nothing claims may still go
    assert!(destination_may_go(&conn, &format!("{:064x}", 9u8), &[], None).unwrap());
}

/// Finding 3 (round 3): `sweep_cleanup` passed the cleanup record's account as `going`, so a
/// destination the same account had re-promoted was unlinked under its live promotion.
#[test]
fn sweep_cleanup_keeps_a_destination_re_promoted_by_the_same_account() {
    let _sweep = sweep_lock();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-sweep-{}", rand::random::<u64>())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let hash = format!("{:064x}", 7u8);
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, b"verified bytes").unwrap();
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
         VALUES (?1,'a',14,'image/png',14,0,'renamed')",
        [&hash],
    )
    .unwrap();
    conn.execute("INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',14,'image/png',0)", [&hash])
        .unwrap();
    conn.execute("INSERT INTO blob_cleanup(hash,account_id,name,at) VALUES (?1,'a',?1,0)", [&hash]).unwrap();
    let open = std::sync::Mutex::new(std::collections::HashSet::new());
    sweep_cleanup(&conn, &cfg, &open, 100).unwrap();
    assert!(dest.exists(), "the sweep deleted a destination the same account's promotion still owns");
    let left: i64 = conn.query_row("SELECT count(*) FROM blob_cleanup", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0, "the stale destination cleanup record stays");
}

/// D-167 finding 4: an upload that was started and abandoned is dropped (its row and its
/// `.part`), so its declared bytes stop holding quota; one whose complete file was already in
/// place when the server stopped (a crash after the verified rename) is finished, not dropped.
#[test]
fn abandoned_uploads_are_dropped_and_a_renamed_file_is_completed() {
    let _sweep = sweep_lock();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();

    let now = 10 * 86_400_000;
    let stale = format!("{:064x}", 1u8);
    let fresh = format!("{:064x}", 2u8);
    let renamed = format!("{:064x}", 3u8);
    let insert = |hash: &str, size: u64, at: i64, received: u64| {
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',?2,'image/png',?4,?3)",
            rusqlite::params![hash, size as i64, at, received as i64],
        )
        .unwrap();
    };
    let old = now - UPLOAD_TTL_MS - 1;
    insert(&stale, 4096, old, 1024);
    insert(&fresh, 4096, now, 1024);
    insert(&renamed, 4096, old, 4096);
    let part = sharded(&cfg.blob_dir(), &stale).with_extension("a.part");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, vec![7u8; 1024]).unwrap();
    let done = sharded(&cfg.blob_dir(), &renamed);
    std::fs::create_dir_all(done.parent().unwrap()).unwrap();
    std::fs::write(&done, vec![9u8; 4096]).unwrap();
    // the rename is attributed before it happens; a file with no record is not this row's
    conn.execute(
        "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',4096,'image/png',0)",
        [&renamed],
    )
    .unwrap();
    let unrecorded = format!("{:064x}", 4u8);
    insert(&unrecorded, 4096, old, 4096);
    let stranger = sharded(&cfg.blob_dir(), &unrecorded);
    std::fs::write(&stranger, vec![8u8; 4096]).unwrap();

    let dropped = expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
    assert_eq!(dropped, 3, "the stale one, the renamed one, and the unattributed one");
    let upload = |hash: &str| -> Option<u64> {
        conn.query_row("SELECT received FROM blob_upload WHERE hash = ?1", [hash], |r| {
            r.get::<_, i64>(0).map(|v| v as u64)
        })
        .optional()
        .unwrap()
    };
    let file = |hash: &str| -> Option<(u64, bool)> {
        conn.query_row("SELECT received, is_complete FROM blob WHERE hash = ?1", [hash], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? != 0))
        })
        .optional()
        .unwrap()
    };
    assert_eq!(upload(&stale), None, "abandoned: the row is gone");
    assert!(!part.exists(), "and so is the part file");
    assert_eq!(upload(&fresh), Some(1024), "an upload still in progress is left alone");
    assert_eq!(file(&renamed), Some((4096, true)), "a rename with its record is promoted, not dropped");
    assert!(done.exists(), "and its bytes stay");
    assert_eq!(upload(&unrecorded), None, "no record of the rename: the row is not adopted");
    assert_eq!(file(&unrecorded), None, "and no blob row is invented");
    assert!(stranger.exists(), "the file stays for an operator, never attributed by absence");
}

/// Sol-6: a suspension that lands while the bytes are written, hashed or compared must still stop
/// the settle from storing a file or granting a holder. The claim's check was a moment earlier; each
/// settle re-checks under the writer. Nothing is dropped: after a resume the same upload finishes.
#[test]
fn suspending_between_upload_claim_and_settle_blocks_promotion() {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-suspend-settle-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let s = shared_for_a(&cfg);
    let count = |sql: &str, hash: &str| -> i64 {
        s.db.write(crate::metrics::Class::Other).query_row(sql, [hash], |r| r.get(0)).unwrap()
    };
    let bytes = vec![9u8; 4096];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let dest = sharded(&cfg.blob_dir(), &hash);
    let part = part_for(&dest, "a");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &bytes).unwrap();
    {
        let conn = s.db.write(crate::metrics::Class::Other);
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',4096,'image/png',4096,?2)",
            rusqlite::params![hash, crate::now_ms()],
        )
        .unwrap();
        crate::accounts::suspend(&conn, "a", "test", crate::now_ms()).unwrap();
    }

    // the last PUT's settle
    match settle_chunk(&s, &hash, 4096, true, "a") {
        Err(e) => assert_eq!((e.0.as_u16(), e.1), (403, "suspended")),
        Ok(_) => panic!("a suspended account stored a file after its claim"),
    }
    assert_eq!(count("SELECT count(*) FROM blob WHERE hash = ?1", &hash), 0, "nothing stored");
    assert!(part.exists() && !dest.exists(), "and the part is kept for after a resume");
    assert_eq!(count("SELECT count(*) FROM blob_upload WHERE hash = ?1", &hash), 1, "with its row");

    // HEAD's settle of the same complete part
    let claim = s.claim_upload(&hash, "a").unwrap();
    let r = head_settle(&s, &hash, "a", 4096, "image/png", &part, true, claim).unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND, "a suspended HEAD finishes nothing");
    assert_eq!(count("SELECT count(*) FROM blob WHERE hash = ?1", &hash), 0);
    assert!(part.exists());

    // a proof's settle of another account's file (now staged identically in `blob_upload`)
    let theirs = vec![5u8; 2048];
    let other = format!("{:x}", Sha256::digest(&theirs));
    let other_part = part_for(&sharded(&cfg.blob_dir(), &other), "a");
    std::fs::create_dir_all(other_part.parent().unwrap()).unwrap();
    std::fs::write(&other_part, &theirs).unwrap();
    {
        let conn = s.db.write(crate::metrics::Class::Other);
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,2048,'image/png',0,'b',2048,1)",
            [&other],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',2048,'image/png',2048,?2)",
            rusqlite::params![other, crate::now_ms()],
        )
        .unwrap();
    }
    match settle_chunk(&s, &other, 2048, true, "a") {
        Err(e) => assert_eq!((e.0.as_u16(), e.1), (403, "suspended")),
        Ok(_) => panic!("a suspended account was granted a holder after its claim"),
    }
    assert_eq!(count("SELECT count(*) FROM blob_holder WHERE hash = ?1 AND is_complete", &other), 0);

    // Astra #8: expiry past the upload TTL while still suspended must preserve BOTH deferred
    // complete parts (new upload and proof) so resuming still finishes them.
    {
        let _sweep = sweep_lock();
        let future = crate::now_ms() + UPLOAD_TTL_MS + 1_000;
        let conn = s.db.write(crate::metrics::Class::Other);
        expire_uploads(&conn, &cfg, future, UPLOAD_TTL_MS, &open_set()).unwrap();
    }
    assert!(part.exists(), "complete part of new upload survives expiry while suspended (Astra #8)");
    assert!(other_part.exists(), "complete part of proof survives expiry while suspended (Astra #8)");
    assert_eq!(count("SELECT count(*) FROM blob_upload WHERE hash = ?1", &hash), 1);
    assert_eq!(count("SELECT count(*) FROM blob_upload WHERE hash = ?1", &other), 1);

    // resumed: the kept uploads both finish cleanly
    crate::accounts::resume(&s.db.write(crate::metrics::Class::Other), "a", crate::now_ms()).unwrap();
    settle_chunk(&s, &hash, 4096, true, "a").unwrap();
    assert_eq!(count("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete", &hash), 1);
    settle_chunk(&s, &other, 2048, true, "a").unwrap();
    assert_eq!(count("SELECT count(*) FROM blob_holder WHERE hash = ?1 AND is_complete", &other), 1);
}

/// Sol-5: the expiry sweep's finish of a crashed rename stores a file, so it owes the quota. Over
/// the limit it leaves the row, the record and the file for a later pass; under it, that pass
/// promotes.
#[test]
fn expiry_recovery_honours_a_lowered_quota() {
    let _sweep = sweep_lock();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-quota-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let now = 10 * 86_400_000;
    let old = now - UPLOAD_TTL_MS - 1;
    let hash = format!("{:064x}", 61u32);
    let size = 4096u64;
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, vec![7u8; size as usize]).unwrap();
    conn.execute(
        "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',?2,'image/png',0)",
        rusqlite::params![hash, size as i64],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
         VALUES (?1,'a',?2,'image/png',?2,?3)",
        rusqlite::params![hash, size as i64, old],
    )
    .unwrap();
    crate::accounts::set_quota(&conn, "a", Some(1024), now).unwrap();

    expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
    let row: i64 = conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!((row, blob), (1, 0), "over the limit: not promoted, and nothing forgotten");
    assert!(dest.exists(), "the verified file stays for a later pass");

    crate::accounts::set_quota(&conn, "a", Some(16 * 1024), now).unwrap();
    expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
    let uploads: i64 =
        conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    let complete: i64 =
        conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!((uploads, complete), (0, 1), "under the limit again: finished");
}

/// Round 6 (Opus 2): "was there a crash after the rename?" is ONE probe, and a filesystem error
/// on the destination is never "nothing to recover". A renamed upload whose destination cannot
/// be inspected keeps its row, its attribution and its bytes; the next sweep, once the path can
/// be read, finishes it. (Before: expiry read the error as `false` and dropped the row, the
/// attribution and eventually the only record of the file.)
#[test]
fn expiry_keeps_a_renamed_upload_whose_destination_cannot_be_read() {
    let _sweep = sweep_lock();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-unreadable-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let now = 10 * 86_400_000;
    let old = now - UPLOAD_TTL_MS - 1;
    let bytes = vec![7u8; 4096];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let size = bytes.len() as i64;
    let dest = sharded(&cfg.blob_dir(), &hash);
    // A directory where the stored file should be: `metadata` answers with an error, exactly
    // like an EIO or an unreadable shard directory.
    std::fs::create_dir_all(dest.join("held")).unwrap();
    conn.execute(
        "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',?2,'image/png',0)",
        rusqlite::params![hash, size],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
         VALUES (?1,'a',?2,'image/png',?2,?3,'renamed')",
        rusqlite::params![hash, size, old],
    )
    .unwrap();

    expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
    let count = |sql: &str| -> i64 { conn.query_row(sql, [&hash], |r| r.get(0)).unwrap() };
    assert_eq!(count("SELECT count(*) FROM blob_upload WHERE hash = ?1"), 1, "the row stays");
    assert_eq!(count("SELECT count(*) FROM blob_promotion WHERE hash = ?1"), 1, "its attribution stays");
    assert_eq!(count("SELECT count(*) FROM blob WHERE hash = ?1"), 0, "nothing promoted blind");
    assert_eq!(count("SELECT count(*) FROM blob_cleanup WHERE hash = ?1"), 0, "nothing recorded for a live file");

    // The destination can be read again: the bytes are the stored file and the sweep finishes it.
    std::fs::remove_dir_all(&dest).unwrap();
    std::fs::write(&dest, &bytes).unwrap();
    expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
    assert_eq!(count("SELECT count(*) FROM blob_upload WHERE hash = ?1"), 0, "the rename is finished");
    assert_eq!(count("SELECT count(*) FROM blob_promotion WHERE hash = ?1"), 0, "attribution cleared");
    assert_eq!(count("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1"), 1, "stored");
    assert!(file_matches(&dest, &hash).unwrap(), "and the bytes are the verified file");
}

/// Round 6: startup is an entry point too. An upload a crash left `verified` or `renamed` is
/// resolved through the same probe when the server starts: finished if policy allows, deferred
/// (nothing dropped) if the account is suspended, retired if nothing of it is left.
#[test]
fn startup_resolves_a_crashed_upload_through_the_shared_probe() {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-startup-recover-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let live_bytes = vec![0x5Au8; 1024];
    let live_hash = format!("{:x}", Sha256::digest(&live_bytes));
    let held_bytes = vec![0xA5u8; 1024];
    let held_hash = format!("{:x}", Sha256::digest(&held_bytes));
    let gone_hash = format!("{:064x}", 4242u32);
    {
        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
        crate::db::migrate(&mut conn).unwrap();
        for who in ["a", "b"] {
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
        }
        std::fs::create_dir_all(sharded(&cfg.blob_dir(), &live_hash).parent().unwrap()).unwrap();
        std::fs::create_dir_all(sharded(&cfg.blob_dir(), &held_hash).parent().unwrap()).unwrap();
        std::fs::write(sharded(&cfg.blob_dir(), &live_hash), &live_bytes).unwrap();
        std::fs::write(sharded(&cfg.blob_dir(), &held_hash), &held_bytes).unwrap();
        for (hash, who, size) in [(&live_hash, "a", live_bytes.len()), (&held_hash, "b", held_bytes.len())] {
            conn.execute(
                "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,?2,?3,'image/png',0)",
                rusqlite::params![hash, who, size as i64],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,?2,?3,'image/png',?3,0,'renamed')",
                rusqlite::params![hash, who, size as i64],
            )
            .unwrap();
        }
        // A row whose bytes are gone: startup retires it instead of leaving it to hold quota.
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,'a',8,'image/png',8,0,'verified')",
            [&gone_hash],
        )
        .unwrap();
        crate::accounts::suspend(&conn, "b", "startup-test", crate::now_ms()).unwrap();
    }

    let conn = crate::db::open(&cfg.db_path()).unwrap();
    let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
    let counts = |hash: &str| -> (i64, i64, i64) {
        let conn = s.db.write(crate::metrics::Class::Other);
        (
            conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [hash], |r| r.get(0)).unwrap(),
            conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [hash], |r| r.get(0)).unwrap(),
            conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [hash], |r| r.get(0)).unwrap(),
        )
    };
    assert_eq!(counts(&live_hash), (0, 0, 1), "the live account's crashed rename is finished at startup");
    assert_eq!(counts(&held_hash), (1, 1, 0), "a suspended account's is kept, not dropped");
    assert!(sharded(&cfg.blob_dir(), &held_hash).is_file(), "and so are its bytes");
    assert_eq!(counts(&gone_hash), (0, 0, 0), "a row with no bytes is retired");
    s.shutdown();
}

/// Round 6 (Hydrogen 1, Opus 4): operator policy never deletes bytes the account already sent.
/// A verified upload over a lowered quota is kept (state `verified`, its part on disk) and
/// answered 507; once the quota allows it, the same upload finishes. The same rule on both sides
/// of the rename: `recover_renamed` already deferred the post-rename case.
#[test]
fn a_verified_upload_is_kept_while_the_quota_refuses_it() {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-quota-keep-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let s = shared_for_a(&cfg);
    let bytes = vec![0x31u8; 4096];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let dest = sharded(&cfg.blob_dir(), &hash);
    let part = part_for(&dest, "a");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &bytes).unwrap();
    let now = 1_790_000_000_000i64;
    {
        let conn = s.db.write(crate::metrics::Class::Other);
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,'a',?2,'application/octet-stream',?2,?3,'verified')",
            rusqlite::params![hash, bytes.len() as i64, now],
        )
        .unwrap();
        crate::accounts::set_quota(&conn, "a", Some(1024), now).unwrap();
    }

    // the last PUT's settle: refused, and nothing is thrown away
    let claim = s.claim_upload(&hash, "a").unwrap();
    match settle_chunk(&s, &hash, bytes.len() as u64, true, "a") {
        Err(e) => assert_eq!((e.0.as_u16(), e.1), (507, "quota")),
        Ok(_) => panic!("over the limit"),
    }
    drop(claim);
    let kept = |s: &AppState| -> (i64, String, bool) {
        let conn = s.db.write(crate::metrics::Class::Other);
        let row: (i64, String) = conn
            .query_row("SELECT count(*), coalesce(max(state), '') FROM blob_upload WHERE hash = ?1", [&hash], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        (row.0, row.1, blob == 0)
    };
    assert_eq!(kept(&s), (1, "verified".to_string(), true), "the verified part and its durable state stay");
    assert!(part.exists(), "its bytes stay");

    // HEAD while over the limit: 507, still kept
    let claim = s.claim_upload(&hash, "a").unwrap();
    match head_settle(&s, &hash, "a", bytes.len() as u64, "application/octet-stream", &part, true, claim) {
        Err(e) => assert_eq!((e.0.as_u16(), e.1), (507, "quota")),
        Ok(_) => panic!("over the limit"),
    }
    assert_eq!(kept(&s), (1, "verified".to_string(), true));

    // the expiry sweep must not delete it either
    {
        let _sweep = sweep_lock();
        let conn = s.db.write(crate::metrics::Class::Other);
        expire_uploads(&conn, &cfg, now + UPLOAD_TTL_MS + 1, UPLOAD_TTL_MS, &open_set()).unwrap();
    }
    assert_eq!(kept(&s), (1, "verified".to_string(), true), "a late upload over the limit is kept, not swept");
    assert!(part.exists());

    // quota restored: the same bytes finish
    crate::accounts::set_quota(&s.db.write(crate::metrics::Class::Other), "a", Some(16 * 1024), now).unwrap();
    let claim = s.claim_upload(&hash, "a").unwrap();
    assert_eq!(
        head_settle(&s, &hash, "a", bytes.len() as u64, "application/octet-stream", &part, true, claim)
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(kept(&s), (0, String::new(), false), "stored once the quota allows it");
    assert!(file_matches(&dest, &hash).unwrap(), "with the verified bytes");
    s.shutdown();
}

/// Round 6 (Hydrogen 2): a deferred post-rename upload's duplicate legacy part is retired when
/// the deferral happens, so the next sweep sees the row as it left it (destination, no part) and
/// finishes it after resume instead of hashing a stale copy.
#[test]
fn recover_renamed_suspended_retires_the_legacy_part_it_no_longer_needs() {
    let _sweep = sweep_lock();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-extra-part-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let now = 10 * 86_400_000;
    let old = now - UPLOAD_TTL_MS - 1;
    let bytes = vec![0x42u8; 2048];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let size = bytes.len() as i64;
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, &bytes).unwrap();
    let legacy_part = dest.with_extension("part");
    std::fs::write(&legacy_part, &bytes).unwrap();
    conn.execute(
        "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',?2,'image/png',0)",
        rusqlite::params![hash, size],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,legacy,state)
         VALUES (?1,'a',?2,'image/png',?2,?3,1,'renamed')",
        rusqlite::params![hash, size, old],
    )
    .unwrap();
    crate::accounts::suspend(&conn, "a", "r6-extra", now).unwrap();

    expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
    assert!(!legacy_part.exists(), "the duplicate legacy part goes when the rename is deferred");
    let rows: i64 = conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(rows, 1, "the deferred upload itself stays");
    assert!(dest.exists(), "and so does its destination");

    crate::accounts::resume(&conn, "a", now + 1).unwrap();
    expire_uploads(&conn, &cfg, now + 2, UPLOAD_TTL_MS, &open_set()).unwrap();
    let complete: i64 =
        conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(complete, 1, "after resume the deferred rename is finished");
    assert!(file_matches(&dest, &hash).unwrap());
}

/// Round 6 (Opus 1, D-455): another account's stale `blob_promotion` must not answer a verified
/// sender 409. The caller's own part has been hash-checked, so its bytes are identical to
/// anything the other account renamed; in the same transaction that would have recorded the
/// conflict, the caller takes the attribution over, renames its part into place and is granted
/// the file. The answer is then the same as for an absent hash - no existence oracle, no client
/// loop.
#[test]
fn a_verified_sender_takes_over_a_stale_foreign_promotion() {
    let bytes = vec![0x5Eu8; 2048];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let size = bytes.len() as i64;
    // the states another account can be stuck in: a crash after recording the rename (part on
    // disk), the rename done but deferred by suspension, and the rename done and waiting
    for (label, state, destination, suspended) in [
        ("crashed_after_the_record", "verified", false, false),
        ("renamed_while_suspended", "renamed", true, true),
        ("renamed_and_waiting", "renamed", true, false),
    ] {
        let dir = TempDir(
            std::env::temp_dir().join(format!("chorus-r6-takeover-{state}-{suspended}-{}", rand::random::<u64>())),
        );
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let dest = sharded(&cfg.blob_dir(), &hash);
        let part_b = part_for(&dest, "b");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,'b',?2,'application/octet-stream',?2,0,?3)",
                rusqlite::params![hash, size, state],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                 VALUES (?1,'b',?2,'application/octet-stream',0)",
                rusqlite::params![hash, size],
            )
            .unwrap();
            if suspended {
                crate::accounts::suspend(&conn, "b", "takeover-test", 1).unwrap();
            }
        }
        if destination {
            std::fs::write(&dest, &bytes).unwrap();
        } else {
            std::fs::write(&part_b, &bytes).unwrap();
        }

        // A sends the whole file in one chunk: its part is hash-checked, then settled.
        let (_, step) = claim_chunk(&s, &hash, &alice_headers(), (0, size as u64 - 1, size as u64)).unwrap();
        let Chunk::Write { claim, part } = step else { panic!("{label}: expected a write") };
        assert!(write_chunk(&part, 0, &bytes, true, &hash).unwrap());
        let settled = settle_chunk(&s, &hash, size as u64, true, "a");
        drop(claim);
        let response = settled.unwrap_or_else(|e| panic!("{label}: {} {}", e.0, e.1));
        assert_eq!(response.status(), StatusCode::CREATED, "{label}: the same answer as an absent hash");

        let conn = s.db.write(crate::metrics::Class::Other);
        let donor: Option<String> =
            conn.query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).ok();
        let promotions: i64 =
            conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(donor.as_deref(), Some("a"), "{label}: the verified sender's file is stored");
        assert_eq!(promotions, 0, "{label}: the stale attribution is gone");
        assert!(file_matches(&dest, &hash).unwrap(), "{label}: the stored bytes are the verified ones");
        // the other account keeps its own row and bytes: its next touch finds the attribution
        // gone and retires its row (or, with the bytes in a part, finishes as a holder)
        let b_row: i64 = conn
            .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'b'", [&hash], |r| r.get(0))
            .unwrap();
        assert_eq!(b_row, 1, "{label}: the other account's upload is not touched");
        assert_files_accounted(&conn, &cfg);
        drop(conn);
        s.shutdown();
    }
}

/// Round 6 (Hydrogen 3): a drop deletes the attribution in the commit that records the files,
/// and only then unlinks them. A crash - or a file that will not unlink yet - therefore leaves a
/// row with no attribution, which the probe reads as "retire", never as a finished rename. Before,
/// the part went first and a crash there let the next sweep promote a stale `dest` of the right
/// length as verified bytes.
#[test]
fn a_drop_removes_the_attribution_before_it_unlinks() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            FAIL_DROP_UNLINK.with(|c| c.set(false));
        }
    }

    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-drop-order-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let size = 1024u64;
    // The stale destination the old crash window could promote: exactly `size` bytes of garbage,
    // and no blob row for it.
    let stale = vec![0x11u8; size as usize];
    let hash = format!("{:064x}", 777u32);
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, &stale).unwrap();
    let part = part_for(&dest, "a");
    std::fs::write(&part, vec![0x22u8; size as usize]).unwrap();
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
         VALUES (?1,'a',?2,'image/png',?2,0,'verified')",
        rusqlite::params![hash, size as i64],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',?2,'image/png',0)",
        rusqlite::params![hash, size as i64],
    )
    .unwrap();

    // The part will not unlink: as if the process stopped right after the attribution commit.
    FAIL_DROP_UNLINK.with(|c| c.set(true));
    let _reset = Reset;
    let probe = probe_upload(&conn, &cfg, &hash, "a").unwrap().expect("a row");
    assert!(!drop_upload(&conn, &probe).unwrap(), "the file did not go, so the row stays");
    let promotion: i64 =
        conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(promotion, 0, "the attribution is gone before the unlink was even attempted");
    let rows: i64 = conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(rows, 1, "the row keeps the reservation while its file is still here");
    assert!(dest.exists() && part.exists(), "both files are still on disk");

    // Whatever happens next, the stale destination is never promoted: the probe calls this row
    // (no attribution, bytes still in the part) a verify, and the hash decides.
    let probe = probe_upload(&conn, &cfg, &hash, "a").unwrap().expect("a row");
    assert_eq!(probe.recovery(), Recovery::Verify { part: part.clone() });
    FAIL_DROP_UNLINK.with(|c| c.set(false));
    let _sweep = sweep_lock();
    expire_uploads(&conn, &cfg, 10 * 86_400_000, UPLOAD_TTL_MS, &open_set()).unwrap();
    let blobs: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(blobs, 0, "garbage bytes were never stored as verified");
    let rows: i64 = conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0, "the mismatching part is dropped once it can go");
}

/// Round 6 (Hydrogen 4a): startup recovery takes the shared upload/purge lock every upload
/// holds, so it waits for a purge running in another process instead of racing the projection
/// rebuild and failing on "database is locked".
#[test]
fn startup_recovery_waits_for_a_purge_holding_the_lock() {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-startup-lock-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    {
        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
        crate::db::migrate(&mut conn).unwrap();
    }
    // a purge is running: the exclusive lock is held
    let guard = UploadPurgeGuard::exclusive(&cfg).unwrap();
    let (done, finished) = std::sync::mpsc::channel();
    let thread_cfg = cfg.clone();
    let startup = std::thread::spawn(move || {
        let conn = crate::db::open(&thread_cfg.db_path()).unwrap();
        let shared = crate::app::Shared::new(conn, thread_cfg).unwrap();
        done.send(()).unwrap();
        shared.shutdown();
    });
    assert!(
        finished.recv_timeout(std::time::Duration::from_millis(300)).is_err(),
        "startup must wait while a purge holds the upload lock"
    );
    drop(guard);
    finished.recv_timeout(std::time::Duration::from_secs(30)).expect("startup proceeds once the purge ends");
    startup.join().unwrap();
}

/// Round 6 (Hydrogen 4b): a repair whose attribution is already gone (another handler removed it
/// first) must not queue the destination for deletion - that file may be a live blob's bytes.
#[test]
fn repairing_an_already_gone_attribution_records_no_cleanup() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-repair-noop-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let hash = format!("{:064x}", 808u32);
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, vec![3u8; 512]).unwrap();
    // the promotion row is already gone: nothing to repair, and nothing scheduled
    repair_single_orphan_promotion(&conn, &cfg, &hash, "a").unwrap();
    let cleanup: i64 =
        conn.query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(cleanup, 0, "no cleanup record for a file the repair did not own");
    assert!(dest.exists(), "the destination is untouched");

    // with a promotion to remove, the same call does record it (ownership-checked) and unlinks it
    conn.execute("INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',512,'image/png',0)", [&hash])
        .unwrap();
    repair_single_orphan_promotion(&conn, &cfg, &hash, "a").unwrap();
    let promotions: i64 =
        conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(promotions, 0);
    assert!(!dest.exists(), "the orphaned destination goes with its record");
}

/// Round 6 (Opus 3): the exclusive upload/purge lock is for ACCOUNT purges only. Purging one op
/// or one message touches no upload state, so it must not park every HEAD, PUT and expiry sweep
/// behind it (a blocked upload cannot even be cancelled). Here a shared upload lock is held for
/// the whole run and the purge still completes.
#[test]
fn an_op_purge_does_not_take_the_upload_purge_lock() {
    const SYS: &str = "0192f8c2-0000-7000-8000-0000000000a1";
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-purge-lock-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let mut conn = crate::db::open(&cfg.db_path()).unwrap();
    crate::db::migrate(&mut conn).unwrap();
    let now = crate::now_ms();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'system','sys',0)", [SYS]).unwrap();
    let acct = format!("account:{SYS}");
    let space = "0192f8c2-0000-7000-8000-0000000000d1";
    let channel = "0192f8c2-0000-7000-8000-0000000000c1";
    let message = "0192f8c2-0000-7000-8000-000000000101";
    crate::access::scope::grant(&conn, SYS, &acct).unwrap();
    crate::access::scope::grant(&conn, SYS, &format!("space:{space}")).unwrap();
    let op = |kind: &str, scope: &str, id: &str, payload: serde_json::Value| {
        crate::ingest::server_op(&conn, SYS, kind, scope, Some(id), payload, now).unwrap();
    };
    op("space.create", &format!("space:{space}"), space, json!({"kind": "internal", "name": "Home"}));
    op(
        "channel.create",
        &format!("space:{space}"),
        channel,
        json!({"space_id": space, "kind": "text", "name": "general"}),
    );
    op(
        "message.send",
        &format!("space:{space}"),
        message,
        json!({"channel_id": channel, "authors": [], "text": "go", "entities": []}),
    );

    // an upload in flight holds the shared lock for its whole request
    let _upload = UploadPurgeGuard::shared(&cfg).unwrap();
    let (done, finished) = std::sync::mpsc::channel();
    let thread_cfg = cfg.clone();
    let purger = std::thread::spawn(move || {
        let mut conn = crate::db::open(&thread_cfg.db_path()).unwrap();
        let ids =
            crate::purge::run(&thread_cfg, &mut conn, &crate::purge::Target::Message(message.to_string()), "test")
                .unwrap();
        done.send(ids).unwrap();
    });
    let ids = finished
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("an op purge must not wait for an upload's lock");
    assert_eq!(ids.len(), 1, "the message's op was rewritten");
    purger.join().unwrap();

    // an account purge still waits for the same lock: it is the one that unlinks an account's
    // files, and no upload may start, write or settle while it does
    drop(_upload);
    let held = UploadPurgeGuard::shared(&cfg).unwrap();
    let (done2, finished2) = std::sync::mpsc::channel();
    let thread_cfg = cfg.clone();
    let account = SYS.to_string();
    let purger = std::thread::spawn(move || {
        let mut conn = crate::db::open(&thread_cfg.db_path()).unwrap();
        crate::purge::run(&thread_cfg, &mut conn, &crate::purge::Target::Account(account), "test").unwrap();
        done2.send(()).unwrap();
    });
    assert!(
        finished2.recv_timeout(std::time::Duration::from_millis(300)).is_err(),
        "an account purge must hold the exclusive lock"
    );
    drop(held);
    finished2.recv_timeout(std::time::Duration::from_secs(30)).expect("the purge proceeds once the upload ends");
    purger.join().unwrap();
}

/// Round 6 (Hydrogen 5): purging the uploader never deletes another live account's copy. Bob's
/// complete holder row is his proof that he has the bytes; deleting the blob row, his holder row
/// and the file would make his next attachment 404 forever.
#[test]
fn purging_an_uploader_keeps_a_file_another_account_holds() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    for who in ["x", "b"] {
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
    }
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-purge-holder-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let bytes = vec![0x19u8; 512];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, &bytes).unwrap();
    conn.execute(
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
         VALUES (?1,512,'image/png',0,'x',512,1)",
        [&hash],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,'b',512,1,1)",
        [&hash],
    )
    .unwrap();

    crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("x".to_string()), "test").unwrap();
    let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    let holder: i64 = conn
        .query_row("SELECT count(*) FROM blob_holder WHERE hash = ?1 AND account_id = 'b'", [&hash], |r| r.get(0))
        .unwrap();
    assert_eq!((blob, holder), (1, 1), "the surviving holder keeps the row and its proof");
    assert!(dest.exists(), "and the bytes are not deleted under him");
    assert!(crate::blobs::may_name(&conn, "b", &hash).unwrap(), "he can still name the file");
}

/// Round 6 (D-456, the mirror of the uploader case): B uploads a file and has not named it in an
/// op yet; A proves it holds the bytes and names it in a message; purging A must not delete the
/// file B uploaded - B still exists and its op is still to come.
#[test]
fn purging_an_account_keeps_a_file_a_surviving_account_uploaded() {
    const A: &str = "0192f8c2-0000-7000-8000-0000000000a2";
    const B: &str = "0192f8c2-0000-7000-8000-0000000000a3";
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-purge-uploader-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let bytes = vec![0x2Bu8; 512];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, &bytes).unwrap();
    let now = crate::now_ms();
    for (who, handle) in [(A, "a"), (B, "b")] {
        conn.execute(
            "INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?2,0)",
            rusqlite::params![who, handle],
        )
        .unwrap();
        crate::access::scope::grant(&conn, who, &format!("account:{who}")).unwrap();
    }
    // B uploaded it; its op that names the file is still in its outbox
    conn.execute(
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
         VALUES (?1,512,'image/png',0,?2,512,1)",
        rusqlite::params![hash, B],
    )
    .unwrap();
    // A proved it holds the bytes and attached it in its own space
    conn.execute(
        "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,?2,512,1,1)",
        rusqlite::params![hash, A],
    )
    .unwrap();
    let space = "0192f8c2-0000-7000-8000-0000000000d2";
    let channel = "0192f8c2-0000-7000-8000-0000000000c2";
    let message = "0192f8c2-0000-7000-8000-000000000102";
    let photo = "0192f8c2-0000-7000-8000-000000000202";
    crate::access::scope::grant(&conn, A, &format!("space:{space}")).unwrap();
    let op = |kind: &str, scope: &str, id: &str, payload: serde_json::Value| {
        crate::ingest::server_op(&conn, A, kind, scope, Some(id), payload, now).unwrap();
    };
    op("space.create", &format!("space:{space}"), space, json!({"kind": "internal", "name": "Home"}));
    op(
        "channel.create",
        &format!("space:{space}"),
        channel,
        json!({"space_id": space, "kind": "text", "name": "general"}),
    );
    op(
        "attachment.create",
        &format!("space:{space}"),
        photo,
        json!({"blob_hash": hash, "filename": "photo.png", "mime": "image/png", "size": 512}),
    );
    op(
        "message.send",
        &format!("space:{space}"),
        message,
        json!({"channel_id": channel, "authors": [], "text": "look", "entities": [], "attachments": [photo]}),
    );

    crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account(A.to_string()), "test").unwrap();
    let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(blob, 1, "the file B uploaded survives A's purge");
    assert!(dest.exists(), "and so do its bytes");
    assert!(crate::blobs::may_name(&conn, B, &hash).unwrap(), "B can still name the file it uploaded");
    let holders: i64 =
        conn.query_row("SELECT count(*) FROM blob_holder WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(holders, 0, "the purged account's proof is gone");
    // and the kept row no longer names the deleted account (round 7 N6)
    let uploader: String =
        conn.query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(uploader, B, "the file is the surviving holder's now");
}

/// Round 7 (D1 review finding 1a): the same uploader case on a MESSAGE purge. B uploaded the
/// file and has not sent its op yet; A attached the same bytes to a message it is purged for.
/// The message purge must keep B's upload (D-456 applies to every target kind).
#[test]
fn purging_a_message_keeps_a_file_a_surviving_account_uploaded() {
    const A: &str = "0192f8c2-0000-7000-8000-0000000000a4";
    const B: &str = "0192f8c2-0000-7000-8000-0000000000a5";
    let (mut conn, cfg, _dir, hash, dest) = attached_message(A, B, false);
    crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Message(MESSAGE.to_string()), "test").unwrap();
    let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(blob, 1, "a message purge deleted the file B uploaded");
    assert!(dest.exists(), "and its bytes");
    assert!(crate::blobs::may_name(&conn, B, &hash).unwrap(), "B can still name the file it uploaded");
}

/// Round 7 (D1 review finding 1b): the holder case on a MESSAGE purge. A uploaded and attached
/// the bytes; B proved it holds them (its op is still unsent). B's proof and the bytes stay.
#[test]
fn purging_a_message_keeps_a_file_another_account_holds() {
    const A: &str = "0192f8c2-0000-7000-8000-0000000000a6";
    const B: &str = "0192f8c2-0000-7000-8000-0000000000a7";
    let (mut conn, cfg, _dir, hash, dest) = attached_message(A, B, true);
    crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Message(MESSAGE.to_string()), "test").unwrap();
    let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    let holder: i64 = conn
        .query_row(
            "SELECT count(*) FROM blob_holder WHERE hash = ?1 AND account_id = ?2",
            rusqlite::params![hash, B],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!((blob, holder), (1, 1), "a surviving holder keeps the bytes and its proof");
    assert!(dest.exists(), "the bytes are not deleted under the holder");
    assert!(crate::blobs::may_name(&conn, B, &hash).unwrap());
    // and a living uploader keeps its ownership: only a deleted account is re-attributed
    // (round 3 finding 5)
    let uploader: String =
        conn.query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(uploader, A, "a Message purge stripped a living account's ownership");
}

/// Round 3 finding 5: an Account purge must hand a kept file to a surviving holder, so no
/// stored file names a deleted account (D-456); the update used to roll back with its
/// transaction.
#[test]
fn purging_an_account_reattributes_its_kept_blob_to_surviving_holder() {
    const A: &str = "0192f8c2-0000-7000-8000-0000000000b4";
    const B: &str = "0192f8c2-0000-7000-8000-0000000000b5";
    let (mut conn, cfg, _dir, hash, dest) = attached_message(A, B, true);
    crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account(A.to_string()), "test").unwrap();
    let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(blob, 1, "the surviving holder's file stays");
    assert!(dest.exists(), "and its bytes");
    let uploader: String =
        conn.query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(uploader, B, "the kept file still names the deleted account");
    assert!(crate::blobs::may_name(&conn, B, &hash).unwrap(), "the survivor can name its file");
}

const MESSAGE: &str = "0192f8c2-0000-7000-8000-000000000103";

/// A's message with an attachment of the bytes; `b_holds` = A uploaded and B holds, otherwise
/// B uploaded and A holds (finding 1's two cases). Returns (conn, cfg, dir, hash, dest).
fn attached_message(
    a: &str,
    b: &str,
    b_holds: bool,
) -> (rusqlite::Connection, crate::config::Config, TempDir, String, std::path::PathBuf) {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r7-purge-blob-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let mut conn = crate::db::open(&cfg.db_path()).unwrap();
    crate::db::migrate(&mut conn).unwrap();
    let bytes = vec![0x2Du8; 512];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, &bytes).unwrap();
    let now = crate::now_ms();
    for (who, handle) in [(a, "a"), (b, "b")] {
        conn.execute(
            "INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?2,0)",
            rusqlite::params![who, handle],
        )
        .unwrap();
        crate::access::scope::grant(&conn, who, &format!("account:{who}")).unwrap();
    }
    let (uploader, holder) = if b_holds { (a, b) } else { (b, a) };
    conn.execute(
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
         VALUES (?1,512,'image/png',0,?2,512,1)",
        rusqlite::params![hash, uploader],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,?2,512,1,1)",
        rusqlite::params![hash, holder],
    )
    .unwrap();
    let space = "0192f8c2-0000-7000-8000-0000000000d4";
    let channel = "0192f8c2-0000-7000-8000-0000000000c4";
    let photo = "0192f8c2-0000-7000-8000-000000000203";
    crate::access::scope::grant(&conn, a, &format!("space:{space}")).unwrap();
    let op = |kind: &str, scope: &str, id: &str, payload: serde_json::Value| {
        crate::ingest::server_op(&conn, a, kind, scope, Some(id), payload, now).unwrap();
    };
    op("space.create", &format!("space:{space}"), space, json!({"kind": "internal", "name": "Home"}));
    op(
        "channel.create",
        &format!("space:{space}"),
        channel,
        json!({"space_id": space, "kind": "text", "name": "general"}),
    );
    op(
        "attachment.create",
        &format!("space:{space}"),
        photo,
        json!({"blob_hash": hash, "filename": "photo.png", "mime": "image/png", "size": 512}),
    );
    op(
        "message.send",
        &format!("space:{space}"),
        MESSAGE,
        json!({"channel_id": channel, "authors": [], "text": "look", "entities": [], "attachments": [photo]}),
    );
    (conn, cfg, dir, hash, dest)
}

/// Round 7 (D1 review finding 3): a message purge's file phase takes the exclusive upload lock,
/// so a rename onto the destination cannot land between the purge's check and its unlink; and
/// the guard is taken AFTER the commit, so the projection rebuild has already happened while an
/// upload still holds the lock (round 6, Opus 3: the lock never spans the rebuild).
#[test]
fn a_message_purges_files_under_the_upload_lock_and_never_during_the_rebuild() {
    const A: &str = "0192f8c2-0000-7000-8000-0000000000a8";
    const B: &str = "0192f8c2-0000-7000-8000-0000000000a9";
    let (conn, cfg, _dir, hash, dest) = attached_message(A, B, false);
    // only A's attachment op names the bytes: no surviving account claims them
    conn.execute("DELETE FROM blob_holder WHERE hash = ?1", [&hash]).unwrap();
    conn.execute("DELETE FROM blob WHERE hash = ?1", [&hash]).unwrap();
    drop(conn);
    // an upload (or any uploader) holds the shared lock for its whole request
    let upload = UploadPurgeGuard::shared(&cfg).unwrap();
    let (done, finished) = std::sync::mpsc::channel();
    let thread_cfg = cfg.clone();
    let purger = std::thread::spawn(move || {
        let mut conn = crate::db::open(&thread_cfg.db_path()).unwrap();
        let ids =
            crate::purge::run(&thread_cfg, &mut conn, &crate::purge::Target::Message(MESSAGE.to_string()), "test")
                .unwrap();
        done.send(ids).unwrap();
    });
    assert!(
        finished.recv_timeout(std::time::Duration::from_millis(300)).is_err(),
        "the purge's file phase must wait for an upload's lock"
    );
    // the rebuild is inside the transaction and the file phase comes after the commit: while
    // the purge waits for the lock, the message is already gone from the projections. The commit
    // happens on the purge thread, so wait for it rather than sampling once: a loaded machine
    // (the full gate runs every crate's tests at once) can take well over the 300 ms above to
    // get there, which is a flake, not a broken ordering (gate 2026-11-27).
    let seen = crate::db::open(&cfg.db_path()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut rows: i64 = 1;
    while rows != 0 && std::time::Instant::now() < deadline {
        rows = seen.query_row("SELECT count(*) FROM message WHERE id = ?1", [MESSAGE], |r| r.get(0)).unwrap();
        if rows != 0 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    assert_eq!(rows, 0, "the purge had not committed and rebuilt before it waited for the lock");
    // and it is still waiting: the upload lock is held until `drop(upload)` below, so a purge
    // that skipped the lock would have finished by now (the 300 ms above cannot tell "waiting"
    // from "slow", this can)
    assert!(finished.try_recv().is_err(), "the purge still waits for the lock after its commit");
    drop(seen);
    drop(upload);
    let ids =
        finished.recv_timeout(std::time::Duration::from_secs(30)).expect("the purge proceeds once the lock is free");
    assert!(!ids.is_empty());
    purger.join().unwrap();
    assert!(!dest.exists(), "the attachment nothing needs any more is unlinked");
}

/// Round 6 (Hydrogen 6 / N5): a lock file another user created (an operator's root-run purge
/// before the service ever started) is not a reason for every upload to answer 500. A shared
/// lock needs only read access, so the service takes it on a file it cannot write.
#[test]
fn a_read_only_lock_file_does_not_lock_the_service_out() {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-lock-file-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let path = dir.0.join(UploadPurgeGuard::FILE);
    std::fs::write(&path, b"").unwrap();
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).unwrap();

    let held = UploadPurgeGuard::shared(&cfg).expect("read-only lock file, shared lock");
    assert!(UploadPurgeGuard::try_shared(&cfg).unwrap().is_some(), "a second shared lock is granted");
    drop(held);

    // and the server's own startup path works from that state too
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    crate::blobs::recover_on_startup(&conn, &cfg).expect("startup recovery on a read-only lock file");

    // leaving it read-only for the next test run is not wanted (and Windows will not delete a
    // read-only file with the temp directory). `set_readonly` is the only portable way to clear
    // Windows' read-only attribute; clippy's Unix warning does not apply here.
    #[allow(clippy::permissions_set_readonly_false)]
    {
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        if permissions.readonly() {
            permissions.set_readonly(false);
            std::fs::set_permissions(&path, permissions).unwrap();
        }
    }
}

/// Round 6 (Opus 5): the crash matrix is every crash point x EVERY entry point, not HEAD alone.
/// Crash points: after Tx1 committed the rename record (part on disk), after the rename itself
/// (destination on disk), after a drop unlinked its part (row left, nothing to recover), the file
/// stored (nothing to do), and a destination that cannot be inspected (the I/O-error variant).
/// Entry points: HEAD, PUT, settle, expiry, startup and purge. After each: no blob row may point
/// at bytes that are not the hash, no attribution may outlive its upload row, and a verified
/// upload is finished or still recoverable - never dropped.
#[test]
fn group_b_crash_points_by_every_entry_point() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Crash {
        AfterTx1,
        AfterRename,
        AfterDropUnlink,
        Stored,
        UnreadableDest,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Entry {
        Head,
        Put,
        Settle,
        Expiry,
        Startup,
        Purge,
    }
    let bytes = vec![0x6Du8; 1536];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let size = bytes.len() as u64;

    // a server over a file database (the in-memory helper's twin), so every cell's result can be
    // read back from one place
    let server_on_file = |cfg: &crate::config::Config| -> AppState {
        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
             VALUES ('a-device','a','a','a','cli','k',0)",
            [],
        )
        .unwrap();
        let now = crate::now_ms();
        conn.execute(
            "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,'a-device',?2,?3)",
            rusqlite::params![crate::auth::hash("t"), now, now + 3_600_000],
        )
        .unwrap();
        crate::app::Shared::new(conn, cfg.clone()).unwrap()
    };

    let seed = |conn: &rusqlite::Connection, cfg: &crate::config::Config, crash: Crash| -> (PathBuf, PathBuf) {
        let dest = sharded(&cfg.blob_dir(), &hash);
        let part = part_for(&dest, "a");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        match crash {
            Crash::AfterTx1 => {
                std::fs::write(&part, &bytes).unwrap();
            }
            Crash::AfterRename => {
                std::fs::write(&dest, &bytes).unwrap();
            }
            Crash::AfterDropUnlink => {}
            Crash::Stored => {
                std::fs::write(&dest, &bytes).unwrap();
            }
            Crash::UnreadableDest => {
                // a directory where the stored file should be: `metadata` answers with an error
                std::fs::create_dir_all(dest.join("held")).unwrap();
            }
        }
        if crash == Crash::Stored {
            conn.execute(
                "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                 VALUES (?1,?2,'application/octet-stream',0,'a',?2,1)",
                rusqlite::params![hash, size as i64],
            )
            .unwrap();
        } else {
            let state = if crash == Crash::UnreadableDest { "renamed" } else { "verified" };
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,'a',?2,'application/octet-stream',?2,0,?3)",
                rusqlite::params![hash, size as i64, state],
            )
            .unwrap();
            if crash != Crash::AfterDropUnlink {
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                     VALUES (?1,'a',?2,'application/octet-stream',0)",
                    rusqlite::params![hash, size as i64],
                )
                .unwrap();
            }
        }
        (dest, part)
    };

    for crash in [Crash::AfterTx1, Crash::AfterRename, Crash::AfterDropUnlink, Crash::Stored, Crash::UnreadableDest] {
        for entry in [Entry::Head, Entry::Put, Entry::Settle, Entry::Expiry, Entry::Startup, Entry::Purge] {
            let cell = format!("{crash:?}/{entry:?}");
            let dir = TempDir(
                std::env::temp_dir().join(format!("chorus-r6-matrix-{crash:?}-{entry:?}-{}", rand::random::<u64>())),
            );
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            // every cell uses a file database, so the result can be read back afterwards
            let files = match entry {
                // HEAD, PUT and settle need a running server: start it on the empty database,
                // THEN leave the crash state, so its own startup does not resolve it first
                Entry::Head | Entry::Put | Entry::Settle => {
                    let s = server_on_file(&cfg);
                    let files = {
                        let conn = s.db.write(crate::metrics::Class::Other);
                        seed(&conn, &cfg, crash)
                    };
                    let headers = alice_headers();
                    match entry {
                        Entry::Head => {
                            if let Ok(HeadStep::Verify { account, size, mime, claim, part }) =
                                head_lookup(&s, &hash, &headers)
                            {
                                let _ = head_settle(&s, &hash, &account, size, &mime, &part, true, claim);
                            }
                        }
                        Entry::Put => {
                            if let Ok((_, Chunk::Write { claim, part })) =
                                claim_chunk(&s, &hash, &headers, (0, size - 1, size))
                            {
                                let _ = write_chunk(&part, 0, &bytes, true, &hash);
                                let _ = settle_chunk(&s, &hash, size, true, "a");
                                drop(claim);
                            }
                        }
                        _ => {
                            let _ = settle_chunk(&s, &hash, size, true, "a");
                        }
                    }
                    s.shutdown();
                    files
                }
                Entry::Expiry => {
                    let mut conn = crate::db::open(&cfg.db_path()).unwrap();
                    crate::db::migrate(&mut conn).unwrap();
                    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", [])
                        .unwrap();
                    let files = seed(&conn, &cfg, crash);
                    let _sweep = sweep_lock();
                    expire_uploads(&conn, &cfg, 30 * 86_400_000, UPLOAD_TTL_MS, &open_set()).unwrap();
                    files
                }
                Entry::Startup => {
                    let mut conn = crate::db::open(&cfg.db_path()).unwrap();
                    crate::db::migrate(&mut conn).unwrap();
                    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", [])
                        .unwrap();
                    let files = seed(&conn, &cfg, crash);
                    let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
                    s.shutdown();
                    files
                }
                Entry::Purge => {
                    let mut conn = crate::db::open(&cfg.db_path()).unwrap();
                    crate::db::migrate(&mut conn).unwrap();
                    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", [])
                        .unwrap();
                    let files = seed(&conn, &cfg, crash);
                    crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("a".to_string()), "test")
                        .unwrap();
                    files
                }
            };
            let (dest, part) = files;

            let conn = crate::db::open(&cfg.db_path()).unwrap();
            let read = |sql: &str| -> i64 { conn.query_row(sql, [&hash], |r| r.get(0)).unwrap() };
            let blobs = read("SELECT count(*) FROM blob WHERE hash = ?1");
            let uploads = read("SELECT count(*) FROM blob_upload WHERE hash = ?1");
            let promotions = read("SELECT count(*) FROM blob_promotion WHERE hash = ?1");
            assert_files_accounted(&conn, &cfg);
            drop(conn);

            if entry == Entry::Purge {
                assert_eq!((blobs, uploads, promotions), (0, 0, 0), "{cell}: an account purge leaves no rows");
                assert!(!part.exists(), "{cell}: no part file outlives the purge");
                if dest.exists() {
                    // a path that is not a file (this cell's unreadable destination) cannot be
                    // unlinked here: the purge records it and the sweep retries
                    let queued: i64 = crate::db::open(&cfg.db_path())
                        .unwrap()
                        .query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1", [&hash], |r| r.get(0))
                        .unwrap();
                    assert!(queued > 0, "{cell}: a file the purge cannot remove is recorded for the sweep");
                }
                continue;
            }
            if promotions > 0 {
                assert_eq!(uploads, 1, "{cell}: an attribution must not outlive its upload row");
            }
            if blobs > 0 {
                assert!(
                    file_matches(&sharded(&cfg.blob_dir(), &hash), &hash).unwrap(),
                    "{cell}: a stored blob's bytes must be the hash"
                );
            }
            match crash {
                // nothing of this account's was left: retiring the row is the right answer
                Crash::AfterDropUnlink => {}
                // the destination cannot be read: every entry point keeps what it cannot judge
                Crash::UnreadableDest => {
                    assert_eq!(uploads, 1, "{cell}: an unreadable destination is kept, not dropped");
                }
                Crash::AfterTx1 | Crash::AfterRename | Crash::Stored => {
                    assert!(
                        uploads == 1 || blobs == 1,
                        "{cell}: a verified upload is finished or still recoverable, never lost"
                    );
                }
            }
        }
    }
}

/// Sol-2: an upgrade keeps every legacy upload. A pre-0030 partial keeps its reservation and its
/// bytes (the old `<hash>.part` name is adopted), and a legacy upload whose verified rename
/// outran the DB update is still recoverable - the old migration deleted both.
#[test]
fn upgrade_preserves_legacy_blob_recovery_and_resume() {
    let _sweep = sweep_lock();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate_to(&mut conn, "0034_operator_powers").unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-legacy-upgrade-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let now = 10 * 86_400_000;
    let old = now - UPLOAD_TTL_MS - 1;
    let partial = format!("{:064x}", 51u32);
    let renamed = format!("{:064x}", 52u32);
    let legacy = |hash: &str, received: u64| {
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,4096,'image/png',?2,'a',?3,0)",
            rusqlite::params![hash, old, received as i64],
        )
        .unwrap();
    };
    legacy(&partial, 1024);
    legacy(&renamed, 4096);
    let old_part = sharded(&cfg.blob_dir(), &partial).with_extension("part");
    std::fs::create_dir_all(old_part.parent().unwrap()).unwrap();
    std::fs::write(&old_part, vec![5u8; 1024]).unwrap();
    let done = sharded(&cfg.blob_dir(), &renamed);
    std::fs::write(&done, vec![6u8; 4096]).unwrap();

    crate::db::migrate(&mut conn).unwrap();

    let partial_row = upload_row(&conn, &partial, "a").unwrap().expect("the partial is kept");
    assert_eq!(partial_row.received, 1024, "its offset is kept");
    assert!(partial_row.legacy, "marked as a pre-0030 upload");
    let renamed_row = upload_row(&conn, &renamed, "a").unwrap().expect("the rename is kept");
    assert!(renamed_row.legacy);
    assert_eq!(
        crate::accounts::reserved(&conn, "a", None).unwrap(),
        8192,
        "both declared sizes still hold their quota"
    );

    // the old part name is adopted where the row is touched, and its bytes are still at the offset
    let (part, part_state) = resolve_upload_part(&sharded(&cfg.blob_dir(), &partial), "a", true).unwrap();
    assert_eq!(part.file_name().unwrap().to_string_lossy(), format!("{partial}.a.part"));
    assert_eq!(part_state, PartState::Present(1024), "its bytes are still there");
    assert!(!old_part.exists(), "adopted, not copied");

    // the verified rename is finished from its record: a complete, readable file
    assert_eq!(expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap(), 2);
    assert!(!part.exists(), "the week-old partial expired, and its part went with it");
    let complete: Option<(u64, bool)> = conn
        .query_row("SELECT received, is_complete FROM blob WHERE hash = ?1", [&renamed], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? != 0))
        })
        .optional()
        .unwrap();
    assert_eq!(complete, Some((4096, true)), "the renamed file is a stored blob again");
    assert!(can_read(&conn, "a", &renamed, "a").unwrap(), "and its uploader can read it");
}

/// The expiry sweep runs every minute with a keyset range and an order on (stored_at, hash,
/// account_id): without an index it scans the whole table and sorts it every time (review of the
/// D1 range, finding 4). The index's columns are the query's order, which is what lets SQLite
/// answer it with one range scan.
#[test]
fn the_sweep_has_an_index_for_its_range() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_index_info('blob_upload_sweep') ORDER BY seqno")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        columns,
        ["stored_at", "hash", "account_id"],
        "the sweep's keyset order, not a scan and a temporary sort"
    );
}

/// Purging an account takes its unfinished upload with it: the row and the part file are gone,
/// not left for the seven-day expiry (review of the D1 range, finding 4).
#[test]
fn purging_an_account_takes_its_unfinished_upload() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('x','person','x',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-purge-upload-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let hash = format!("{:064x}", 21u32);
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
         VALUES (?1,'x',8,'image/png',3,0)",
        [&hash],
    )
    .unwrap();
    let part = part_for(&sharded(&cfg.blob_dir(), &hash), "x");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, b"abc").unwrap();

    crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("x".to_string()), "test").unwrap();
    let rows: i64 =
        conn.query_row("SELECT count(*) FROM blob_upload WHERE account_id = 'x'", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0, "the row is gone");
    assert!(!part.exists(), "and the bytes it held");
}

/// A proof makes the bytes the account's stored copy, so the final settle owes the same quota
/// check as an upload: two proofs that both passed phase 1 under one limit cannot both land
/// (review of the D1 range, finding 3).
#[test]
fn a_proof_cannot_settle_over_the_quota() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    for who in ["a", "b"] {
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
    }
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-prove-quota-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let now = 1_790_000_000_000i64;
    let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
    let mut proofs = Vec::new();
    {
        let conn = s.db.write(crate::metrics::Class::Other);
        crate::accounts::set_quota(&conn, "a", Some(1024 * 1024), now).unwrap();
        for n in 0..2u32 {
            let hash = format!("{:064x}", 500 + n);
            let bytes = vec![n as u8; 600 * 1024];
            let dest = sharded(&cfg.blob_dir(), &hash);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::write(&dest, &bytes).unwrap();
            conn.execute(
                "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                 VALUES (?1,?2,'image/png',?3,'b',?2,1)",
                rusqlite::params![hash, bytes.len() as i64, now],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',?2,'image/png',?2,?3)",
                rusqlite::params![hash, bytes.len() as i64, now],
            )
            .unwrap();
            std::fs::write(part_for(&dest, "a"), &bytes).unwrap();
            proofs.push((hash, bytes.len() as u64));
        }
    }
    // both requests passed phase 1 under a 2 MiB quota; `h1` finishes, the operator lowers the
    // quota to 1 MiB, and `h2` must be refused 507 at settle without leaving a holder behind
    let (h1, n1) = &proofs[0];
    crate::accounts::set_quota(&s.db.write(crate::metrics::Class::Other), "a", Some(2 * 1024 * 1024), now).unwrap();
    let _c1 = s.claim_upload(h1, "a").unwrap();
    assert!(settle_chunk(&s, h1, *n1, true, "a").is_ok());
    drop(_c1);
    crate::accounts::set_quota(&s.db.write(crate::metrics::Class::Other), "a", Some(1024 * 1024), now).unwrap();
    let (h2, n2) = &proofs[1];
    let _c2 = s.claim_upload(h2, "a").unwrap();
    match settle_chunk(&s, h2, *n2, true, "a") {
        Err(e) => assert_eq!((e.0.as_u16(), e.1), (507, "quota")),
        Ok(_) => panic!("the second proof must not fit"),
    }
    drop(_c2);
    let conn = s.db.write(crate::metrics::Class::Other);
    let (used, _) = crate::accounts::usage(&conn, "a").unwrap();
    assert!(used <= 1024 * 1024, "stored {used} on a 1 MiB quota");
    let refused: i64 = conn
        .query_row("SELECT count(*) FROM blob_holder WHERE account_id = 'a' AND hash = ?1", [h2], |r| r.get(0))
        .unwrap();
    assert_eq!(refused, 0, "and the refused proof leaves no holder behind");
}

/// A finished proof is not reopened by a late chunk of the same upload (review of the D1 range,
/// finding 3): the row keeps `is_complete` and `matches`.
#[test]
fn a_finished_proof_is_not_reopened() {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-prove-reopen-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let now = 1_790_000_000_000i64;
    let s = shared_for_a(&cfg);
    let hash = format!("{:064x}", 700u32);
    let bytes = vec![3u8; 64 * 1024];
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, &bytes).unwrap();
    std::fs::write(part_for(&dest, "a"), &bytes).unwrap();
    {
        let conn = s.db.write(crate::metrics::Class::Other);
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,?2,'image/png',?3,'b',?2,1)",
            rusqlite::params![hash, bytes.len() as i64, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',?2,'image/png',?2,?3)",
            rusqlite::params![hash, bytes.len() as i64, now],
        )
        .unwrap();
    }
    let n = bytes.len() as u64;
    let _claim = s.claim_upload(&hash, "a").unwrap();
    assert_eq!(settle_chunk(&s, &hash, n, true, "a").unwrap().status(), StatusCode::CREATED);
    drop(_claim);
    // a slower request for an earlier chunk after the proof finished answers 200 without reopening it
    let (_, late) = claim_chunk(&s, &hash, &alice_headers(), (0, n / 2, n)).unwrap();
    match late {
        Chunk::Answer(r) => assert_eq!(r.status(), StatusCode::OK),
        Chunk::Write { .. } => panic!("a finished proof must not reopen"),
    }
    let (done, matches): (bool, bool) = s
        .db
        .write(crate::metrics::Class::Other)
        .query_row("SELECT is_complete, matches FROM blob_holder WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert!(done, "the finished proof stays finished");
    assert!(matches, "and its verdict stands");
}

/// A shared app over an in-memory database, with account 'a', a device and a session "t".
fn shared_for_a(cfg: &crate::config::Config) -> crate::app::AppState {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    conn.execute(
        "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
         VALUES ('a-device','a','a','a','cli','k',0)",
        [],
    )
    .unwrap();
    let now = crate::now_ms();
    conn.execute(
        "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,'a-device',?2,?3)",
        rusqlite::params![crate::auth::hash("t"), now, now + 3_600_000],
    )
    .unwrap();
    crate::app::Shared::new(conn, cfg.clone()).unwrap()
}

fn alice_headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::AUTHORIZATION, "Bearer t".parse().unwrap());
    h
}

/// Finding 13 (round 3): a parked `verified` upload is excluded from the account's open-upload
/// slots and reservation. Restarting it at byte 0 makes it live again, so it must fit before its
/// state goes back to `receiving`.
#[test]
fn restarting_a_parked_upload_rechecks_the_slots_and_the_quota() {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-parked-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let s = shared_for_a(&cfg);
    let hash = format!("{:064x}", 77u32);
    let size: u64 = 1024;
    {
        let conn = s.db.write(crate::metrics::Class::Other);
        for i in 0..MAX_OPEN_UPLOADS {
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,'a',1,'image/png',0,0,'receiving')",
                [format!("{:064x}", 100 + i as u32)],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,'a',?2,'image/png',?2,0,'verified')",
            rusqlite::params![hash, size as i64],
        )
        .unwrap();
    }
    let part = part_for(&sharded(&cfg.blob_dir(), &hash), "a");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, vec![3u8; size as usize]).unwrap();
    let err = match claim_chunk(&s, &hash, &alice_headers(), (0, size - 1, size)) {
        Ok(_) => panic!("a parked upload took the seventeenth slot back without a check"),
        Err(e) => e,
    };
    assert_eq!(err.0, StatusCode::TOO_MANY_REQUESTS, "the slot check was skipped");
    // and the quota is re-checked too (lowered under the parked upload)
    s.db.write(crate::metrics::Class::Other).execute("DELETE FROM blob_upload WHERE state = 'receiving'", []).unwrap();
    crate::accounts::set_quota(&s.db.write(crate::metrics::Class::Other), "a", Some(16), 0).unwrap();
    let err = match claim_chunk(&s, &hash, &alice_headers(), (0, size - 1, size)) {
        Ok(_) => panic!("a parked upload took quota it does not fit"),
        Err(e) => e,
    };
    assert_eq!(err.0, StatusCode::INSUFFICIENT_STORAGE, "the quota check was skipped");
    // and with room it restarts as before
    crate::accounts::set_quota(&s.db.write(crate::metrics::Class::Other), "a", None, 1).unwrap();
    assert!(claim_chunk(&s, &hash, &alice_headers(), (0, size - 1, size)).is_ok());
}

/// Round 4 finding 8: a crashed `receiving` row whose final chunk landed (so its part looks
/// complete) must not count itself as the 16th open slot and refuse its own restart.
#[test]
fn a_crashed_final_chunk_receiving_row_does_not_count_itself_at_the_slot_limit() {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-self-slot-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let s = shared_for_a(&cfg);
    let hash = format!("{:064x}", 88u32);
    let size: u64 = 1024;
    {
        let conn = s.db.write(crate::metrics::Class::Other);
        for i in 0..MAX_OPEN_UPLOADS - 1 {
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,'a',1,'image/png',0,0,'receiving')",
                [format!("{:064x}", 200 + i as u32)],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,'a',?2,'image/png',?2,0,'receiving')",
            rusqlite::params![hash, size as i64],
        )
        .unwrap();
    }
    let part = part_for(&sharded(&cfg.blob_dir(), &hash), "a");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, vec![4u8; size as usize]).unwrap();
    assert!(
        claim_chunk(&s, &hash, &alice_headers(), (0, size - 1, size)).is_ok(),
        "a crashed receiving row counted itself and refused its own restart"
    );
}

/// A HEAD that arrives while a request is writing a first chunk must not heal, delete or rewind
/// the row: it answers the row's offset and leaves the upload to its writer (second review of
/// the D1 range, finding 1).
#[test]
fn head_leaves_an_upload_a_request_is_writing() {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-head-busy-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let s = shared_for_a(&cfg);
    let hash = format!("{:064x}", 41u32);
    s.db.write(crate::metrics::Class::Other)
        .execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',8192,'image/png',4096,0)",
            [&hash],
        )
        .unwrap();
    // the PUT writing the first chunk holds the claim; the part is not on disk yet
    let claim = s.claim_upload(&hash, "a").unwrap();
    match head_lookup(&s, &hash, &alice_headers()).unwrap() {
        HeadStep::Answer(r) => {
            assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
            assert_eq!(r.headers().get("upload-offset").and_then(|v| v.to_str().ok()), Some("4096"));
        }
        HeadStep::Verify { .. } => panic!("it must not hash a part a request is writing"),
    }
    drop(claim);
    let rows: i64 =
        s.db.write(crate::metrics::Class::Other)
            .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| r.get(0))
            .unwrap();
    assert_eq!(rows, 1, "the row still belongs to the request writing it");
}

/// A page of uploads in flight does not reset the sweep to the start: the cursor moves past
/// them and the row behind is reached on the next call (second review of the D1 range,
/// finding 2).
#[test]
fn a_page_of_uploads_in_flight_does_not_reset_the_sweep() {
    let _sweep = sweep_lock();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-page-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let now = 10 * 86_400_000;
    let old = now - UPLOAD_TTL_MS - 1;
    let mut hashes = Vec::new();
    for i in 0..200u32 {
        let hash = format!("{:064x}", i + 1);
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',8,'image/png',0,?2)",
            rusqlite::params![hash, old],
        )
        .unwrap();
        hashes.push((hash, "a".to_string()));
    }
    let victim = format!("{:064x}", 999u32);
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
         VALUES (?1,'a',8,'image/png',0,?2)",
        rusqlite::params![victim, old],
    )
    .unwrap();
    let victim_part = sharded(&cfg.blob_dir(), &victim).with_extension("a.part");
    std::fs::create_dir_all(victim_part.parent().unwrap()).unwrap();
    std::fs::write(&victim_part, vec![1u8; 8]).unwrap();
    let open = std::sync::Mutex::new(std::collections::HashSet::from_iter(hashes));
    let sweep = SweepState::default();

    assert_eq!(expire_uploads_with(&conn, &cfg, now, UPLOAD_TTL_MS, &open, &sweep).unwrap(), 0, "all in flight");
    assert!(victim_part.exists());
    assert_eq!(
        expire_uploads_with(&conn, &cfg, now, UPLOAD_TTL_MS, &open, &sweep).unwrap(),
        1,
        "the sweep moved past the page in flight"
    );
    assert!(!victim_part.exists(), "and swept the row behind it");
}

/// A suspended account does not resume a proof (second review of the D1 range, finding 5).
#[test]
fn a_suspended_account_does_not_resume_a_proof() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    for who in ["a", "b"] {
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
    }
    conn.execute(
        "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
         VALUES ('a-device','a','a','a','cli','k',0)",
        [],
    )
    .unwrap();
    let now = crate::now_ms();
    conn.execute(
        "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,'a-device',?2,?3)",
        rusqlite::params![crate::auth::hash("t"), now, now + 3_600_000],
    )
    .unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-head-suspended-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let hash = format!("{:064x}", 42u32);
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, vec![4u8; 4096]).unwrap();
    conn.execute(
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
         VALUES (?1,4096,'image/png',?2,'b',4096,1)",
        rusqlite::params![hash, now],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
         VALUES (?1,'a',4096,'image/png',1024,?2)",
        rusqlite::params![hash, now],
    )
    .unwrap();
    std::fs::write(part_for(&dest, "a"), vec![4u8; 1024]).unwrap();
    crate::accounts::suspend(&conn, "a", "test", now).unwrap();
    let s = crate::app::Shared::new(conn, cfg).unwrap();
    match head_lookup(&s, &hash, &alice_headers()).unwrap() {
        HeadStep::Answer(r) => assert_eq!(r.status(), StatusCode::NOT_FOUND, "a suspended account resumes nothing"),
        HeadStep::Verify { .. } => panic!("nothing of hers is on disk"),
    }
}

/// Sol-7 and GLM-4: a part that will not unlink is never forgotten. A purge records it before
/// its row goes; a proof that makes the part redundant records it before the row goes; a refused
/// last chunk keeps its row (and so its reservation) instead. The records survive a restart, and
/// a sweep removes the files once they can go.
#[test]
fn failed_part_cleanup_is_retried_after_reopen() {
    let _sweep = sweep_lock();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-cleanup-reopen-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let held = |part: &std::path::Path| {
        std::fs::create_dir_all(part).unwrap();
        std::fs::write(part.join("held"), b"x").unwrap();
    };
    let release = |part: &std::path::Path| {
        std::fs::remove_dir_all(part).unwrap();
        std::fs::write(part, b"stale").unwrap();
    };
    let purged = format!("{:064x}", 81u32);
    let proved = vec![4u8; 1024];
    let proved_hash = format!("{:x}", Sha256::digest(&proved));
    let refused = format!("{:064x}", 83u32);
    let purged_part = part_for(&sharded(&cfg.blob_dir(), &purged), "x");
    let proved_part = part_for(&sharded(&cfg.blob_dir(), &proved_hash), "a");
    let refused_part = part_for(&sharded(&cfg.blob_dir(), &refused), "a");

    // a purge whose part will not unlink
    {
        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
        crate::db::migrate(&mut conn).unwrap();
        for who in ["x", "a", "b"] {
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
        }
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at) VALUES (?1,'x',8,'image/png',3,0)",
            [&purged],
        )
        .unwrap();
        held(&purged_part);
        crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("x".to_string()), "test").unwrap();
    }
    // a proof that makes a held part redundant, and a refused last chunk over a held part
    {
        let conn = crate::db::open(&cfg.db_path()).unwrap();
        let now = crate::now_ms();
        let dest = sharded(&cfg.blob_dir(), &proved_hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &proved).unwrap();
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,1024,'image/png',0,'b',1024,1)",
            [&proved_hash],
        )
        .unwrap();
        for (hash, size) in [(&proved_hash, 1024), (&refused, 4096)] {
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',?2,'image/png',?2,?3)",
                rusqlite::params![hash, size, now],
            )
            .unwrap();
        }
        held(&proved_part);
        held(&refused_part);
        let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
        assert_eq!(settle_chunk(&s, &proved_hash, 1024, true, "a").unwrap().status(), StatusCode::CREATED);
        crate::accounts::set_quota(&s.db.write(crate::metrics::Class::Other), "a", Some(1), now).unwrap();
        match settle_chunk(&s, &refused, 4096, true, "a") {
            Err(e) => assert_eq!((e.0.as_u16(), e.1), (507, "quota")),
            Ok(_) => panic!("over the quota"),
        }
        let kept: i64 =
            s.db.write(crate::metrics::Class::Other)
                .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&refused], |r| {
                    r.get(0)
                })
                .unwrap();
        assert_eq!(kept, 1, "a refused part that will not unlink keeps its row and its reservation");
        s.shutdown();
    }

    // a restart; the files can go now
    let mut conn = crate::db::open(&cfg.db_path()).unwrap();
    crate::db::migrate(&mut conn).unwrap();
    let pending: i64 = conn.query_row("SELECT count(*) FROM blob_cleanup", [], |r| r.get(0)).unwrap();
    assert_eq!(pending, 2, "the purged and the redundant part are remembered across the restart");
    for part in [&purged_part, &proved_part, &refused_part] {
        release(part);
    }
    expire_uploads(&conn, &cfg, crate::now_ms(), UPLOAD_TTL_MS, &open_set()).unwrap();
    assert!(!purged_part.exists(), "the purged account's part is removed");
    assert!(!proved_part.exists(), "and the redundant one");
    let pending: i64 = conn.query_row("SELECT count(*) FROM blob_cleanup", [], |r| r.get(0)).unwrap();
    assert_eq!(pending, 0);
    assert!(refused_part.exists(), "a part its row still tracks is the upload's, not the sweep's");
}

/// A part file that will not unlink does not abort the purge: the rows are already committed
/// gone, and the rest of the work - the other parts, the unreferenced blobs, the log - still
/// happens (second review of the D1 range, finding 3).
#[test]
fn purging_an_account_tolerates_a_part_it_cannot_remove() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('x','person','x',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-purge-stuck-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let stuck = format!("{:064x}", 1u32);
    let ordinary = format!("{:064x}", 2u32);
    let stored = format!("{:064x}", 3u32);
    for hash in [&stuck, &ordinary] {
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'x',8,'image/png',3,0)",
            [hash],
        )
        .unwrap();
    }
    let stuck_part = part_for(&sharded(&cfg.blob_dir(), &stuck), "x");
    std::fs::create_dir_all(&stuck_part).unwrap();
    std::fs::write(stuck_part.join("held"), b"x").unwrap();
    let ordinary_part = part_for(&sharded(&cfg.blob_dir(), &ordinary), "x");
    std::fs::write(&ordinary_part, b"abc").unwrap();
    let dest = sharded(&cfg.blob_dir(), &stored);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, b"stored").unwrap();
    conn.execute(
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
         VALUES (?1,6,'image/png',0,'x',6,1)",
        [&stored],
    )
    .unwrap();

    crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("x".to_string()), "test").unwrap();
    assert!(!ordinary_part.exists(), "the ordinary part is removed");
    assert!(stuck_part.exists(), "the one that cannot be removed stays");
    let blobs: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&stored], |r| r.get(0)).unwrap();
    assert_eq!(blobs, 0, "an unreferenced stored blob is still dropped");
    assert!(!dest.exists());
    assert!(cfg.server.data_dir.join("purge.log").exists(), "and the purge is logged");
}

/// The uploads a request is writing: expiry leaves a key in this set alone.
fn open_set() -> std::sync::Mutex<std::collections::HashSet<(String, String)>> {
    std::sync::Mutex::new(std::collections::HashSet::new())
}

/// An upload a request is writing is not swept out from under it (review of the D1 range,
/// finding 2): its part may be mid-hash, and removing it would answer 500.
#[test]
fn expiry_leaves_an_upload_a_request_is_writing() {
    let _sweep = sweep_lock();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-open-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let now = 10 * 86_400_000;
    let old = now - UPLOAD_TTL_MS - 1;
    let hash = format!("{:064x}", 11u32);
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
         VALUES (?1,'a',8,'image/png',8,?2)",
        rusqlite::params![hash, old],
    )
    .unwrap();
    let part = sharded(&cfg.blob_dir(), &hash).with_extension("a.part");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, vec![1u8; 8]).unwrap();

    let open = std::sync::Mutex::new(std::collections::HashSet::from([(hash.clone(), "a".to_string())]));
    assert_eq!(expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open).unwrap(), 0, "in flight: left alone");
    let rows: i64 = conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(rows, 1);
    assert!(part.exists(), "the part a request is writing stays");
    // once nothing claims it, the next sweep takes it
    assert_eq!(expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap(), 1);
    assert!(!part.exists());
}

/// A stale upload of a hash another account has since stored is not that account's renamed
/// part: expiry drops it, and nobody gains access to the stored file (review of the D1 range,
/// finding 1).
#[test]
fn expiry_does_not_promote_a_strangers_file() {
    let _sweep = sweep_lock();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    for who in ["a", "b"] {
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
    }
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-stranger-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let now = 10 * 86_400_000;
    let old = now - UPLOAD_TTL_MS - 1;
    let hash = format!("{:064x}", 7u32);
    let size = 4096u64;
    // Alice claimed one byte of Bob's target a week ago, and nothing of hers is on disk
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
         VALUES (?1,'a',?2,'image/png',1,?3)",
        rusqlite::params![hash, size as i64, old],
    )
    .unwrap();
    // Bob finished it in the meantime
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, vec![9u8; size as usize]).unwrap();
    conn.execute(
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
         VALUES (?1,?2,'image/png',?3,'b',?2,1)",
        rusqlite::params![hash, size as i64, now],
    )
    .unwrap();

    assert_eq!(expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap(), 1);
    let holders: i64 = conn
        .query_row("SELECT count(*) FROM blob_holder WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| r.get(0))
        .unwrap();
    assert_eq!(holders, 0, "a stale row cannot prove bytes that were never sent");
    let uploads: i64 =
        conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(uploads, 0, "the stale row is swept");
    assert!(dest.exists(), "and Bob's file stays");
    let donor: String = conn.query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(donor, "b");
}

/// D1's second review (finding 4): a row whose part cannot be removed used to sit at the head of
/// every sweep, so with a full page of them the rows behind were never reached. The sweep now
/// continues after a keyset cursor: two hundred stuck rows, then one ordinary abandoned upload -
/// the next sweep reaches it.
#[test]
fn a_stuck_head_does_not_starve_the_sweep() {
    let _sweep = sweep_lock();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-head-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let now = 10 * 86_400_000;
    let old = now - UPLOAD_TTL_MS - 1;
    let insert = |hash: &str| {
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',8,'image/png',0,?2)",
            rusqlite::params![hash, old],
        )
        .unwrap();
    };
    for i in 0..200u32 {
        let hash = format!("{:064x}", i + 1);
        insert(&hash);
        let part = sharded(&cfg.blob_dir(), &hash).with_extension("a.part");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::create_dir(&part).unwrap();
        std::fs::write(part.join("held"), b"x").unwrap();
    }
    let victim = format!("{:064x}", 999u32);
    insert(&victim);
    let victim_part = sharded(&cfg.blob_dir(), &victim).with_extension("a.part");
    std::fs::write(&victim_part, vec![1u8; 8]).unwrap();

    let sweep = SweepState::default();
    assert_eq!(
        expire_uploads_with(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set(), &sweep).unwrap(),
        200,
        "the stuck head"
    );
    assert_eq!(
        expire_uploads_with(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set(), &sweep).unwrap(),
        1,
        "the row behind them is reached"
    );
    assert!(!victim_part.exists(), "and swept");
    assert_eq!(
        expire_uploads_with(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set(), &sweep).unwrap(),
        200,
        "the pass after it starts over"
    );
    // leave the process-wide cursor clean for the other tests in this binary
}

/// R4 Hyd-2: if `fs::rename` fails in `settle_chunk`, `blob_promotion` must not be left
/// orphaned (blocking every other account with 409 forever), and on `NotFound` `blob_upload`
/// must be dropped too.
#[test]
fn settle_chunk_rename_error_clears_blob_promotion() {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-hyd2-rename-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let s = shared_for_a(&cfg);
    let bytes = vec![0x42u8; 1024];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    {
        let conn = s.db.write(crate::metrics::Class::Other);
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',?2,'application/octet-stream',?2,0)",
            rusqlite::params![hash, bytes.len() as i64],
        )
        .unwrap();
    }
    // Part file is missing (`NotFound` on rename): `settle_chunk` must clean up both
    // `blob_promotion` and `blob_upload`.
    let err = settle_chunk(&s, &hash, bytes.len() as u64, true, "a").unwrap_err();
    assert_eq!(err.0, StatusCode::CONFLICT, "missing part returns conflict so client restarts");
    let (promos, uploads): (i64, i64) = {
        let conn = s.db.write(crate::metrics::Class::Other);
        (
            conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap(),
            conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap(),
        )
    };
    assert_eq!((promos, uploads), (0, 0), "failed rename must not orphan blob_promotion or missing blob_upload");
}

/// Round 7 (D1 review finding 4): when a takeover's rename fails, the previous owner's bytes at
/// the destination used to lose their last record (both promotions deleted, no blob row, no
/// cleanup row) and no sweep or purge could ever find them. The destination is recorded now.
#[test]
fn a_failed_takeover_rename_keeps_the_destination_tracked() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            FAIL_FINISH_RENAME.with(|c| c.set(false));
        }
    }
    let _reset = Reset;
    let bytes = vec![0x5Fu8; 1024];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let size = bytes.len() as i64;
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r7-rename-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let s = shared_for_a(&cfg);
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    {
        let conn = s.db.write(crate::metrics::Class::Other);
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,'b',?2,'application/octet-stream',?2,0,'renamed')",
            rusqlite::params![hash, size],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
             VALUES (?1,'b',?2,'application/octet-stream',0)",
            rusqlite::params![hash, size],
        )
        .unwrap();
        crate::accounts::suspend(&conn, "b", "takeover", 1).unwrap();
    }
    std::fs::write(&dest, &bytes).unwrap();

    // A sends the whole file; its rename fails after it has taken over B's attribution
    let (_, step) = claim_chunk(&s, &hash, &alice_headers(), (0, size as u64 - 1, size as u64)).unwrap();
    let Chunk::Write { claim, part } = step else { panic!("expected a write") };
    assert!(write_chunk(&part, 0, &bytes, true, &hash).unwrap());
    FAIL_FINISH_RENAME.with(|c| c.set(true));
    let settled = settle_chunk(&s, &hash, size as u64, true, "a");
    drop(claim);
    assert!(settled.is_err(), "the injected rename failure is reported");

    // the bytes at the destination are tracked by something that can remove them
    {
        let conn = s.db.write(crate::metrics::Class::Other);
        let tracked: i64 = conn
            .query_row(
                "SELECT (SELECT count(*) FROM blob_cleanup WHERE hash = ?1 AND name = ?1)
                      + (SELECT count(*) FROM blob_promotion WHERE hash = ?1)
                      + (SELECT count(*) FROM blob WHERE hash = ?1)",
                [&hash],
                |r| r.get(0),
            )
            .unwrap();
        assert!(tracked > 0, "nothing records the destination file any more");
    }
    // B's row still claims the bytes, so the one rule keeps them and the record waits; once
    // that claim is gone (B's client never returns, or an operator purges B) the sweep removes
    // the file it recorded.
    {
        let conn = s.db.write(crate::metrics::Class::Other);
        let sweep = SweepState::default();
        let open = open_set();
        sweep_cleanup_cursor(&conn, &cfg, &open, 200, &sweep.cleanup).unwrap();
        assert!(dest.exists(), "another account's row still claims the bytes");
        conn.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = 'b'", [&hash]).unwrap();
        // the failed takeover left A's own upload row (and its part) behind: a live claim is a
        // reason to keep the destination until the upload resolves, whoever made the cleanup
        // record (round 3 finding 3), so retire it as its expiry would
        conn.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&hash]).unwrap();
        let _ = std::fs::remove_file(sharded(&cfg.blob_dir(), &hash).with_extension("a.part"));
        sweep_cleanup_cursor(&conn, &cfg, &open, 200, &sweep.cleanup).unwrap();
        sweep_cleanup_cursor(&conn, &cfg, &open, 200, &sweep.cleanup).unwrap();
        let left: i64 =
            conn.query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(left, 0, "the sweep could not remove the tracked destination");
        assert_files_accounted(&conn, &cfg);
    }
    assert!(!dest.exists(), "the bytes no owner claims are gone");
    s.shutdown();
}

/// Round 7 (D1 review finding 4, the purge inventory): a promotion with no `blob_upload` row
/// (a crash, or a failed takeover) is the destination's only record. Purging the account must
/// find it too.
#[test]
fn purge_removes_an_attributed_destination_without_an_upload_row() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r7-purge-promo-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let bytes = vec![0x60u8; 512];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, &bytes).unwrap();
    conn.execute("INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',512,'image/png',0)", [&hash])
        .unwrap();

    crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("a".to_string()), "test").unwrap();
    assert!(!dest.exists(), "the attributed destination survived the purge");
    let rows: i64 =
        conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0);
    let queued: i64 =
        conn.query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(queued, 0, "and nothing was left queued for a file that is gone");
}

/// Round 7 (D1 review finding 5): a rename the filesystem refuses (a shard directory root made,
/// a sharing violation) must not stop the server from starting or stall the sweep on the same
/// row for ever. The row and its bytes are kept, and the next attempt tries again.
#[test]
fn startup_keeps_running_when_a_finish_rename_is_refused() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            FAIL_FINISH_RENAME.with(|c| c.set(false));
        }
    }
    let _reset = Reset;
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r7-rename-startup-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let bytes = vec![0x61u8; 2048];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let dest = sharded(&cfg.blob_dir(), &hash);
    let part = part_for(&dest, "a");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &bytes).unwrap();
    {
        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,'a',?2,'application/octet-stream',?2,0,'verified')",
            rusqlite::params![hash, bytes.len() as i64],
        )
        .unwrap();
    }
    FAIL_FINISH_RENAME.with(|c| c.set(true));
    let conn = crate::db::open(&cfg.db_path()).unwrap();
    let s = crate::app::Shared::new(conn, cfg.clone()).expect("a refused rename must not stop the server");
    {
        let conn = s.db.write(crate::metrics::Class::Other);
        let rows: i64 =
            conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1, "the upload and its bytes are kept for the next attempt");
    }
    assert!(part.is_file(), "its bytes are not thrown away");
    s.shutdown();
}

/// Round 7 (D1 review finding 6): a parked (over-quota) upload was re-hashed in full by every
/// expiry sweep and every start, under the writer, for ever - up to 200 x 100 MB a minute while
/// every write waited. The cheap quota check now comes before the hash.
#[test]
fn a_parked_over_quota_upload_is_not_rehashed_by_every_sweep() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-r7-parked-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();
    let bytes = vec![0x62u8; 4096];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let dest = sharded(&cfg.blob_dir(), &hash);
    let part = part_for(&dest, "a");
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &bytes).unwrap();
    let now = 1_790_000_000_000i64;
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
         VALUES (?1,'a',?2,'application/octet-stream',?2,?3,'verified')",
        rusqlite::params![hash, bytes.len() as i64, now],
    )
    .unwrap();
    // a quota one byte short of the file: the grant is refused for now, and every sweep used to
    // read all 4 KB to learn that
    crate::accounts::set_quota(&conn, "a", Some(1), now).unwrap();
    let open = open_set();
    HASHES.with(|c| c.set(0));
    for _ in 0..2 {
        crate::blobs::expire_uploads(&conn, &cfg, now + 60_000, 0, &open).unwrap();
    }
    let hashes = HASHES.with(std::cell::Cell::get);
    assert_eq!(hashes, 0, "a parked upload was read {hashes} times by two sweeps");
    let rows: i64 = conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(rows, 1, "the parked upload and its bytes are kept");
    assert!(part.is_file());
}

/// Round 7 (D1 review finding 6): two parked uploads must not block each other under a quota
/// either one fits, and parked rows must not hold the account's open-upload slots.
#[test]
fn parked_uploads_do_not_block_each_other_or_hold_slots() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    for (n, state) in [(1u8, "verified"), (2, "renamed"), (3, "receiving")] {
        let hash = format!("{:064x}", u32::from(n));
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,'a',100,'application/octet-stream',100,0,?2)",
            rusqlite::params![hash, state],
        )
        .unwrap();
    }
    assert_eq!(crate::accounts::reserved(&conn, "a", None).unwrap(), 100, "only the row still receiving reserves");
    assert_eq!(open_upload_count(&conn, "a").unwrap(), 1, "parked rows do not hold the account's slots");
    // and a parked 100 MB upload finishes once the quota allows it
    assert!(crate::accounts::fits_uploading(&conn, &crate::config::Config::default(), "a", 100, Some("")).unwrap());
}

/// Every file under the blob directory is accounted for: a `blob` row's file, a live upload's
/// part (or the legacy name), an attributed destination, or a `blob_cleanup` record. A file no
/// row and no record names is the leak round 5's finding 2 was about, and every crash cell (and
/// the two-account cases) must leave none (D1 round 7 finding 8).
fn assert_files_accounted(conn: &rusqlite::Connection, cfg: &crate::config::Config) {
    let mut st =
        conn.prepare("SELECT hash, '' FROM blob UNION ALL SELECT hash, account_id FROM blob_promotion").unwrap();
    let named: Vec<(String, String)> =
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap();
    let mut st = conn.prepare("SELECT hash, account_id, legacy FROM blob_upload").unwrap();
    let uploads: Vec<(String, String, bool)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut st = conn.prepare("SELECT hash, name FROM blob_cleanup").unwrap();
    let queued: Vec<(String, String)> =
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap();
    let mut stray = Vec::new();
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(&cfg.blob_dir(), &mut files);
    for path in files {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let hash = name.split('.').next().unwrap_or_default().to_string();
        let stored = name == hash && named.iter().any(|(h, _)| *h == hash);
        let part = uploads.iter().any(|(h, account, legacy)| {
            h == &hash && (name == format!("{hash}.{account}.part") || (*legacy && name == format!("{hash}.part")))
        });
        let tracked = queued.iter().any(|(h, n)| *h == hash && *n == name);
        if !(stored || part || tracked) {
            stray.push(path);
        }
    }
    assert!(stray.is_empty(), "files no row and no cleanup record names: {stray:?}");
}

/// R4 Hyd-3 / R5 Group E (Astra #10) and round 6 (Opus nit N1): a pre-0030 legacy upload whose
/// `<hash>.part` cannot be adopted is cleaned up without losing its row. The injection is
/// deterministic (no Windows open-handle semantics), and the test proves it was REACHED: the
/// adoption attempt counter moves. Then a legacy part that cannot be unlinked at all keeps the
/// row (and so the reservation) until it can.
#[test]
fn legacy_unremovable_part_keeps_row_across_expiry() {
    struct FailAdoptGuard;
    impl Drop for FailAdoptGuard {
        fn drop(&mut self) {
            FAIL_LEGACY_ADOPT_RENAME.with(|c| c.set(false));
        }
    }

    let _sweep = sweep_lock();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate_to(&mut conn, "0034_operator_powers").unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-hyd3-legacy-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();

    let now = 10 * 86_400_000;
    let old_ts = now - UPLOAD_TTL_MS - 1;
    let hash = format!("{:064x}", 91u32);
    conn.execute(
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
         VALUES (?1,4096,'image/png',?2,'a',1024,0)",
        rusqlite::params![hash, old_ts],
    )
    .unwrap();
    crate::db::migrate(&mut conn).unwrap();

    let dest = sharded(&cfg.blob_dir(), &hash);
    let old_part = dest.with_extension("part");
    std::fs::create_dir_all(old_part.parent().unwrap()).unwrap();
    std::fs::write(&old_part, vec![1u8; 1024]).unwrap();

    FAIL_LEGACY_ADOPT_RENAME.with(|c| c.set(true));
    let _guard = FailAdoptGuard;

    // 1. A regular legacy part: adoption is attempted, fails (injected), and the fallback still
    //    removes the old name and the row - never leaving an upload nobody can finish.
    let attempts = LEGACY_ADOPT_ATTEMPTS.with(|c| c.get());
    expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
    assert!(
        LEGACY_ADOPT_ATTEMPTS.with(|c| c.get()) > attempts,
        "the adoption rename was reached, so the injection proves something"
    );
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0, "fallback cleanup dropped the expired upload");
    assert!(!old_part.exists(), "and its legacy <hash>.part");
    assert!(!part_for(&dest, "a").exists(), "no adopted copy was left behind");

    // 2. A legacy part that cannot be unlinked at all (a directory): the row stays with its
    //    reservation, and the next sweep takes both once the path is a plain file again.
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,legacy)
         VALUES (?1,'a',4096,'image/png',1024,?2,1)",
        rusqlite::params![hash, old_ts],
    )
    .unwrap();
    std::fs::create_dir_all(&old_part).unwrap();
    std::fs::write(old_part.join("held"), b"x").unwrap();
    expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1, "an unreadable legacy part keeps its row and its reservation");
    assert!(old_part.exists());

    std::fs::remove_dir_all(&old_part).unwrap();
    std::fs::write(&old_part, vec![1u8; 1024]).unwrap();
    expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
    let rows_after: i64 = conn
        .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| r.get(0))
        .unwrap();
    assert_eq!(rows_after, 0, "once the legacy part can go, so does the row");
    assert!(!old_part.exists());
    assert!(!part_for(&dest, "a").exists());
}

/// R4 Hyd-4 (first half): 200 stuck `blob_cleanup` rows must not starve cleanup of the 201st
/// entry — `sweep_cleanup` advances a keyset cursor across calls.
#[test]
fn a_stuck_cleanup_head_does_not_starve_the_cleanup_sweep() {
    let _sweep = sweep_lock();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-hyd4-cleanup-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();

    for i in 1..=200u32 {
        let hash = format!("{:064x}", i);
        let part = part_for(&sharded(&cfg.blob_dir(), &hash), "a");
        std::fs::create_dir_all(&part).unwrap();
        std::fs::write(part.join("held"), b"x").unwrap();
        let name = part.file_name().unwrap().to_string_lossy().into_owned();
        conn.execute(
            "INSERT INTO blob_cleanup(hash,account_id,name,at) VALUES (?1,'a',?2,1)",
            rusqlite::params![hash, name],
        )
        .unwrap();
    }
    let victim = format!("{:064x}", 999u32);
    let victim_part = part_for(&sharded(&cfg.blob_dir(), &victim), "a");
    std::fs::create_dir_all(victim_part.parent().unwrap()).unwrap();
    std::fs::write(&victim_part, b"removable").unwrap();
    let victim_name = victim_part.file_name().unwrap().to_string_lossy().into_owned();
    conn.execute(
        "INSERT INTO blob_cleanup(hash,account_id,name,at) VALUES (?1,'a',?2,2)",
        rusqlite::params![victim, victim_name],
    )
    .unwrap();

    let now = 10 * 86_400_000;
    let sweep = SweepState::default();
    expire_uploads_with(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set(), &sweep).unwrap();
    assert!(victim_part.exists(), "first page covered the 200 stuck entries");
    expire_uploads_with(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set(), &sweep).unwrap();
    assert!(!victim_part.exists(), "second page moved past the 200 stuck entries and removed the 201st");
    let remaining: i64 =
        conn.query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1", [&victim], |r| r.get(0)).unwrap();
    assert_eq!(remaining, 0, "the 201st cleanup record was cleared");
}

/// R4 Hyd-4 (second half): `expire_uploads` must not promote a crashed rename while the
/// uploading account is suspended; it keeps the row, record and file until resume.
#[test]
fn expiry_does_not_promote_a_crashed_rename_for_a_suspended_account() {
    let _sweep = sweep_lock();
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-hyd4-suspend-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();

    let now = 10 * 86_400_000;
    let old = now - UPLOAD_TTL_MS - 1;
    let hash = format!("{:064x}", 92u32);
    let size = 4096u64;
    let dest = sharded(&cfg.blob_dir(), &hash);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, vec![7u8; size as usize]).unwrap();
    conn.execute(
        "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',?2,'image/png',0)",
        rusqlite::params![hash, size as i64],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
         VALUES (?1,'a',?2,'image/png',?2,?3)",
        rusqlite::params![hash, size as i64, old],
    )
    .unwrap();
    crate::accounts::suspend(&conn, "a", "hyd4-test", now).unwrap();

    expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
    let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    let up: i64 = conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    let promo: i64 =
        conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!((blob, up, promo), (0, 1, 1), "suspended account: deferred without dropping row or record");
    assert!(dest.exists(), "verified file stays on disk until resume");

    crate::accounts::resume(&conn, "a", now).unwrap();
    expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
    let blob_after: i64 =
        conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&hash], |r| r.get(0)).unwrap();
    let up_after: i64 =
        conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    let promo_after: i64 =
        conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!((blob_after, up_after, promo_after), (1, 0, 0), "after resume, expiry finishes the promotion");
    assert!(dest.exists());
}

/// Group (A) (Astra #2): while a chunk request holds its upload claim before settling, HEAD
/// must return identical status and `upload-offset` headers for an absent hash and for private
/// blobs of different sizes stored by another account; afterwards both paths finish cleanly.
#[test]
fn group_a_inflight_head_progress_parity_matrix() {
    let dir = TempDir(std::env::temp_dir().join(format!("chorus-group-a-inflight-{}", rand::random::<u64>())));
    std::fs::create_dir_all(dir.0.clone()).unwrap();
    let mut cfg = crate::config::Config::default();
    cfg.server.data_dir = dir.0.clone();

    let tiny = vec![1u8; 100];
    let small = vec![2u8; 512];
    let big = vec![3u8; 4096];
    let h = |b: &[u8]| format!("{:x}", Sha256::digest(b));
    let targets = [
        ("absent", h(b"group-a-absent-inflight")),
        ("private_100B", h(&tiny)),
        ("private_512B", h(&small)),
        ("private_4096B", h(&big)),
    ];

    let mut baseline_first: Option<(u16, Option<String>)> = None;
    let mut baseline_second: Option<(u16, Option<String>)> = None;
    for (label, target) in &targets {
        let s = shared_for_a(&cfg);
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
            for bytes in [&tiny, &small, &big] {
                let bh = h(bytes);
                let dest = sharded(&cfg.blob_dir(), &bh);
                std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                std::fs::write(&dest, bytes).unwrap();
                conn.execute(
                    "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                     VALUES (?1,?2,'application/octet-stream',0,'b',?2,1)",
                    rusqlite::params![bh, bytes.len() as i64],
                )
                .unwrap();
            }
        }
        let headers = alice_headers();
        // 1. First chunk 0-255/1024 claimed and held before write settles.
        let (_, step1) = claim_chunk(&s, target, &headers, (0, 255, 1024)).unwrap();
        let head1 = match head_lookup(&s, target, &headers).unwrap() {
            HeadStep::Answer(r) => (
                r.status().as_u16(),
                r.headers().get("upload-offset").and_then(|v| v.to_str().ok()).map(str::to_string),
            ),
            HeadStep::Verify { .. } => panic!("{label}: busy HEAD must not verify"),
        };
        // Write first chunk and release claim.
        match step1 {
            Chunk::Write { claim, part } => {
                assert!(!write_chunk(&part, 0, &[9u8; 256], false, target).unwrap());
                drop(claim);
            }
            Chunk::Answer(_) => panic!("{label}: expected Write"),
        }
        // 2. Second chunk 256-511/1024 claimed and held before write settles.
        let (_, step2) = claim_chunk(&s, target, &headers, (256, 511, 1024)).unwrap();
        let head2 = match head_lookup(&s, target, &headers).unwrap() {
            HeadStep::Answer(r) => (
                r.status().as_u16(),
                r.headers().get("upload-offset").and_then(|v| v.to_str().ok()).map(str::to_string),
            ),
            HeadStep::Verify { .. } => panic!("{label}: busy HEAD must not verify"),
        };
        drop(step2);
        if let Some(expected) = &baseline_first {
            assert_eq!(&head1, expected, "in-flight first-chunk HEAD diverged for {label}");
        } else {
            baseline_first = Some(head1);
        }
        if let Some(expected) = &baseline_second {
            assert_eq!(&head2, expected, "in-flight second-chunk HEAD diverged for {label}");
        } else {
            baseline_second = Some(head2);
        }
        s.shutdown();
    }
    // 3. Verify successful final uploads on both absent and private paths.
    let fresh = vec![0x42u8; 1024];
    let fresh_hash = h(&fresh);
    for (label, bytes, pre_stored) in [("absent_final", &fresh, false), ("private_final", &big, true)] {
        let s = shared_for_a(&cfg);
        let target = h(bytes);
        if pre_stored {
            let dest = sharded(&cfg.blob_dir(), &target);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::write(&dest, bytes).unwrap();
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
            conn.execute(
                "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                 VALUES (?1,?2,'application/octet-stream',0,'b',?2,1)",
                rusqlite::params![target, bytes.len() as i64],
            )
            .unwrap();
        }
        let total = bytes.len() as u64;
        let mid = total / 2;
        let headers = alice_headers();
        let (_, s1) = claim_chunk(&s, &target, &headers, (0, mid - 1, total)).unwrap();
        let Chunk::Write { claim, part } = s1 else { panic!("{label}: chunk 1 write") };
        assert!(!write_chunk(&part, 0, &bytes[..mid as usize], false, &target).unwrap());
        drop(claim);
        let (_, s2) = claim_chunk(&s, &target, &headers, (mid, total - 1, total)).unwrap();
        let Chunk::Write { claim, part } = s2 else { panic!("{label}: chunk 2 write") };
        assert!(write_chunk(&part, mid, &bytes[mid as usize..], true, &target).unwrap());
        let resp = settle_chunk(&s, &target, total, true, "a").unwrap();
        drop(claim);
        assert_eq!(resp.status(), StatusCode::CREATED, "{label}: final settle");
        let HeadStep::Answer(head_done) = head_lookup(&s, &target, &headers).unwrap() else {
            panic!("{label}: completed HEAD");
        };
        assert_eq!(head_done.status(), StatusCode::OK, "{label}: readable after finish");
        assert_eq!(
            head_done.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()),
            Some(total.to_string().as_str())
        );
        assert!(!part.exists(), "{label}: part cleaned up");
        s.shutdown();
    }
    let _ = fresh_hash;
}

/// Group (A) (Astra #11): replaying provisional migrations 0030+ against an already-upgraded
/// populated database must succeed and preserve completed holders and uploads.
#[test]
fn group_a_provisional_migrations_replay_cleanly_on_populated_db() {
    let mut conn = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut conn).unwrap();
    for who in ["a", "b"] {
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
    }
    let hash = format!("{:064x}", 111u32);
    conn.execute(
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
         VALUES (?1,128,'image/png',10,'b',128,1)",
        [&hash],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,'a',128,1,1)",
        [&hash],
    )
    .unwrap();
    let up = format!("{:064x}", 112u32);
    conn.execute(
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
         VALUES (?1,'a',512,'image/png',256,20)",
        [&up],
    )
    .unwrap();

    let v29 = crate::db::MIGRATIONS.iter().position(|(n, _)| *n == "0034_operator_powers").unwrap() + 1;
    crate::db::set_meta(&conn, "schema_version", &v29.to_string()).unwrap();
    // its record must be the entry at that version (round 3 finding 8): a version with a later
    // name is another build's database, not one a replay may touch
    crate::db::set_meta(&conn, "last_migration", crate::db::MIGRATIONS[v29 - 1].0).unwrap();
    crate::db::migrate(&mut conn).unwrap();

    let held: i64 = conn
        .query_row(
            "SELECT received FROM blob_holder WHERE hash = ?1 AND account_id = 'a' AND is_complete = 1",
            [&hash],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(held, 128, "completed holder preserved across migration replay");
    let rec: i64 = conn
        .query_row("SELECT received FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&up], |r| r.get(0))
        .unwrap();
    assert_eq!(rec, 256, "in-progress upload preserved across migration replay");
}

/// Group (B) (Astra #1, #3, #9): crash-injection matrix across crash states and entry points
/// (`HEAD`, `PUT`, `settle`, `expiry`, `startup`), verifying verified parts always replace old
/// `dest` (keeping foreign-owner guard), orphan `blob_promotion` rows (with/without `dest`) are
/// repaired, 0-byte parts are removed, and both legacy part names are retired together.
#[test]
fn group_b_crash_injection_matrix() {
    let _sweep = sweep_lock();
    let good = vec![0x5Au8; 2048];
    let good_hash = format!("{:x}", Sha256::digest(&good));
    let stale_dest_bytes = vec![0x11u8; 2048];
    let bad_bytes = vec![0xEEu8; 2048];

    // 1. Pre-rename states with different bytes at `dest`: both WITH and WITHOUT our own
    //    `blob_promotion` row, HEAD must rename the verified part over `dest` (never discard
    //    `part` or 409) and the reopened stored file must hash to `good_hash` (Astra #1).
    for (label, with_promo) in [("pre_rename_with_promo", true), ("pre_rename_without_promo", false)] {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-gb-a1-{label}-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let dest = sharded(&cfg.blob_dir(), &good_hash);
        let part = part_for(&dest, "a");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &stale_dest_bytes).unwrap();
        std::fs::write(&part, &good).unwrap();
        {
            let mut conn = crate::db::open(&cfg.db_path()).unwrap();
            crate::db::migrate(&mut conn).unwrap();
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
            conn.execute(
                "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
                 VALUES ('a-device','a','a','a','cli','k',0)",
                [],
            )
            .unwrap();
            let now = crate::now_ms();
            conn.execute(
                "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,'a-device',?2,?3)",
                rusqlite::params![crate::auth::hash("t"), now, now + 3_600_000],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',?2,'application/octet-stream',?2,?3)",
                rusqlite::params![good_hash, good.len() as i64, now],
            )
            .unwrap();
            if with_promo {
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                     VALUES (?1,'a',?2,'application/octet-stream',?3)",
                    rusqlite::params![good_hash, good.len() as i64, now],
                )
                .unwrap();
            }
        }
        let conn = crate::db::open(&cfg.db_path()).unwrap();
        let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
        let step = head_lookup(&s, &good_hash, &alice_headers()).unwrap();
        let HeadStep::Verify { account, size, mime, claim, part: vpart } = step else {
            panic!("{label}: expected HeadStep::Verify for full part");
        };
        assert!(file_matches(&vpart, &good_hash).unwrap());
        let resp = head_settle(&s, &good_hash, &account, size, &mime, &vpart, true, claim)
            .unwrap_or_else(|e| panic!("{label}: head_settle failed with {:?} {}", e.0, e.1));
        assert_eq!(resp.status(), StatusCode::OK, "{label}: HEAD must complete verified part");
        s.shutdown();
        drop(s);

        // Reopen and verify stored digest matches `good_hash`, not `stale_dest_bytes`.
        assert!(file_matches(&dest, &good_hash).unwrap(), "{label}: stored dest must match verified digest");
        assert!(!part.exists(), "{label}: part was renamed into dest");
        let conn = crate::db::open(&cfg.db_path()).unwrap();
        let blob_ok: i64 = conn
            .query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&good_hash], |r| r.get(0))
            .unwrap();
        let promo_left: i64 =
            conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&good_hash], |r| r.get(0)).unwrap();
        assert_eq!((blob_ok, promo_left), (1, 0), "{label}: promoted and lock cleared");
    }

    // 2. A stale foreign attribution no longer locks anyone out (round 6, Opus 1 / D-455): 'b'
    //    owns `blob_promotion` with its own live row, and 'a' settles a hash-verified part. 'a'
    //    takes the attribution over and is granted the file; the stale (unverified) `dest` is
    //    replaced by the verified bytes, not adopted.
    {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-gb-foreign-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let dest = sharded(&cfg.blob_dir(), &good_hash);
        let part = part_for(&dest, "a");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &stale_dest_bytes).unwrap();
        std::fs::write(&part, &good).unwrap();
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
            for who in ["a", "b"] {
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                     VALUES (?1,?2,?3,'application/octet-stream',?3,0)",
                    rusqlite::params![good_hash, who, good.len() as i64],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                 VALUES (?1,'b',?2,'application/octet-stream',0)",
                rusqlite::params![good_hash, good.len() as i64],
            )
            .unwrap();
        }
        let claim = s.claim_upload(&good_hash, "a").unwrap();
        let r = head_settle(&s, &good_hash, "a", good.len() as u64, "application/octet-stream", &part, true, claim)
            .unwrap_or_else(|e| panic!("a verified sender must not be refused: {:?} {}", e.0, e.1));
        assert_eq!(r.status(), StatusCode::OK, "the same answer as an absent hash");
        assert!(file_matches(&dest, &good_hash).unwrap(), "the verified bytes are stored, not the stale ones");
        let donor: String =
            s.db.write(crate::metrics::Class::Other)
                .query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&good_hash], |r| r.get(0))
                .unwrap();
        assert_eq!(donor, "a");
        s.shutdown();
    }

    // 3. Orphan `blob_promotion` (neither `blob` nor `blob_upload` exists), with and without
    //    `dest` on disk, repaired across entry points (`startup`, `expiry`, `settle`) (Astra #3).
    for entry in ["startup", "expiry", "settle"] {
        for with_dest in [false, true] {
            let dir = TempDir(
                std::env::temp_dir().join(format!("chorus-gb-orphan-{entry}-{with_dest}-{}", rand::random::<u64>())),
            );
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let dest = sharded(&cfg.blob_dir(), &good_hash);
            if with_dest {
                std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                std::fs::write(&dest, &stale_dest_bytes).unwrap();
            }
            let mut conn = crate::db::open(&cfg.db_path()).unwrap();
            crate::db::migrate(&mut conn).unwrap();
            for who in ["a", "b"] {
                conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who])
                    .unwrap();
            }
            conn.execute(
                "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                 VALUES (?1,'b',?2,'application/octet-stream',0)",
                rusqlite::params![good_hash, good.len() as i64],
            )
            .unwrap();

            match entry {
                "startup" => {
                    let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
                    let promos: i64 = s
                        .db
                        .write(crate::metrics::Class::Other)
                        .query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&good_hash], |r| r.get(0))
                        .unwrap();
                    assert_eq!(promos, 0, "startup repaired orphan blob_promotion (with_dest={with_dest})");
                    assert!(!dest.exists(), "startup removed orphaned dest (with_dest={with_dest})");
                    s.shutdown();
                }
                "expiry" => {
                    expire_uploads(&conn, &cfg, crate::now_ms(), UPLOAD_TTL_MS, &open_set()).unwrap();
                    let promos: i64 = conn
                        .query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&good_hash], |r| r.get(0))
                        .unwrap();
                    assert_eq!(promos, 0, "expiry repaired orphan blob_promotion (with_dest={with_dest})");
                    assert!(!dest.exists(), "expiry removed orphaned dest (with_dest={with_dest})");
                }
                "settle" => {
                    // Even without startup/expiry running first, another account's valid settle
                    // repairs an orphan promotion and stores its own verified bytes.
                    let part_a = part_for(&dest, "a");
                    std::fs::create_dir_all(part_a.parent().unwrap()).unwrap();
                    std::fs::write(&part_a, &good).unwrap();
                    conn.execute(
                        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                         VALUES (?1,'a',?2,'application/octet-stream',?2,0)",
                        rusqlite::params![good_hash, good.len() as i64],
                    )
                    .unwrap();
                    let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
                    // Re-inject the orphan row right before settle to test settle's own repair path.
                    s.db.write(crate::metrics::Class::Other)
                        .execute(
                            "INSERT OR REPLACE INTO blob_promotion(hash,account_id,size,mime,at)
                             VALUES (?1,'b',?2,'application/octet-stream',0)",
                            rusqlite::params![good_hash, good.len() as i64],
                        )
                        .unwrap();
                    let resp = settle_chunk(&s, &good_hash, good.len() as u64, true, "a")
                        .unwrap_or_else(|e| panic!("settle over orphan failed: {:?} {}", e.0, e.1));
                    assert_eq!(resp.status(), StatusCode::CREATED);
                    assert!(file_matches(&dest, &good_hash).unwrap(), "settle wrote verified bytes");
                    s.shutdown();
                }
                _ => unreachable!(),
            }
        }
    }

    // 4. Empty 0-byte part on HEAD must be unlinked (not orphaned) when HEAD drops the row (Astra #9).
    {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-gb-empty-part-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let h_empty = format!("{:064x}", 901u32);
        let part = part_for(&sharded(&cfg.blob_dir(), &h_empty), "a");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, b"").unwrap();
        s.db.write(crate::metrics::Class::Other)
            .execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',1024,'application/octet-stream',0,0)",
                [&h_empty],
            )
            .unwrap();
        let HeadStep::Answer(r) = head_lookup(&s, &h_empty, &alice_headers()).unwrap() else {
            panic!("empty part should answer 404");
        };
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        assert!(!part.exists(), "0-byte part file must be removed when HEAD drops stale row");
        s.shutdown();
    }

    // 5. Dual legacy part names (`<hash>.a.part` AND `<hash>.part`) surviving until settlement
    //    or drop must BOTH be cleaned up (Astra #9).
    for (label, matches) in [("legacy_dual_verified", true), ("legacy_dual_mismatch", false)] {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-gb-{label}-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let dest = sharded(&cfg.blob_dir(), &good_hash);
        let primary = part_for(&dest, "a");
        let legacy_old = dest.with_extension("part");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&primary, if matches { &good } else { &bad_bytes }).unwrap();
        std::fs::write(&legacy_old, &bad_bytes).unwrap();
        s.db.write(crate::metrics::Class::Other)
            .execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,legacy)
                 VALUES (?1,'a',?2,'application/octet-stream',?2,0,1)",
                rusqlite::params![good_hash, good.len() as i64],
            )
            .unwrap();
        let res = settle_chunk(&s, &good_hash, good.len() as u64, matches, "a");
        if matches {
            assert_eq!(res.unwrap().status(), StatusCode::CREATED, "{label}");
            assert!(file_matches(&dest, &good_hash).unwrap());
        } else {
            assert_eq!(res.unwrap_err().0, StatusCode::BAD_REQUEST, "{label}");
        }
        assert!(!primary.exists(), "{label}: primary part must be gone");
        assert!(!legacy_old.exists(), "{label}: legacy <hash>.part must also be cleaned up");
        s.shutdown();
    }
}

/// Group (B) (Astra #3 & #9): an injected SQL error on the second deletion must roll back the
/// first deletion atomically (never stranding `blob_promotion`), and a non-NotFound metadata
/// error on HEAD must return 500 without deleting `blob_upload` or `blob_promotion`.
#[test]
fn group_b_atomic_rollback_and_metadata_error_preserve_rows() {
    let _sweep = sweep_lock();
    let h_stale = format!("{:064x}", 902u32);
    let h_meta = format!("{:064x}", 903u32);

    // 1. Injected failure on `DELETE FROM blob_promotion` during stale HEAD cleanup and expiry:
    //    must roll back `DELETE FROM blob_upload` so `blob_promotion` is never stranded.
    for mode in ["head_stale", "expiry_stale"] {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-gb-rollback-{mode}-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',1024,'application/octet-stream',1024,0)",
                [&h_stale],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                 VALUES (?1,'a',1024,'application/octet-stream',0)",
                [&h_stale],
            )
            .unwrap();
            conn.execute_batch(
                "CREATE TRIGGER fail_promo_del BEFORE DELETE ON blob_promotion
                 BEGIN SELECT RAISE(ABORT, 'injected_second_delete_fail'); END;",
            )
            .unwrap();
        }
        if mode == "head_stale" {
            assert!(head_lookup(&s, &h_stale, &alice_headers()).is_err(), "injected error surfaces");
        } else {
            let conn = s.db.write(crate::metrics::Class::Other);
            assert!(
                expire_uploads(&conn, &cfg, 10 * 86_400_000, UPLOAD_TTL_MS, &open_set()).is_err(),
                "injected error surfaces"
            );
        }
        let (ups, promos): (i64, i64) = {
            let conn = s.db.write(crate::metrics::Class::Other);
            (
                conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&h_stale], |r| r.get(0)).unwrap(),
                conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&h_stale], |r| r.get(0))
                    .unwrap(),
            )
        };
        assert_eq!(
            (ups, promos),
            (1, 1),
            "{mode}: rollback must preserve blob_upload alongside blob_promotion (never strand 0,1)"
        );
        s.shutdown();
    }

    // 2. Non-NotFound metadata error on HEAD (directory at part path) must return 500 without
    //    deleting `blob_upload` or `blob_promotion` (Astra #9).
    {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-gb-meta-err-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let part = part_for(&sharded(&cfg.blob_dir(), &h_meta), "a");
        std::fs::create_dir_all(&part).unwrap();
        std::fs::write(part.join("held"), b"x").unwrap();
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',1024,'application/octet-stream',512,0)",
                [&h_meta],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                 VALUES (?1,'a',1024,'application/octet-stream',0)",
                [&h_meta],
            )
            .unwrap();
        }
        let err = match head_lookup(&s, &h_meta, &alice_headers()) {
            Err(e) => e,
            Ok(_) => panic!("non-regular part / metadata error must not silently drop upload"),
        };
        assert_eq!(err.0, StatusCode::INTERNAL_SERVER_ERROR);
        let (ups, promos): (i64, i64) = {
            let conn = s.db.write(crate::metrics::Class::Other);
            (
                conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&h_meta], |r| r.get(0)).unwrap(),
                conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&h_meta], |r| r.get(0)).unwrap(),
            )
        };
        assert_eq!((ups, promos), (1, 1), "HEAD metadata error must keep row and promotion intact");
        s.shutdown();
    }
}

/// Group (D) (Astra #6): operator suspension or quota cut committed on a separate SQLite
/// connection (CLI) must never slip between the authorization/quota check and the grant. Every
/// entry point (`expiry`, `HEAD` recovery, `PUT` recovery, `PUT` settle new/proof, `HEAD`
/// settle) reads suspension and quota inside the same IMMEDIATE transaction as the grant, and
/// preserves prepared bytes so recovery finishes after resume.
#[test]
fn group_d_operator_changes_on_separate_connection_are_atomic_with_grant() {
    let _sweep = sweep_lock();
    let bytes = vec![0x77u8; 2048];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let now = 10 * 86_400_000i64;
    let old = now - UPLOAD_TTL_MS - 1;

    #[derive(Clone, Copy)]
    enum Entry {
        ExpiryPostRename,
        HeadPostRename,
        PutPostRename,
        PutSettleNew,
        PutSettleProof,
        HeadSettleFullPart,
    }
    #[derive(Clone, Copy)]
    enum OpAction {
        Suspend,
        LowerQuota,
    }
    const MATRIX: &[(&str, Entry, OpAction)] = &[
        ("expiry_post_rename_suspend", Entry::ExpiryPostRename, OpAction::Suspend),
        ("head_post_rename_suspend", Entry::HeadPostRename, OpAction::Suspend),
        ("put_post_rename_suspend", Entry::PutPostRename, OpAction::Suspend),
        ("put_settle_new_suspend", Entry::PutSettleNew, OpAction::Suspend),
        ("put_settle_new_quota", Entry::PutSettleNew, OpAction::LowerQuota),
        ("put_settle_proof_suspend", Entry::PutSettleProof, OpAction::Suspend),
        ("put_settle_proof_quota", Entry::PutSettleProof, OpAction::LowerQuota),
        ("head_settle_full_part_suspend", Entry::HeadSettleFullPart, OpAction::Suspend),
        ("head_settle_full_part_quota", Entry::HeadSettleFullPart, OpAction::LowerQuota),
    ];

    for &(label, entry, action) in MATRIX {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-gd-{label}-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let dest = sharded(&cfg.blob_dir(), &hash);
        let part = part_for(&dest, "a");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();

        // Seed on-disk WAL database with account 'a' (+ 'b' for proof) and session "t".
        {
            let mut conn = crate::db::open(&cfg.db_path()).unwrap();
            crate::db::migrate(&mut conn).unwrap();
            for who in ["a", "b"] {
                conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who])
                    .unwrap();
            }
            conn.execute(
                "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
                 VALUES ('a-device','a','a','a','cli','k',0)",
                [],
            )
            .unwrap();
            let real_now = crate::now_ms();
            conn.execute(
                "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,'a-device',?2,?3)",
                rusqlite::params![crate::auth::hash("t"), real_now, real_now + 3_600_000],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',?2,'application/octet-stream',?2,?3)",
                rusqlite::params![hash, bytes.len() as i64, old],
            )
            .unwrap();
            match entry {
                Entry::ExpiryPostRename | Entry::HeadPostRename | Entry::PutPostRename => {
                    std::fs::write(&dest, &bytes).unwrap();
                    conn.execute(
                        "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                         VALUES (?1,'a',?2,'application/octet-stream',0)",
                        rusqlite::params![hash, bytes.len() as i64],
                    )
                    .unwrap();
                }
                Entry::PutSettleNew | Entry::HeadSettleFullPart => {
                    std::fs::write(&part, &bytes).unwrap();
                }
                Entry::PutSettleProof => {
                    std::fs::write(&dest, &bytes).unwrap();
                    std::fs::write(&part, &bytes).unwrap();
                    conn.execute(
                        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                         VALUES (?1,?2,'application/octet-stream',0,'b',?2,1)",
                        rusqlite::params![hash, bytes.len() as i64],
                    )
                    .unwrap();
                }
            }
        }

        let conn1 = crate::db::open(&cfg.db_path()).unwrap();
        let s = crate::app::Shared::new(conn1, cfg.clone()).unwrap();

        // Separate CLI connection holds an uncommitted IMMEDIATE transaction that writes the
        // suspension or quota cut, signals the server thread to enter, waits briefly so any
        // non-IMMEDIATE read on the server side would observe the old snapshot, then commits.
        let (tx_ready, rx_ready) = std::sync::mpsc::channel();
        let db_path = cfg.db_path();
        let op_thread = std::thread::spawn(move || {
            let conn2 = crate::db::open(&db_path).unwrap();
            let tx = rusqlite::Transaction::new_unchecked(&conn2, rusqlite::TransactionBehavior::Immediate).unwrap();
            match action {
                OpAction::Suspend => {
                    tx.execute(
                        "INSERT INTO account_operator(account_id, suspended_at, suspend_reason)
                         VALUES ('a', ?1, 'cli-race')
                         ON CONFLICT(account_id) DO UPDATE SET suspended_at = ?1, suspend_reason = 'cli-race'",
                        rusqlite::params![now],
                    )
                    .unwrap();
                }
                OpAction::LowerQuota => {
                    tx.execute(
                        "INSERT INTO account_operator(account_id, quota_bytes, quota_set_at)
                         VALUES ('a', 1, ?1)
                         ON CONFLICT(account_id) DO UPDATE SET quota_bytes = 1, quota_set_at = ?1",
                        rusqlite::params![now],
                    )
                    .unwrap();
                }
            }
            tx_ready.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(120));
            tx.commit().unwrap();
        });

        rx_ready.recv().unwrap();
        match entry {
            Entry::ExpiryPostRename => {
                let conn = s.db.write(crate::metrics::Class::Other);
                expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
            }
            Entry::HeadPostRename => {
                let res = head_lookup(&s, &hash, &alice_headers());
                if let Ok(HeadStep::Answer(r)) = res {
                    assert_eq!(r.status(), StatusCode::NOT_FOUND, "{label}: suspended HEAD must answer 404");
                } else {
                    panic!("{label}: unexpected HEAD outcome while suspended");
                }
            }
            Entry::PutPostRename => {
                let err =
                    match claim_chunk(&s, &hash, &alice_headers(), (0, bytes.len() as u64 - 1, bytes.len() as u64)) {
                        Err(e) => e,
                        Ok(_) => panic!("{label}: suspended PUT must not promote"),
                    };
                assert_eq!(err.0, StatusCode::FORBIDDEN, "{label}");
            }
            Entry::PutSettleNew | Entry::PutSettleProof => {
                let err = settle_chunk(&s, &hash, bytes.len() as u64, true, "a").unwrap_err();
                match action {
                    OpAction::Suspend => assert_eq!(err.0, StatusCode::FORBIDDEN, "{label}"),
                    OpAction::LowerQuota => assert_eq!(err.0, StatusCode::INSUFFICIENT_STORAGE, "{label}"),
                }
            }
            Entry::HeadSettleFullPart => {
                let claim = s.claim_upload(&hash, "a").unwrap();
                let res =
                    head_settle(&s, &hash, "a", bytes.len() as u64, "application/octet-stream", &part, true, claim);
                match action {
                    OpAction::Suspend => assert_eq!(res.unwrap().status(), StatusCode::NOT_FOUND, "{label}"),
                    OpAction::LowerQuota => {
                        assert_eq!(res.unwrap_err().0, StatusCode::INSUFFICIENT_STORAGE, "{label}")
                    }
                }
            }
        }
        op_thread.join().unwrap();

        // Verify NO grant landed for 'a'.
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            match entry {
                Entry::PutSettleProof => {
                    let holders: i64 = conn
                        .query_row(
                            "SELECT count(*) FROM blob_holder WHERE hash = ?1 AND account_id = 'a' AND is_complete = 1",
                            [&hash],
                            |r| r.get(0),
                        )
                        .unwrap();
                    assert_eq!(holders, 0, "{label}: operator policy won — no holder granted");
                }
                _ => {
                    let blobs: i64 =
                        conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
                    assert_eq!(blobs, 0, "{label}: operator policy won — no blob granted");
                }
            }
        }

        // When suspended, verify prepared bytes remain recoverable after resume on the CLI connection.
        if matches!(action, OpAction::Suspend) {
            {
                let conn2 = crate::db::open(&cfg.db_path()).unwrap();
                crate::accounts::resume(&conn2, "a", now + 1).unwrap();
            }
            match entry {
                Entry::ExpiryPostRename => {
                    let conn = s.db.write(crate::metrics::Class::Other);
                    expire_uploads(&conn, &cfg, now + 2, UPLOAD_TTL_MS, &open_set()).unwrap();
                    let blobs: i64 = conn
                        .query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&hash], |r| {
                            r.get(0)
                        })
                        .unwrap();
                    assert_eq!(blobs, 1, "{label}: recovered after resume");
                }
                Entry::HeadPostRename | Entry::PutPostRename => {
                    let HeadStep::Answer(r) = head_lookup(&s, &hash, &alice_headers()).unwrap() else {
                        panic!("{label}: expected post-rename recovery on HEAD after resume");
                    };
                    assert_eq!(r.status(), StatusCode::OK, "{label}: recovered after resume");
                }
                Entry::PutSettleNew | Entry::PutSettleProof | Entry::HeadSettleFullPart => {
                    assert!(part.exists(), "{label}: verified part kept across suspension");
                    let resp = settle_chunk(&s, &hash, bytes.len() as u64, true, "a").unwrap();
                    assert_eq!(resp.status(), StatusCode::CREATED, "{label}: settles cleanly after resume");
                }
            }
        }
        s.shutdown();
    }
}

/// Group (C) (Astra #4 & #5): account purge completeness and upload-purge coordination matrix.
/// Covers every on-disk location (`partial part`, `dual legacy parts`, `post-rename dest`,
/// `locked post-rename dest surviving reopen`, `final blob`), a paused in-flight write racing a
/// separate-connection CLI purge, and a stale direct settle after purge — asserting zero private
/// bytes, zero `blob`, and zero `blob_holder` rows survive or reappear.
#[test]
fn group_c_purge_completeness_and_inflight_coordination_matrix() {
    let _sweep = sweep_lock();

    // 1. Post-rename crash state (dest on disk, blob_promotion('x'), no blob row, no op):
    //    (a) removable dest -> bytes and rows gone immediately after purge + reopen;
    //    (b) locked/unremovable dest -> pending blob_cleanup survives reopen and sweeps once released.
    for locked in [false, true] {
        let dir =
            TempDir(std::env::temp_dir().join(format!("chorus-gc-postrename-{locked}-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let private = vec![0x33u8; 2048];
        let hash = format!("{:x}", Sha256::digest(&private));
        let dest = sharded(&cfg.blob_dir(), &hash);
        if locked {
            std::fs::create_dir_all(&dest).unwrap();
            std::fs::write(dest.join("held"), b"x").unwrap();
        } else {
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::write(&dest, &private).unwrap();
        }
        {
            let mut conn = crate::db::open(&cfg.db_path()).unwrap();
            crate::db::migrate(&mut conn).unwrap();
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('x','person','x',0)", []).unwrap();
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,'x',?2,'application/octet-stream',?2,0,'renamed')",
                rusqlite::params![hash, private.len() as i64],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                 VALUES (?1,'x',?2,'application/octet-stream',0)",
                rusqlite::params![hash, private.len() as i64],
            )
            .unwrap();
            crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("x".to_string()), "test").unwrap();
        }
        // Reopen and verify state.
        let conn = crate::db::open(&cfg.db_path()).unwrap();
        let promos: i64 =
            conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        let pending: i64 = conn
            .query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1 AND name = ?1", [&hash], |r| r.get(0))
            .unwrap();
        assert_eq!(promos, 0, "locked={locked}: attribution deleted");
        if locked {
            assert_eq!(pending, 1, "locked post-rename dest must persist pending blob_cleanup across reopen");
            std::fs::remove_dir_all(&dest).unwrap();
            std::fs::write(&dest, &private).unwrap();
            expire_uploads(&conn, &cfg, crate::now_ms(), UPLOAD_TTL_MS, &open_set()).unwrap();
            assert!(!dest.exists(), "expiry sweep removed previously locked post-rename dest");
            let after: i64 =
                conn.query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
            assert_eq!(after, 0, "cleanup record cleared after unlink");
        } else {
            assert!(!dest.exists(), "purge must delete attributed post-rename dest bytes (Astra #4)");
            assert_eq!(pending, 0, "cleanup record cleared after successful unlink");
        }
    }

    // 2. Paused in-flight upload racing a separate-connection CLI account purge (Astra #5):
    //    both for a new blob AND for a proof of another account's stored blob, plus an
    //    intermediate-only paused chunk. After both threads finish, no part, blob, or holder
    //    for 'x' may exist.
    for mode in ["new_blob_final", "proof_final", "intermediate_chunk"] {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-gc-race-{mode}-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let payload = vec![0x44u8; 2048];
        let hash = format!("{:x}", Sha256::digest(&payload));
        let dest = sharded(&cfg.blob_dir(), &hash);
        let part_x = part_for(&dest, "x");
        {
            let mut conn = crate::db::open(&cfg.db_path()).unwrap();
            crate::db::migrate(&mut conn).unwrap();
            for who in ["x", "b"] {
                conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who])
                    .unwrap();
            }
            conn.execute(
                "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
                 VALUES ('x-dev','x','x','x','cli','k',0)",
                [],
            )
            .unwrap();
            let now = crate::now_ms();
            conn.execute(
                "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,'x-dev',?2,?3)",
                rusqlite::params![crate::auth::hash("xt"), now, now + 3_600_000],
            )
            .unwrap();
            if mode == "proof_final" {
                std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                std::fs::write(&dest, &payload).unwrap();
                conn.execute(
                    "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                     VALUES (?1,?2,'application/octet-stream',0,'b',?2,1)",
                    rusqlite::params![hash, payload.len() as i64],
                )
                .unwrap();
            }
        }
        let conn1 = crate::db::open(&cfg.db_path()).unwrap();
        let s = crate::app::Shared::new(conn1, cfg.clone()).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Bearer xt".parse().unwrap());

        let (end, complete) =
            if mode == "intermediate_chunk" { (511u64, false) } else { (payload.len() as u64 - 1, true) };
        let total = payload.len() as u64;
        let (_, step) = claim_chunk(&s, &hash, &headers, (0, end, total)).unwrap();
        let Chunk::Write { claim, part } = step else { panic!("{mode}: expected Write") };
        // Part file does NOT exist on disk yet — upload is paused right before creating it!
        assert!(!part.exists());

        let cfg_purge = cfg.clone();
        let (tx_purge_started, rx_purge_started) = std::sync::mpsc::channel();
        let purge_thread = std::thread::spawn(move || {
            let mut conn2 = crate::db::open(&cfg_purge.db_path()).unwrap();
            tx_purge_started.send(()).unwrap();
            crate::purge::run(&cfg_purge, &mut conn2, &crate::purge::Target::Account("x".to_string()), "test").unwrap();
        });
        rx_purge_started.recv().unwrap();
        // Give an uncoordinated purge time to run while the writer is paused before creating `part`.
        std::thread::sleep(std::time::Duration::from_millis(120));

        let chunk_bytes = &payload[..(end as usize + 1)];
        let matched = write_chunk(&part, 0, chunk_bytes, complete, &hash).unwrap();
        if complete {
            let _ = settle_chunk(&s, &hash, total, matched, "x");
        }
        drop(claim);
        purge_thread.join().unwrap();

        // Verify ZERO artifacts of 'x' survive or reappeared.
        let conn = s.db.write(crate::metrics::Class::Other);
        let ups: i64 =
            conn.query_row("SELECT count(*) FROM blob_upload WHERE account_id = 'x'", [], |r| r.get(0)).unwrap();
        let promos: i64 =
            conn.query_row("SELECT count(*) FROM blob_promotion WHERE account_id = 'x'", [], |r| r.get(0)).unwrap();
        let holders: i64 =
            conn.query_row("SELECT count(*) FROM blob_holder WHERE account_id = 'x'", [], |r| r.get(0)).unwrap();
        let blobs_x: i64 =
            conn.query_row("SELECT count(*) FROM blob WHERE uploaded_by = 'x'", [], |r| r.get(0)).unwrap();
        assert_eq!((ups, promos, holders, blobs_x), (0, 0, 0, 0), "{mode}: no DB rows for purged account 'x'");
        assert!(!part_x.exists(), "{mode}: no untracked part file may outlive purge (Astra #5)");
        if mode != "proof_final" {
            assert!(!dest.exists(), "{mode}: no private dest file may outlive purge (Astra #5)");
        } else {
            assert!(dest.exists(), "{mode}: Bob's stored blob must remain intact");
        }
        drop(conn);
        s.shutdown();
    }

    // 3. Direct settle_chunk after account and upload row were already purged (defense in depth):
    //    must refuse without inserting `blob` or `blob_holder` and must not leave `part` behind.
    {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-gc-direct-settle-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let payload = vec![0x55u8; 1024];
        let hash = format!("{:x}", Sha256::digest(&payload));
        let dest = sharded(&cfg.blob_dir(), &hash);
        let part_x = part_for(&dest, "x");
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
        std::fs::create_dir_all(part_x.parent().unwrap()).unwrap();
        std::fs::write(&part_x, &payload).unwrap();
        let err = settle_chunk(&s, &hash, payload.len() as u64, true, "x").unwrap_err();
        assert!(err.0.is_client_error(), "missing account/reservation must be refused, got {:?}", err.0);
        let blobs: i64 =
            s.db.write(crate::metrics::Class::Other)
                .query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0))
                .unwrap();
        assert_eq!(blobs, 0, "purged account must never store a blob on stale settle");
        assert!(!dest.exists(), "no dest created");
        assert!(!part_x.exists(), "stale part cleaned up");
        s.shutdown();
    }
}

/// Group (E) (Astra #7, #8, #10): single expiry queue parity under a >200-row backlog across
/// absent vs private targets, deferred-completion preservation across suspension and TTL
/// expiry (pre-rename complete part, proof complete part, post-rename dest), and finish after
/// resume via either HEAD or expiry.
#[test]
fn group_e_single_expiry_queue_and_suspension_preservation_matrix() {
    let _sweep = sweep_lock();

    // 1. Backlog paging parity (Astra #7): 200 older filler uploads + 1 target (either absent
    //    or private stored blob) at position 201. Sweep 1 must leave the target alive on BOTH;
    //    sweep 2 must expire the target on BOTH, yielding identical HEAD + reserved quota at
    //    every step.
    let private_bytes = vec![0x66u8; 1024];
    let private_hash = format!("{:x}", Sha256::digest(&private_bytes));
    let absent_hash = format!("{:x}", Sha256::digest(b"group-e-absent-backlog-target"));
    let mut traces = Vec::new();
    for (label, target, store_for_b) in [("absent", &absent_hash, false), ("private", &private_hash, true)] {
        let sweep = SweepState::default();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-ge-backlog-{label}-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let now = 20 * 86_400_000i64;
        let filler_ts = now - UPLOAD_TTL_MS - 10_000;
        let target_ts = now - UPLOAD_TTL_MS - 1_000;
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
            if store_for_b {
                let dest = sharded(&cfg.blob_dir(), target);
                std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                std::fs::write(&dest, &private_bytes).unwrap();
                conn.execute(
                    "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                     VALUES (?1,?2,'application/octet-stream',0,'b',?2,1)",
                    rusqlite::params![target, private_bytes.len() as i64],
                )
                .unwrap();
            }
            for i in 0..200u32 {
                let filler = format!("{:064x}", 10_000 + i);
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                     VALUES (?1,'b',64,'application/octet-stream',32,?2)",
                    rusqlite::params![filler, filler_ts],
                )
                .unwrap();
            }
        }
        // Start target upload for 'a' through `claim_chunk` + `write_chunk`, then backdate `stored_at`.
        let headers = alice_headers();
        let (_, step) = claim_chunk(&s, target, &headers, (0, 255, 1024)).unwrap();
        let Chunk::Write { claim, part } = step else { panic!("{label}: expected Write") };
        assert!(!write_chunk(&part, 0, &[1u8; 256], false, target).unwrap());
        drop(claim);
        s.db.write(crate::metrics::Class::Other)
            .execute(
                "UPDATE blob_upload SET stored_at = ?2 WHERE hash = ?1 AND account_id = 'a'",
                rusqlite::params![target, target_ts],
            )
            .unwrap();

        let observe = |s: &AppState| -> (u16, Option<String>, u64) {
            let HeadStep::Answer(r) = head_lookup(s, target, &headers).unwrap() else {
                panic!("{label}: expected Answer");
            };
            let status = r.status().as_u16();
            let off = r.headers().get("upload-offset").and_then(|v| v.to_str().ok()).map(str::to_string);
            let res = crate::accounts::reserved(&s.db.write(crate::metrics::Class::Other), "a", None).unwrap();
            (status, off, res)
        };

        let before = observe(&s);
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            expire_uploads_with(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set(), &sweep).unwrap();
        }
        let after_sweep1 = observe(&s);
        assert_eq!(after_sweep1, (206, Some("256".to_string()), 1024), "{label}: still alive after page 1");
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            expire_uploads_with(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set(), &sweep).unwrap();
        }
        let after_sweep2 = observe(&s);
        assert_eq!(after_sweep2, (404, None, 0), "{label}: expired on page 2");
        traces.push((before, after_sweep1, after_sweep2));
        s.shutdown();
    }
    assert_eq!(traces[0], traces[1], "backlog expiry order, HEAD, and quota must be identical for absent vs private");

    // 2. Deferred completion preservation across suspension + expiry + resume (Astra #8):
    //    (a) pre-rename complete verified part -> resumed via expiry;
    //    (b) pre-rename complete verified part -> resumed via HEAD;
    //    (c) post-rename dest -> resumed via expiry.
    for (label, post_rename, finish_via_expiry) in [
        ("pre_rename_resume_expiry", false, true),
        ("pre_rename_resume_head", false, false),
        ("post_rename_resume_expiry", true, true),
    ] {
        let sweep = SweepState::default();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-ge-susp-{label}-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let bytes = vec![0x88u8; 2048];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let dest = sharded(&cfg.blob_dir(), &hash);
        let part = part_for(&dest, "a");
        let now = 20 * 86_400_000i64;
        let old = now - UPLOAD_TTL_MS - 1;
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            if post_rename {
                std::fs::write(&dest, &bytes).unwrap();
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                     VALUES (?1,'a',?2,'application/octet-stream',0)",
                    rusqlite::params![hash, bytes.len() as i64],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                     VALUES (?1,'a',?2,'application/octet-stream',?2,?3,'renamed')",
                    rusqlite::params![hash, bytes.len() as i64, old],
                )
                .unwrap();
            } else {
                std::fs::write(&part, &bytes).unwrap();
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                     VALUES (?1,'a',?2,'application/octet-stream',?2,?3,'receiving')",
                    rusqlite::params![hash, bytes.len() as i64, old],
                )
                .unwrap();
            }
            crate::accounts::suspend(&conn, "a", "ge-test", now).unwrap();
        }
        if !post_rename {
            // Suspended settle transitions to durable `verified` state and returns 403.
            assert_eq!(settle_chunk(&s, &hash, bytes.len() as u64, true, "a").unwrap_err().0, StatusCode::FORBIDDEN);
        }
        // Expiry past TTL while suspended must preserve everything.
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            expire_uploads_with(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set(), &sweep).unwrap();
            let ups: i64 =
                conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
            let blobs: i64 =
                conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
            assert_eq!((ups, blobs), (1, 0), "{label}: deferred while suspended");
        }
        // Resume account and finish via either expiry or HEAD.
        crate::accounts::resume(&s.db.write(crate::metrics::Class::Other), "a", now + 1).unwrap();
        if finish_via_expiry {
            let conn = s.db.write(crate::metrics::Class::Other);
            expire_uploads_with(&conn, &cfg, now + 2, UPLOAD_TTL_MS, &open_set(), &sweep).unwrap();
        } else {
            let HeadStep::Verify { account, size, mime, claim, part: vpart } =
                head_lookup(&s, &hash, &alice_headers()).unwrap()
            else {
                panic!("{label}: expected Verify on HEAD after resume");
            };
            assert!(file_matches(&vpart, &hash).unwrap());
            assert_eq!(
                head_settle(&s, &hash, &account, size, &mime, &vpart, true, claim).unwrap().status(),
                StatusCode::OK
            );
        }
        let conn = s.db.write(crate::metrics::Class::Other);
        let complete: i64 = conn
            .query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&hash], |r| r.get(0))
            .unwrap();
        assert_eq!(complete, 1, "{label}: deferred completion finished after resume");
        assert!(file_matches(&dest, &hash).unwrap(), "{label}: verified digest stored");
        assert!(!part.exists(), "{label}: part cleaned up");
        drop(conn);
        s.shutdown();
    }
}
