//! Account import (R27): export an account from one server, import it into a fresh one, and its
//! history, tables and files are the same; the accounts it shares spaces with line up when they
//! come too; and a bundle that doesn't check out, or clashes, imports nothing.

use crate::common;
use chorus_core::op::Op;
use chorus_server::config::Config;
use chorus_server::{db, export_job, exports, import, ingest};
use rusqlite::{Connection, params};
use serde_json::json;
use sha2::{Digest, Sha256};

const ALICE: &str = "0192f8c2-0000-7000-8000-0000000000a1";
const BOB: &str = "0192f8c2-0000-7000-8000-0000000000b2";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

struct Server {
    cfg: Config,
    conn: Connection,
}

fn server(prefix: &str) -> Server {
    let mut cfg = Config::default();
    cfg.server.data_dir = common::http_test_dir(prefix);
    let mut conn = db::open(&cfg.db_path()).unwrap();
    db::migrate(&mut conn).unwrap();
    Server { cfg, conn }
}

fn id(n: u8) -> String {
    chorus_core::id::new_id(1_790_000_000_000, [n; 10])
}

/// Write `bytes` into the server's file store as a complete upload by `account`.
fn store(s: &Server, account: &str, bytes: &[u8], mime: &str) -> String {
    let hash = hex(&Sha256::digest(bytes));
    let path = s.cfg.blob_dir().join(&hash[..2]).join(&hash[2..4]).join(&hash);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    s.conn
        .execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete) VALUES (?1,?2,?3,0,?4,?2,1)",
            params![hash, bytes.len() as i64, mime, account],
        )
        .unwrap();
    hash
}

/// Alice's year in miniature: her own space, members with an avatar, a switch, a message with a
/// file, an edit and a reaction; a message in Bob's shared space; a custom emoji (server-wide).
fn source() -> (Server, String, String) {
    let s = server("import-source");
    let now = chorus_server::now_ms();
    let mut t = now - 3_600_000;
    let mut op = |account: &str, kind: &str, scope: &str, entity: Option<&str>, payload: serde_json::Value| {
        t += 1000;
        let (ack, o) =
            ingest::op_as(&s.conn, account, &format!("dev-{account}"), kind, scope, entity, payload, t, None).unwrap();
        assert!(o.is_some(), "{kind}: {:?}", ack.error);
    };
    for (who, handle) in [(ALICE, "alice"), (BOB, "bob")] {
        s.conn
            .execute(
                "INSERT INTO account(id,kind,handle,is_admin,created_at) VALUES (?1,'system',?2,?3,0)",
                params![who, handle, who == ALICE],
            )
            .unwrap();
        chorus_server::access::scope::grant(&s.conn, who, &format!("account:{who}")).unwrap();
    }
    let avatar = store(&s, ALICE, &[9u8; 3000], "image/png");
    let photo = store(&s, ALICE, b"a photo of tomatoes", "image/jpeg");
    let acct = format!("account:{ALICE}");
    let (home, general) = (id(1), id(2));
    let home_scope = format!("space:{home}");
    chorus_server::access::scope::grant(&s.conn, ALICE, &home_scope).unwrap();
    op(ALICE, "space.create", &home_scope, Some(&home), json!({"kind": "internal", "name": "Home"}));
    op(ALICE, "space.join", &home_scope, Some(&home), json!({"account_id": ALICE}));
    op(
        ALICE,
        "channel.create",
        &home_scope,
        Some(&general),
        json!({"space_id": home, "kind": "text", "name": "general"}),
    );
    let (kai, mo) = (id(3), id(4));
    op(ALICE, "member.create", &acct, Some(&kai), json!({"name": "Kai", "avatar_blob": avatar}));
    op(ALICE, "member.create", &acct, Some(&mo), json!({"name": "Mo", "color": "#aabbcc"}));
    op(ALICE, "member.set", &acct, Some(&mo), json!({"pronouns": "they/them"}));
    op(
        ALICE,
        "front.switch",
        &acct,
        Some(&id(5)),
        json!({"entries": [{"subject_type": "member", "subject_id": kai, "is_primary": true}]}),
    );
    let (att, msg) = (id(6), id(7));
    op(
        ALICE,
        "attachment.create",
        &home_scope,
        Some(&att),
        json!({"blob_hash": photo, "filename": "tomatoes.jpg", "mime": "image/jpeg", "size": 19}),
    );
    op(
        ALICE,
        "message.send",
        &home_scope,
        Some(&msg),
        json!({"channel_id": general, "authors": [kai], "text": "look @Mo", "entities": [
            {"type": "mention", "offset": 5, "length": 3, "target_type": "member", "target_id": mo}],
            "attachments": [att]}),
    );
    op(
        ALICE,
        "message.edit",
        &home_scope,
        Some(&msg),
        json!({"message_id": msg, "text": "look at these, @Mo", "entities": []}),
    );
    op(
        ALICE,
        "reaction.add",
        &home_scope,
        Some(&msg),
        json!({"target_type": "message", "target_id": msg, "emoji": "🍅", "member_id": mo}),
    );
    op(ALICE, "emoji.create", "server", Some(&id(8)), json!({"name": "tomato_wave"}));
    // Bob's shared space, with Alice in it
    let (shared, lounge) = (id(10), id(11));
    let shared_scope = format!("space:{shared}");
    chorus_server::access::scope::grant(&s.conn, BOB, &shared_scope).unwrap();
    op(BOB, "space.create", &shared_scope, Some(&shared), json!({"kind": "shared", "name": "Garden"}));
    op(BOB, "space.join", &shared_scope, Some(&shared), json!({"account_id": BOB}));
    op(BOB, "space.join", &shared_scope, Some(&shared), json!({"account_id": ALICE}));
    op(
        BOB,
        "channel.create",
        &shared_scope,
        Some(&lounge),
        json!({"space_id": shared, "kind": "text", "name": "lounge"}),
    );
    op(
        ALICE,
        "message.send",
        &shared_scope,
        Some(&id(12)),
        json!({"channel_id": lounge, "authors": [kai], "text": "hello garden", "entities": []}),
    );
    (s, avatar, photo)
}

fn export(s: &Server, account: &str, job: &str) -> std::path::PathBuf {
    export_job::build(&s.cfg, &s.conn, job, account, chorus_server::now_ms(), &mut |_| true).unwrap();
    export_job::dir(&s.cfg).join(format!("{job}.zip"))
}

/// The account's ops as the other server has them, without the seq it gave them.
fn ops_of(c: &Connection, account: &str) -> Vec<Op> {
    let text = String::from_utf8(exports::ops_jsonl(c, account).unwrap()).unwrap();
    text.lines()
        .map(|l| {
            let mut o: Op = serde_json::from_str(l).unwrap();
            o.seq = None;
            o
        })
        .collect()
}

fn release(s: Server) {
    let dir = s.cfg.server.data_dir.clone();
    drop(s);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_account_moves_with_its_history_tables_and_files() {
    let (a, avatar, photo) = source();
    let bundle = export(&a, ALICE, "alice");
    let mut b = server("import-target");
    let now = chorus_server::now_ms();

    // a check writes nothing
    let checked = import::import_account(
        &b.cfg,
        &mut b.conn,
        &bundle,
        &import::Options { check_only: true, ..Default::default() },
        now,
    )
    .unwrap();
    assert!(checked.invite.is_none());
    let accounts: i64 = b.conn.query_row("SELECT count(*) FROM account", [], |r| r.get(0)).unwrap();
    assert_eq!(accounts, 0, "a check imports nothing");

    let report = import::import_account(&b.cfg, &mut b.conn, &bundle, &import::Options::default(), now).unwrap();
    assert_eq!(report.handle.as_deref(), Some("alice"));
    assert_eq!(report.server_ops_left_out, 1, "the custom emoji stays with the old server");
    assert_eq!(report.files, 2);
    let others: Vec<_> = report.spaces.iter().filter(|(_, (_, own))| !own).collect();
    assert_eq!(others.len(), 1, "one space someone else owns: {report}");
    assert!(report.invite.is_some(), "a device invite to get in");

    // the same history: every op, its id, author, device and times (the emoji aside)
    let before: Vec<Op> = ops_of(&a.conn, ALICE).into_iter().filter(|o| o.scope != "server").collect();
    assert_eq!(ops_of(&b.conn, ALICE), before);
    // the same tables (daily totals depend on "now", so they're left out here)
    for name in exports::CSV_NAMES.iter().filter(|n| **n != "front_daily") {
        let (x, y) = (exports::csv(&a.conn, ALICE, name).unwrap(), exports::csv(&b.conn, ALICE, name).unwrap());
        assert_eq!(x, y, "{name}.csv differs after the import");
    }
    for q in [
        "SELECT id, text, revision_count, reply_to_id FROM message ORDER BY id",
        "SELECT source_id, target_id FROM mention ORDER BY source_id",
        "SELECT owner_id, attachment_id FROM item_attachment ORDER BY owner_id",
        "SELECT target_id, emoji, member_id, is_present FROM reaction ORDER BY target_id",
        "SELECT message_id, rev, text FROM message_revision ORDER BY message_id, rev",
    ] {
        let dump = |c: &Connection| -> Vec<String> {
            let mut st = c.prepare(q).unwrap();
            let n = st.column_count();
            st.query_map([], |r| {
                Ok((0..n)
                    .map(|i| format!("{:?}", r.get::<_, rusqlite::types::Value>(i).unwrap()))
                    .collect::<Vec<_>>()
                    .join("|"))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
        };
        // Bob's messages don't come along: compare Alice's
        let alice_only =
            |rows: Vec<String>| -> Vec<String> { rows.into_iter().filter(|r| !r.contains("Bob")).collect() };
        assert_eq!(alice_only(dump(&a.conn)), alice_only(dump(&b.conn)), "{q}");
    }
    // the files, byte for byte, and on record as complete
    for hash in [&avatar, &photo] {
        let path = |s: &Server| s.cfg.blob_dir().join(&hash[..2]).join(&hash[2..4]).join(hash.as_str());
        assert_eq!(std::fs::read(path(&a)).unwrap(), std::fs::read(path(&b)).unwrap());
        let complete: bool =
            b.conn.query_row("SELECT is_complete FROM blob WHERE hash = ?1", [hash], |r| r.get(0)).unwrap();
        assert!(complete);
    }
    // her own space is hers; Bob's isn't readable until Bob comes too
    let shared = format!("space:{}", id(10));
    assert!(chorus_server::access::scope::can_access(&b.conn, ALICE, &format!("space:{}", id(1))).unwrap());
    assert!(!chorus_server::access::scope::can_access(&b.conn, ALICE, &shared).unwrap());
    let bob = export(&a, BOB, "bob");
    import::import_account(&b.cfg, &mut b.conn, &bob, &import::Options::default(), now).unwrap();
    assert!(
        chorus_server::access::scope::can_access(&b.conn, ALICE, &shared).unwrap(),
        "Bob's space.join lets her back in"
    );

    // again: refused, and nothing changes
    let ops: i64 = b.conn.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
    let err = import::import_account(&b.cfg, &mut b.conn, &bundle, &import::Options::default(), now).unwrap_err();
    assert!(format!("{err:#}").contains("already on this server"), "{err:#}");
    let after: i64 = b.conn.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
    assert_eq!(ops, after);

    release(b);
    release(a);
    let _ = std::fs::remove_file(bundle);
}

#[test]
fn a_damaged_or_clashing_bundle_imports_nothing() {
    let (a, _, _) = source();
    let bundle = export(&a, ALICE, "alice");
    let now = chorus_server::now_ms();

    // a byte of the history changed: the zip's CRC and the manifest's hash both catch it
    let mut bytes = std::fs::read(&bundle).unwrap();
    let at = bytes.windows(10).position(|w| w == b"look at th").unwrap();
    bytes[at] = b'L';
    let damaged = bundle.with_extension("damaged.zip");
    std::fs::write(&damaged, &bytes).unwrap();
    let mut b = server("import-damaged");
    assert!(import::import_account(&b.cfg, &mut b.conn, &damaged, &import::Options::default(), now).is_err());
    let n: i64 = b.conn.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);

    // the handle is taken here: refused unless mapped
    b.conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('someone','person','alice',0)", []).unwrap();
    let err = import::import_account(&b.cfg, &mut b.conn, &bundle, &import::Options::default(), now).unwrap_err();
    assert!(format!("{err:#}").contains("@alice is taken"), "{err:#}");
    let n: i64 = b.conn.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
    let opts = import::Options { handle: Some("alice_home".into()), ..Default::default() };
    let report = import::import_account(&b.cfg, &mut b.conn, &bundle, &opts, now).unwrap();
    assert_eq!(report.handle.as_deref(), Some("alice_home"));
    let handle: String = b.conn.query_row("SELECT handle FROM account WHERE id = ?1", [ALICE], |r| r.get(0)).unwrap();
    assert_eq!(handle, "alice_home");

    release(b);
    release(a);
    let _ = std::fs::remove_file(bundle);
    let _ = std::fs::remove_file(damaged);
}

/// Rewrite `bundle`'s manifest with `edit` into a new zip beside it.
fn with_manifest(
    bundle: &std::path::Path,
    name: &str,
    edit: impl FnOnce(&mut serde_json::Value),
) -> std::path::PathBuf {
    use chorus_server::zip::{ZipReader, ZipWriter};
    let mut r = ZipReader::new(std::fs::File::open(bundle).unwrap()).unwrap();
    let out = bundle.with_extension(format!("{name}.zip"));
    let mut w = ZipWriter::new(std::fs::File::create(&out).unwrap(), chorus_server::now_ms());
    let mut edit = Some(edit);
    for e in r.entries().to_vec() {
        let mut bytes = r.read_all(&e).unwrap();
        if e.name == "manifest.json" {
            let mut m: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            (edit.take().unwrap())(&mut m);
            bytes = serde_json::to_vec_pretty(&m).unwrap();
        }
        w.add(&e.name, &bytes[..], bytes.len() as u64, |_| {}).unwrap();
    }
    w.finish().unwrap();
    out
}

/// D-508: the server verifies a root's `self` (and `chain`), a statement of its own account, so a
/// root built from the D-504 fixture's base for another account is signed again with the base's key
/// (`root_sign_scalar`).
fn resign(fx: &serde_json::Value, account: &str, root: &mut serde_json::Value) {
    let scalar = chorus_core::seal::enc::unb64_arr::<32>(fx["root_sign_scalar"].as_str().unwrap(), "scalar").unwrap();
    let key = chorus_core::keys::crypto::pkcs8(&chorus_core::keys::crypto::secret_from_scalar(&scalar).unwrap());
    chorus_core::keys::records::sign_root(root, account, &key, Some(&key)).unwrap();
}

/// The key-alg fixture's `key.root` for `account` with `kid`, as its device `dev_alpha` sent it.
fn key_root(fx: &serde_json::Value, account: &str, n: u8, kid: &str, now: i64) -> Op {
    let mut payload = fx["bases"]["key.root"].clone();
    payload["kid"] = json!(kid);
    resign(fx, account, &mut payload);
    Op {
        id: chorus_core::id::new_id(now as u64, [n; 10]),
        kind: "key.root".into(),
        v: 1,
        scope: format!("account:{account}"),
        entity_id: None,
        hlc: chorus_core::hlc::Hlc::new(now as u64, 0, 1),
        device_at: now,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: chorus_core::time::TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: Some(account.into()),
        device_id: Some("dev_alpha".into()),
        occurred_at: Some(now),
        received_at: Some(now),
        unit: Vec::new(),
    }
}

/// E2a r3 (DeepSeek 2): a key record the old server stored before its checks existed never counted
/// there, so it never counts here: the bundle names the records the old server admitted
/// (`keys_admitted`), the import leaves the others out (an older bundle names none) and asks each
/// admitted one what a restore replay push is asked.
#[test]
fn an_import_admits_only_the_key_records_the_old_server_admitted() {
    use chorus_server::{accounts, keys, oplog, project};
    let fx: serde_json::Value = serde_json::from_str(include_str!("../../../../fixtures/keys/alg.json")).unwrap();
    let account = "0190a1b2-c3d4-7e5f-8a9b-00000000000a"; // the fixture's
    let a = server("import-keys-source");
    a.conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'system','keys',0)", [account]).unwrap();
    chorus_server::access::scope::grant(&a.conn, account, &format!("account:{account}")).unwrap();
    let now = chorus_server::now_ms();
    let root = |n: u8, kid: &str| key_root(&fx, account, n, kid, now);
    // stored unchecked by a build before the checks (at or below the line), then the real setup root
    let legacy = root(1, &format!("{}A", "L".repeat(21)));
    let seq = oplog::insert(&a.conn, &legacy, false, false).unwrap();
    db::set_meta(&a.conn, keys::ADMITTED_AFTER, &seq.to_string()).unwrap();
    let real_kid = fx["bases"]["key.root"]["kid"].as_str().unwrap();
    let mut real = root(2, real_kid);
    real.seq = Some(oplog::insert(&a.conn, &real, false, false).unwrap());
    project::after_insert(&a.conn, &real).unwrap();
    let kids = |c: &Connection| -> Vec<String> {
        c.prepare("SELECT kid FROM key_root ORDER BY epoch")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert_eq!(kids(&a.conn), [real_kid], "the old server counts the real root alone");
    assert_eq!(keys::admitted_records(&a.conn, account).unwrap(), [real.id.clone()]);

    let bundle = export(&a, account, "keys");
    let mut b = server("import-keys-target");
    let report = import::import_account(&b.cfg, &mut b.conn, &bundle, &import::Options::default(), now).unwrap();
    assert_eq!(report.key_records_left_out, 1, "{report}");
    assert!(report.to_string().contains("1 key records left out"), "{report}");
    // E2a r4 (SubQ): the bundle can't say why a record isn't named, so the report doesn't guess
    assert!(report.to_string().contains("so they aren't carried over (if no accepted setup came"), "{report}");
    let ids: Vec<String> = b
        .conn
        .prepare("SELECT id FROM op ORDER BY seq")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(ids, [real.id.clone()], "the legacy record is not stored here");
    assert_eq!(kids(&b.conn), [real_kid], "the real root is applied");
    assert_eq!(accounts::needs(&b.conn, account).unwrap(), ["seal1"]);
    project::rebuild(&mut b.conn).unwrap();
    assert_eq!(kids(&b.conn), [real_kid], "and stays applied through a rebuild");
    release(b);

    // an older bundle names no admitted record: none counts, the account arrives plain
    let older = with_manifest(&bundle, "older", |m| {
        m.as_object_mut().unwrap().remove("keys_admitted");
    });
    let mut c = server("import-keys-older");
    let report = import::import_account(&c.cfg, &mut c.conn, &older, &import::Options::default(), now).unwrap();
    assert_eq!(report.key_records_left_out, 2, "{report}");
    assert!(kids(&c.conn).is_empty());
    assert!(accounts::needs(&c.conn, account).unwrap().is_empty());
    release(c);

    // a manifest edited to claim the legacy record: asked as a replay push, the real root then races
    // it for epoch 1 and the whole import is refused
    let claimed = with_manifest(&bundle, "claimed", |m| {
        m["keys_admitted"] = json!([legacy.id, real.id]);
    });
    let mut d = server("import-keys-claimed");
    // E2a r4 (Hydrogen 2): `--check` asks the key records too, and refuses what the import refuses
    let check = import::Options { check_only: true, ..Default::default() };
    let err = import::import_account(&d.cfg, &mut d.conn, &claimed, &check, now).unwrap_err();
    assert!(format!("{err:#}").contains(&format!("key record {} (key.root)", real.id)), "{err:#}");
    assert!(format!("{err:#}").contains("(conflict)"), "{err:#}");
    let err = import::import_account(&d.cfg, &mut d.conn, &claimed, &import::Options::default(), now).unwrap_err();
    assert!(format!("{err:#}").contains(&format!("key record {} (key.root)", real.id)), "{err:#}");
    assert!(format!("{err:#}").contains("(conflict)"), "{err:#}");
    let n: i64 = d.conn.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0, "nothing was imported");
    // and a sound bundle checks out, writing nothing, then imports
    let report = import::import_account(&d.cfg, &mut d.conn, &bundle, &check, now).unwrap();
    assert_eq!((report.ops, report.key_records_left_out, report.invite.is_none()), (1, 1, true), "{report}");
    let rows: i64 = d
        .conn
        .query_row(
            "SELECT (SELECT count(*) FROM op) + (SELECT count(*) FROM account) + (SELECT count(*) FROM key_root)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0, "a check writes nothing");
    import::import_account(&d.cfg, &mut d.conn, &bundle, &import::Options::default(), now).unwrap();
    assert_eq!(kids(&d.conn), [real_kid]);
    release(d);

    release(a);
    for f in [bundle, older, claimed] {
        let _ = std::fs::remove_file(f);
    }
}

/// IDENTITY §8.7: a held change its owner deleted for good arrives as any purged op. Every device would drop
/// its own copy on the marker's word, which is the server's where it did the deleting, and no bundle's.
#[test]
fn a_held_changes_tombstone_arrives_as_a_plain_one() {
    use chorus_server::oplog;
    let a = server("import-held-erased-source");
    let account = "0190a1b2-c3d4-7e5f-8a9b-00000000000a";
    a.conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'system','held',0)", [account]).unwrap();
    chorus_server::access::scope::grant(&a.conn, account, &format!("account:{account}")).unwrap();
    let now = chorus_server::now_ms();
    let o = ingest::server_op(
        &a.conn,
        account,
        "front.change",
        &format!("account:{account}"),
        Some(account),
        json!({"action": "switch", "effective_at": now, "entries": []}),
        now,
    )
    .unwrap();
    let marked = chorus_core::op::held_erased_payload();
    a.conn.execute("UPDATE op SET payload = ?2 WHERE id = ?1", [&o.id, &marked.to_string()]).unwrap();
    let bundle = export(&a, account, "held-erased");
    let mut b = server("import-held-erased-target");
    let report = import::import_account(&b.cfg, &mut b.conn, &bundle, &import::Options::default(), now).unwrap();
    assert_eq!(report.ops, 1, "{report}");
    assert_eq!(oplog::by_id(&b.conn, &o.id).unwrap().unwrap().payload, json!({"purged": true}));
    release(b);
    release(a);
    let _ = std::fs::remove_file(bundle);
}

/// D-553: under an op no erase reaches, the marker is no server's: such a bundle is refused, as a device's
/// push of one is (`op::validate_restored`; step 6 fixes review L1).
#[test]
fn a_bundle_with_the_marker_where_no_erase_reaches_is_refused() {
    let a = server("import-marker-elsewhere-source");
    let account = "0190a1b2-c3d4-7e5f-8a9b-00000000000a";
    a.conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'system','held',0)", [account]).unwrap();
    chorus_server::access::scope::grant(&a.conn, account, &format!("account:{account}")).unwrap();
    let now = chorus_server::now_ms();
    let scope = format!("account:{account}");
    let o = ingest::server_op(&a.conn, account, "member.create", &scope, Some(&id(7)), json!({"name": "Wren"}), now)
        .unwrap();
    let marked = chorus_core::op::held_erased_payload();
    a.conn.execute("UPDATE op SET payload = ?2 WHERE id = ?1", [&o.id, &marked.to_string()]).unwrap();
    let bundle = export(&a, account, "marker-elsewhere");
    let mut b = server("import-marker-elsewhere-target");
    let refused = import::import_account(&b.cfg, &mut b.conn, &bundle, &import::Options::default(), now).unwrap_err();
    assert!(refused.to_string().contains("can't have been deleted for good"), "{refused:#}");
    let ops: i64 = b.conn.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
    assert_eq!(ops, 0, "nothing was imported");
    release(b);
    release(a);
    let _ = std::fs::remove_file(bundle);
}

/// E2a r4 (Hydrogen 1): a purged key record is a tombstone, and travels as every purged op does: the
/// bundle carries it and doesn't list it in `keys_admitted`, and the import stores it as a tombstone,
/// never asked as a live record (it has no shape left) and never applied, even if a manifest names it.
#[test]
fn a_purged_key_record_exports_and_imports_as_a_tombstone() {
    use chorus_server::{accounts, keys, oplog, project, purge};
    let fx: serde_json::Value = serde_json::from_str(include_str!("../../../../fixtures/keys/alg.json")).unwrap();
    let account = "0190a1b2-c3d4-7e5f-8a9b-00000000000a"; // the fixture's
    let mut a = server("import-purged-key-source");
    a.conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'system','keys',0)", [account]).unwrap();
    chorus_server::access::scope::grant(&a.conn, account, &format!("account:{account}")).unwrap();
    db::set_meta(&a.conn, keys::ADMITTED_AFTER, "0").unwrap();
    let now = chorus_server::now_ms();
    let mut root = key_root(&fx, account, 1, fx["bases"]["key.root"]["kid"].as_str().unwrap(), now);
    root.seq = Some(oplog::insert(&a.conn, &root, false, false).unwrap());
    project::after_insert(&a.conn, &root).unwrap();
    assert_eq!(accounts::needs(&a.conn, account).unwrap(), ["seal1"]);
    assert_eq!(keys::admitted_records(&a.conn, account).unwrap(), [root.id.clone()]);
    purge::run(&a.cfg, &mut a.conn, &purge::Target::Op(root.id.clone()), "test").unwrap();
    assert!(accounts::needs(&a.conn, account).unwrap().is_empty(), "the purged root's account is plain again");
    assert!(keys::admitted_records(&a.conn, account).unwrap().is_empty(), "a tombstone is no live record");

    let stored = |c: &Connection| -> Vec<(String, String, bool)> {
        c.prepare("SELECT id, kind, json_extract(payload, '$.purged') = 1 FROM op ORDER BY seq")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let tombstone = vec![(root.id.clone(), "key.root".to_string(), true)];
    assert_eq!(stored(&a.conn), tombstone);
    let bundle = export(&a, account, "purged-key");
    // a bundle from r3, which listed it, imports the same: the tombstone is never asked
    let listed = with_manifest(&bundle, "listed", |m| m["keys_admitted"] = json!([root.id]));
    for (name, from) in [("import-purged-key-target", &bundle), ("import-purged-key-listed", &listed)] {
        let mut b = server(name);
        let check = import::Options { check_only: true, ..Default::default() };
        import::import_account(&b.cfg, &mut b.conn, from, &check, now).unwrap();
        let report = import::import_account(&b.cfg, &mut b.conn, from, &import::Options::default(), now).unwrap();
        assert_eq!((report.ops, report.key_records_left_out), (1, 0), "{report}");
        assert_eq!(stored(&b.conn), tombstone, "the tombstone comes over");
        let roots: i64 = b.conn.query_row("SELECT count(*) FROM key_root", [], |r| r.get(0)).unwrap();
        assert_eq!(roots, 0, "and is never applied");
        assert!(accounts::needs(&b.conn, account).unwrap().is_empty());
        project::rebuild(&mut b.conn).unwrap();
        let roots: i64 = b.conn.query_row("SELECT count(*) FROM key_root", [], |r| r.get(0)).unwrap();
        assert_eq!(roots, 0, "not by a rebuild either");
        release(b);
    }
    release(a);
    for f in [bundle, listed] {
        let _ = std::fs::remove_file(f);
    }
}

#[test]
fn import_transaction_emits_no_gone_for_temporary_grant_or_created_denied_channel() {
    use chorus_server::oplog;
    let mut a = server("import-notice-tx-src");
    let now = chorus_server::now_ms();
    let owner = "0190a1b2-c3d4-7e5f-8a9b-000000000011";
    let guest = "0190a1b2-c3d4-7e5f-8a9b-000000000022";
    a.conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'system','owner',0)", [owner]).unwrap();
    a.conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person','guest',0)", [guest]).unwrap();
    chorus_server::access::scope::grant(&a.conn, owner, &format!("account:{owner}")).unwrap();
    let space = "0190a1b2-c3d4-7e5f-8a9b-000000000033";
    let scope = format!("space:{space}");
    chorus_server::access::scope::grant(&a.conn, owner, &scope).unwrap();
    let ch_temp = "0190a1b2-c3d4-7e5f-8a9b-000000000044";
    let ch_denied = "0190a1b2-c3d4-7e5f-8a9b-000000000055";
    let mk = |seq: u64, kind: &str, entity: &str, payload: serde_json::Value| chorus_core::op::Op {
        id: chorus_core::id::new_id(seq, [seq as u8; 10]),
        kind: kind.into(),
        v: 1,
        scope: scope.clone(),
        entity_id: Some(entity.into()),
        hlc: chorus_core::hlc::Hlc::new(now as u64 + seq, 0, 1),
        device_at: now + seq as i64,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: chorus_core::time::TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: Some(owner.into()),
        device_id: Some("dev1".into()),
        occurred_at: Some(now + seq as i64),
        received_at: Some(now + seq as i64),
        unit: Vec::new(),
    };
    let ops = [
        mk(1, "space.create", space, json!({"kind": "shared", "name": "Club"})),
        mk(2, "channel.create", ch_temp, json!({"space_id": space, "kind": "text", "name": "temp"})),
        // Temporary guest grant + immediate revoke in the exported history
        mk(
            3,
            "channel.set_permission",
            ch_temp,
            json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
        ),
        mk(
            4,
            "channel.set_permission",
            ch_temp,
            json!({"target_type": "account", "target_id": guest, "allow": [], "deny": ["view"]}),
        ),
        // Channel created and immediately denied to everyone
        mk(5, "channel.create", ch_denied, json!({"space_id": space, "kind": "text", "name": "secret"})),
        mk(
            6,
            "channel.set_permission",
            ch_denied,
            json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["view"]}),
        ),
    ];
    for mut o in ops {
        o.seq = Some(oplog::insert(&a.conn, &o, false, false).unwrap());
        chorus_server::project::after_insert(&a.conn, &o).unwrap();
    }
    let bundle = export(&a, owner, "notice-tx");
    let mut b = server("import-notice-tx-dst");
    // Target DB already has the guest account, so any mid-transaction notice would persist for it.
    b.conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person','guest',0)", [guest]).unwrap();
    import::import_account(&b.cfg, &mut b.conn, &bundle, &import::Options::default(), now).unwrap();
    let notices: i64 = b.conn.query_row("SELECT count(*) FROM access_notice", [], |r| r.get(0)).unwrap();
    assert_eq!(notices, 0, "import transaction must not persist gone notices for pre-tx unreadable chats");
    release(b);
    release(a);
    let _ = std::fs::remove_file(bundle);
}
