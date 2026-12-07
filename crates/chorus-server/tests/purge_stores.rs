//! Purge reaches every store that can hold the target's content (D-053, D-443, D-457, D-458).
//!
//! One world, on disk, holds content of the purge target in every kind of place the server
//! keeps user data: the op log, projections and the search index, other accounts' notification
//! rows, retained legacy history, server rows of the account, export bundles (finished, made by
//! the CLI, and scratch copies), attachment files. Every piece of it carries a marker string, so
//! "gone" can be checked by scanning the raw bytes of every file, not only by querying:
//!
//! - `zqxm…` belongs to the message target (M, its edit, its attachment, a reaction to it);
//! - `zqxo…` belongs to the op target (the post.create of P, and P's legacy revision);
//! - `zqxa…` is the rest of account A (members, devices, fronts, notifications about it);
//! - `zqxb…` is account B's and must survive every purge of A's content.

use std::fs;
use std::path::{Path, PathBuf};

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::data_locations::{self, FileErase, TargetKind};
use chorus_server::{
    api_data, backup, config::Config, db, export_job, exports, import, ingest, messages, purge, search_view,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const NOW: i64 = 1_790_000_000_000;
const A: &str = "0192f8c2-0000-7000-8000-0000000000a1";
const B: &str = "0192f8c2-0000-7000-8000-0000000000b2";
const SHARED: &str = "0192f8c2-0000-7000-8000-0000000000d1";
const HOME_A: &str = "0192f8c2-0000-7000-8000-0000000000d2";
const GENERAL: &str = "0192f8c2-0000-7000-8000-0000000000c1";
const NOTES: &str = "0192f8c2-0000-7000-8000-0000000000c2";
const KAI: &str = "0192f8c2-0000-7000-8000-000000000a01";
const JUNE: &str = "0192f8c2-0000-7000-8000-000000000b01";
/// The member whose `member.create` is the second Op purge target (H1): its name is snapshotted in
/// B's front views, B's history and a switch notification in B's inbox.
const KAI2: &str = "0192f8c2-0000-7000-8000-000000000a02";
const M: &str = "0192f8c2-0000-7000-8000-000000000301";
const KEEP: &str = "0192f8c2-0000-7000-8000-000000000302";
const PRIVATE: &str = "0192f8c2-0000-7000-8000-000000000303";
const FILE: &str = "0192f8c2-0000-7000-8000-000000000401";
const P: &str = "0192f8c2-0000-7000-8000-000000000501";

/// The purge targets the matrix runs, each with the marker strings its target's content carries.
/// Two of them are op targets: a post (`zqxp…`) and a member whose name followers see snapshotted
/// (`zqxo…`, round 2 H1).
#[derive(Clone, Copy, Debug)]
enum Kind {
    Post,
    Member,
    Message,
    Account,
}

impl Kind {
    fn target_kind(self) -> TargetKind {
        match self {
            Kind::Post | Kind::Member => TargetKind::Op,
            Kind::Message => TargetKind::Message,
            Kind::Account => TargetKind::Account,
        }
    }

    fn gone(self) -> &'static [&'static str] {
        match self {
            Kind::Post => &["zqxopost", "zqxolegacy"],
            Kind::Member => &["zqxomember", "zqxofront"],
            Kind::Message => &["zqxm"],
            Kind::Account => &["zqxm", "zqxo", "zqxa"],
        }
    }

    /// Content the purge must leave alone.
    fn kept(self) -> &'static [&'static str] {
        match self {
            Kind::Post => &["zqxbkeep", "zqxmtwo", "zqxamember", "zqxomember"],
            Kind::Member => &["zqxbkeep", "zqxopost", "zqxamember"],
            Kind::Message => &["zqxbkeep", "zqxopost", "zqxamember", "zqxomember"],
            Kind::Account => &["zqxbkeep", "zqxbmember"],
        }
    }

    /// Markers that identify content this target's purge erases in [`world`] (for
    /// [`assert_seeded`]).
    fn seeded(self) -> &'static [&'static str] {
        match self {
            Kind::Post => &["zqxopost", "zqxolegacy"],
            Kind::Member => &["zqxomember", "zqxofront"],
            Kind::Message => &["zqxm"],
            Kind::Account => &["zqxm", "zqxo", "zqxa"],
        }
    }

    /// A content table whose rule is for the other op target: it changes nothing here, and the
    /// world seeds its content for that other target alone.
    fn not_reached(self, table: &str) -> bool {
        let fronts = ["follower_front_view", "follower_front_log", "space_front_view"];
        match self {
            Kind::Post => fronts.contains(&table),
            Kind::Member => table == "post_revision",
            _ => false,
        }
    }
}

struct World {
    root: PathBuf,
    cfg: Config,
    c: Connection,
    n: u8,
    /// op ids by name, for the target and for retries
    post_op: String,
    post: Op,
    send_op: Op,
    /// the `member.create` of KAI2, whose name followers see snapshotted (H1)
    member_op: String,
    member: Op,
    /// A's finished bundle, copied outside the data directory before any purge
    a_bundle_copy: PathBuf,
    a_job: (String, String),
}

fn op(n: u8, kind: &str, scope: &str, entity: &str, payload: Value) -> Op {
    let at = NOW + i64::from(n) * 1000;
    Op {
        id: new_id(at as u64, [n; 10]),
        kind: kind.into(),
        v: 1,
        scope: scope.into(),
        entity_id: Some(entity.into()),
        hlc: Hlc::new(at as u64, 0, u32::from(n)),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
    }
}

fn session(who: &str, at: i64) -> ingest::Session {
    ingest::Session {
        caps: Vec::new(),
        account_id: who.into(),
        device_id: "d".into(),
        sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
    }
}

impl World {
    fn push(&mut self, who: &str, kind: &str, scope: &str, entity: &str, payload: Value) -> Op {
        self.n += 1;
        let o = op(self.n, kind, scope, entity, payload);
        let at = NOW + i64::from(self.n) * 1000;
        let (r, _) = ingest::accept(&self.c, &session(who, at), o.clone(), at, false).unwrap();
        assert!(r.error.is_none(), "{kind}: {:?}", r.error);
        o
    }

    fn data(&self) -> PathBuf {
        self.cfg.server.data_dir.clone()
    }

    fn scratch(&self) -> PathBuf {
        self.root.join("scratch")
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn exec(c: &Connection, sql: &str, p: impl rusqlite::Params) {
    c.execute(sql, p).unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// Build and finish a full export bundle for `account`, as the HTTP job does.
fn bundle(cfg: &Config, c: &Connection, account: &str) -> (String, String) {
    let id = match export_job::create(c, account, NOW).unwrap() {
        export_job::Created::New(id) => id,
        export_job::Created::Busy(id) => panic!("busy {id}"),
    };
    let reader = exports::read_snapshot(&cfg.db_path()).unwrap();
    let built = export_job::build(cfg, &reader, &id, account, NOW, &mut |p| export_job::report(c, &id, p).unwrap());
    drop(reader);
    export_job::finish(c, &id, built.map_err(|e| e.to_string()), NOW).unwrap();
    let key: String = c.query_row("SELECT download_key FROM export_job WHERE id = ?1", [&id], |r| r.get(0)).unwrap();
    (id, key)
}

fn assert_pool_debt_after_cleanup(conn: &Connection, hashes: &[&str]) {
    let mut expected = Vec::new();
    if !cfg!(unix) {
        expected.extend(hashes.iter().map(|hash| hash.to_string()));
        expected.sort();
    }
    assert_eq!(purge::pool_owed(conn).unwrap(), expected, "pool acknowledgement requires a native shard barrier");
}

fn world() -> World {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("purge-stores-{:016x}", rand::random::<u64>()));
    let data = root.join("data");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(root.join("scratch")).unwrap();
    let mut cfg = Config::default();
    cfg.server.data_dir = data.clone();
    let c = chorus_server::open_and_migrate(&cfg).unwrap();
    // D-466: keys a build that uploaded offsite backups could have left behind. Every purge kind
    // clears them (they describe copies of what a purge erases), so the matrix below proves that
    // rule runs; they carry no marker of their own.
    for key in ["offsite_receipts", "offsite_last_failure_at", "offsite_last_failure_kind", "offsite_publishing_since"]
    {
        db::set_meta(&c, key, "legacy").unwrap();
    }
    for (id, handle, name, admin) in [(A, "zqxahandle", "zqxaname", false), (B, "zqxbhandle", "zqxbname", true)] {
        exec(
            &c,
            "INSERT INTO account(id, kind, handle, display_name, is_admin, created_at) VALUES (?1,'system',?2,?3,?4,0)",
            params![id, handle, name, admin],
        );
        ingest::grant(&c, id, &format!("account:{id}")).unwrap();
        ingest::grant(&c, id, &format!("space:{SHARED}")).unwrap();
    }
    ingest::grant(&c, A, &format!("space:{HOME_A}")).unwrap();
    let mut w = World {
        root,
        cfg,
        c,
        n: 0,
        post_op: String::new(),
        post: op(0, "x", "x", "x", json!({})),
        send_op: op(0, "x", "x", "x", json!({})),
        member_op: String::new(),
        member: op(0, "x", "x", "x", json!({})),
        a_bundle_copy: PathBuf::new(),
        a_job: (String::new(), String::new()),
    };
    let (sa, sb) = (format!("account:{A}"), format!("account:{B}"));
    let (shared, home) = (format!("space:{SHARED}"), format!("space:{HOME_A}"));

    // B's shared space with A in it; A's own internal space
    w.push(B, "space.create", &shared, SHARED, json!({"kind": "shared", "name": "Club"}));
    for who in [A, B] {
        w.push(B, "space.join", &shared, SHARED, json!({"account_id": who}));
    }
    w.push(B, "channel.create", &shared, GENERAL, json!({"space_id": SHARED, "kind": "text", "name": "general"}));
    w.push(A, "space.create", &home, HOME_A, json!({"kind": "internal", "name": "Home"}));
    w.push(A, "channel.create", &home, NOTES, json!({"space_id": HOME_A, "kind": "text", "name": "notes"}));
    w.push(A, "member.create", &sa, KAI, json!({"name": "zqxamember"}));
    w.push(B, "member.create", &sb, JUNE, json!({"name": "zqxbmember"}));
    // H1: a member whose create op is the second Op purge target. Followers' views, history and
    // switch notifications snapshot its name, and nothing in a plain op purge used to take it out.
    let member = w.push(A, "member.create", &sa, KAI2, json!({"name": "zqxomember"}));
    w.member_op = member.id.clone();
    w.member = member;

    // the message target: an attachment (with its file), a mention of B's member (a notification
    // row in B's inbox carries the text), an edit (the first text then lives only in old pages),
    // and B's reaction to it
    let body = b"zqxmblob the attached bytes";
    let hash = format!("{:x}", Sha256::digest(body));
    let file = w.cfg.blob_dir().join(&hash[..2]).join(&hash[2..4]).join(&hash);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, body).unwrap();
    exec(
        &w.c,
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete) VALUES (?1,?2,'image/png',0,?3,?2,1)",
        params![hash, body.len() as i64, A],
    );
    w.push(
        A,
        "attachment.create",
        &shared,
        FILE,
        json!({"blob_hash": hash, "filename": "zqxmfile.png", "mime": "image/png", "size": body.len()}),
    );
    let mention = json!([{"type": "mention", "offset": 9, "length": 5, "target_type": "member", "target_id": JUNE}]);
    w.send_op = w.push(
        A,
        "message.send",
        &shared,
        M,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxmone, @June", "entities": mention,
               "attachments": [FILE]}),
    );
    w.push(A, "message.edit", &shared, M, json!({"message_id": M, "text": "zqxmtwo", "entities": []}));
    w.push(
        B,
        "reaction.add",
        &shared,
        M,
        json!({"target_type": "message", "target_id": M, "emoji": "💜", "member_id": JUNE}),
    );
    w.push(
        B,
        "message.send",
        &shared,
        KEEP,
        json!({"channel_id": GENERAL, "authors": [JUNE], "text": "zqxbkeep", "entities": []}),
    );
    w.push(
        A,
        "message.send",
        &home,
        PRIVATE,
        json!({"channel_id": NOTES, "authors": [KAI], "text": "zqxaprivate", "entities": []}),
    );

    // the op target: a post, with legacy history no op can rebuild (D-107)
    w.post = w.push(
        A,
        "post.create",
        &sa,
        P,
        json!({"kind": "note", "authors": [KAI], "text": "zqxopost", "entities": [], "visibility": {"mode": "followers"}}),
    );
    w.post_op = w.post.id.clone();
    exec(
        &w.c,
        "INSERT INTO post_revision(post_id, rev, title, text, entities, edited_at, hlc) VALUES (?1, 0, NULL, 'zqxolegacy', '[]', 1, 'h')",
        [P],
    );

    // a file B uploaded that A proved it holds too (blob_holder); B's, so it stays
    let shared_body = b"zqxbshared bytes";
    let shared_hash = format!("{:x}", Sha256::digest(shared_body));
    let shared_file = w.cfg.blob_dir().join(&shared_hash[..2]).join(&shared_hash[2..4]).join(&shared_hash);
    fs::create_dir_all(shared_file.parent().unwrap()).unwrap();
    fs::write(&shared_file, shared_body).unwrap();
    exec(
        &w.c,
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete) VALUES (?1,?2,'image/png',0,?3,?2,1)",
        params![shared_hash, shared_body.len() as i64, B],
    );
    exec(
        &w.c,
        "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,?2,?3,?3,1)",
        params![shared_hash, A, shared_body.len() as i64],
    );

    // D1's upload state of account A: an unfinished upload with its part on disk, the promotion
    // that attributes the rename of the shared destination, and the operator's record of the
    // account. An account purge takes all of them, files included; an op or message purge touches
    // none of them (D-456, the upload lock).
    let stage_body = b"zqxapart staged bytes";
    let stage_hash = format!("{:x}", Sha256::digest(stage_body));
    let staged = w.cfg.blob_dir().join(&stage_hash[..2]).join(&stage_hash[2..4]);
    fs::create_dir_all(&staged).unwrap();
    fs::write(staged.join(format!("{stage_hash}.{A}.part")), stage_body).unwrap();
    fs::write(staged.join(&stage_hash), b"zqxadest renamed bytes").unwrap();
    exec(
        &w.c,
        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
         VALUES (?1,?2,?3,'image/png',?3,0,'verified')",
        params![stage_hash, A, stage_body.len() as i64],
    );
    exec(
        &w.c,
        "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,?2,?3,'image/png',0)",
        params![stage_hash, A, stage_body.len() as i64],
    );
    exec(&w.c, "INSERT INTO account_operator(account_id,suspend_reason,quota_bytes) VALUES (?1,'zqxareason',128)", [A]);
    exec(&w.c, "INSERT INTO operator_log(at,account_id,action,detail) VALUES (0,?1,'suspend','zqxadetail')", [A]);

    // server rows of account A (not ops)
    exec(
        &w.c,
        "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at,push_endpoint)
         VALUES ('dev-a',?1,'da','zqxadevice','android','k',0,'https://push.example/zqxapush')",
        [A],
    );
    exec(
        &w.c,
        "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES ('h','dev-a',0,9999999999999)",
        [],
    );
    exec(&w.c, "INSERT INTO auth_nonce(nonce,device_id,expires_at) VALUES ('n','dev-a',9999999999999)", []);
    exec(
        &w.c,
        "INSERT INTO api_token(id,account_id,name,token_hash,scopes,created_at) VALUES ('tok',?1,'zqxatoken','th','[]',0)",
        [A],
    );
    exec(
        &w.c,
        "INSERT INTO webhook(id,account_id,url,secret,events,is_enabled,created_at)
         VALUES ('wh',?1,'https://zqxahook.example/','s','[]',1,0)",
        [A],
    );
    exec(
        &w.c,
        "INSERT INTO invite(code_hash,kind,account_id,created_by,created_at,expires_at,max_uses,uses)
         VALUES ('ic','device',?1,'dev-a',0,9999999999999,1,0)",
        [A],
    );
    // E2a: the device invite's Link (ENCRYPTION §5.2 step 6), the root wrapped under its secret
    exec(
        &w.c,
        "INSERT INTO device_link(code_hash,account_id,link,link_kid,state,device_id,created_at)
         VALUES ('ic',?1,'zqxalink','AAAAAAAAAAAAAAAAAAAAAA','pending',NULL,0)",
        [A],
    );
    exec(
        &w.c,
        "INSERT INTO post_alert(subscriber_account_id,member_id,owner_account_id,status,created_at) VALUES (?1,?2,?3,'active',0)",
        params![B, KAI, A],
    );
    exec(
        &w.c,
        "INSERT INTO follower_front_view(follower_account_id,target_account_id,front_id,front_name,entries,displayed_since,revealed_at)
         VALUES (?1,?2,'f','zqxafront','[{\"name\":\"zqxafrontmember\"},{\"name\":\"zqxomember\"}]',0,0)",
        params![B, A],
    );
    exec(
        &w.c,
        "INSERT INTO follower_front_log(follower_account_id,target_account_id,revealed_at,displayed,entries,front_id)
         VALUES (?1,?2,0,'[\"zqxaseen\",\"zqxomember\"]','[{\"name\":\"zqxomember\"}]','f')",
        params![B, A],
    );
    exec(
        &w.c,
        "INSERT INTO space_front_view(space_id,account_id,entries,revealed_at) VALUES (?1,?2,'[{\"name\":\"zqxaspacefront\"},{\"name\":\"zqxomember\"}]',0)",
        params![SHARED, A],
    );
    // notifications in B's inbox about A (the shapes notifier.rs and post_alerts.rs write)
    let note = |c: &Connection, n: u8, kind: &str, source: Option<&str>, payload: Value| {
        exec(
            c,
            "INSERT INTO notification(id,recipient_account_id,kind,source_op_id,payload,created_at,due_at,delivered_at)
             VALUES (?1,?2,?3,?4,?5,0,0,0)",
            params![new_id(NOW as u64, [200 + n; 10]), B, kind, source, payload.to_string()],
        );
    };
    note(
        &w.c,
        1,
        "post",
        None,
        json!({"t": "post", "kind": "post", "title": "zqxamember posted", "text": "zqxopost",
        "post_id": P, "account_id": A, "member_id": KAI}),
    );
    note(&w.c, 2, "switch", Some("sw"), json!({"target_account_id": A, "names": {KAI: "zqxaswitchname"}}));
    note(
        &w.c,
        5,
        "switch",
        Some("sw2"),
        json!({"target_account_id": A, "front_id": "f", "names": {KAI2: "zqxomember"},
        "front_name": "zqxofront"}),
    );
    note(
        &w.c,
        3,
        "alert_accepted",
        None,
        json!({"t": "alert", "kind": "alert_accepted",
        "title": "Post alerts for zqxamember", "member_id": KAI, "account_id": A}),
    );
    note(&w.c, 4, "export_ready", None, json!({"t": "export_ready", "title": "zqxbnote"}));

    // export bundles: A's and B's finished ones, a CLI export of A, a scratch copy left behind
    w.a_job = bundle(&w.cfg, &w.c, A);
    bundle(&w.cfg, &w.c, B);
    w.a_bundle_copy = w.scratch().join("a-bundle.zip");
    fs::copy(export_job::dir(&w.cfg).join(format!("{}.zip", w.a_job.0)), &w.a_bundle_copy).unwrap();
    let cli = export_job::dir(&w.cfg).join(format!("{A}-{NOW}-0000abcd"));
    fs::create_dir_all(&cli).unwrap();
    fs::write(cli.join("ops.jsonl"), exports::ops_jsonl(&w.c, A).unwrap()).unwrap();
    let work = data.join("export-work");
    fs::create_dir_all(&work).unwrap();
    fs::write(work.join("export-00000000000000aa.sqlite"), exports::ops_jsonl(&w.c, A).unwrap()).unwrap();
    w
}

fn target(kind: Kind, w: &World) -> purge::Target {
    match kind {
        Kind::Post => purge::Target::Op(w.post_op.clone()),
        Kind::Member => purge::Target::Op(w.member_op.clone()),
        Kind::Message => purge::Target::Message(M.into()),
        Kind::Account => purge::Target::Account(A.into()),
    }
}

fn contains(bytes: &[u8], marker: &str) -> bool {
    bytes.windows(marker.len()).any(|w| w == marker.as_bytes())
}

/// Every file under `dir` (recursively) whose bytes contain `marker`.
fn files_with(dir: &Path, marker: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else { return out };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files_with(&p, marker));
        } else if fs::read(&p).is_ok_and(|b| contains(&b, marker)) {
            out.push(p);
        }
    }
    out
}

/// `table.column` of every row value that contains `marker`, over the whole schema.
fn rows_with(c: &Connection, marker: &str) -> Vec<String> {
    let tables: Vec<String> = c
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut out = Vec::new();
    for t in tables {
        let cols: Vec<String> = c
            .prepare(&format!("SELECT name FROM pragma_table_xinfo('{t}')"))
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for col in cols {
            if col == t || col == "rank" {
                continue; // an FTS table's hidden columns
            }
            let n: i64 = c
                .query_row(
                    &format!("SELECT count(*) FROM \"{t}\" WHERE instr(CAST(\"{col}\" AS BLOB), CAST(?1 AS BLOB)) > 0"),
                    [marker],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if n > 0 {
                out.push(format!("{t}.{col}"));
            }
        }
    }
    out
}

// ─── finding 2: other recipients' notification rows ──────────────────────────────────────────

#[test]
fn purge_leaves_no_notification_about_its_target() {
    for kind in [Kind::Message, Kind::Post, Kind::Account] {
        let mut w = world();
        let t = target(kind, &w);
        purge::run(&w.cfg, &mut w.c, &t, "test").unwrap();
        for marker in kind.gone() {
            let rows: Vec<(String, String)> =
                w.c.prepare("SELECT kind, payload FROM notification WHERE instr(payload, ?1) > 0")
                    .unwrap()
                    .query_map([marker], |r| Ok((r.get(0)?, r.get(1)?)))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
            assert!(rows.is_empty(), "{kind:?}: notification rows still carry {marker}: {rows:?}");
        }
        let kept: i64 =
            w.c.query_row("SELECT count(*) FROM notification WHERE instr(payload, 'zqxbnote') > 0", [], |r| r.get(0))
                .unwrap();
        assert_eq!(kept, 1, "{kind:?}: B's own notification stays");
    }
}

// ─── finding 6: export bundles finished before the purge ─────────────────────────────────────

#[test]
fn purge_discards_export_bundles_that_hold_its_target() {
    for kind in [Kind::Message, Kind::Post] {
        let mut w = world();
        let t = target(kind, &w);
        purge::run(&w.cfg, &mut w.c, &t, "test").unwrap();
        let (job, key) = w.a_job.clone();
        assert!(
            export_job::download(&w.c, &w.cfg, &job, &key).unwrap().is_none(),
            "{kind:?}: A's bundle from before the purge is still downloadable"
        );
        for marker in kind.gone() {
            let left = files_with(&export_job::dir(&w.cfg), marker);
            assert!(left.is_empty(), "{kind:?}: export files still hold {marker}: {left:?}");
            let left = files_with(&w.data().join("export-work"), marker);
            assert!(left.is_empty(), "{kind:?}: export scratch still holds {marker}: {left:?}");
        }
    }
}

// ─── finding 4: free pages, the WAL and every later backup ───────────────────────────────────

#[test]
fn purge_leaves_nothing_in_free_pages_the_wal_or_the_next_backup() {
    let mut w = world();
    purge::run(&w.cfg, &mut w.c, &purge::Target::Message(M.into()), "test").unwrap();
    let db = w.cfg.db_path();
    for path in [db.clone(), PathBuf::from(format!("{}-wal", db.display()))] {
        if let Ok(bytes) = fs::read(&path) {
            for marker in ["zqxmone", "zqxmtwo", "zqxmfile"] {
                assert!(!contains(&bytes, marker), "{} still holds {marker}", path.display());
            }
        }
    }
    let snapshot = backup::create(&w.cfg, Some(&w.scratch().join("backups"))).unwrap();
    for marker in ["zqxmone", "zqxmtwo", "zqxmfile"] {
        let left = files_with(&snapshot, marker);
        assert!(left.is_empty(), "the next backup holds {marker}: {left:?}");
    }
}

/// Rows deleted outside a purge (here: a server_meta row) leave their bytes in SQLite's free
/// space; a backup or a pre-migration snapshot must not copy them.
#[test]
fn backups_and_pre_migration_snapshots_carry_no_free_pages() {
    let w = world();
    let junk = "zqxjunk ".repeat(600);
    db::set_meta(&w.c, "zqxjunk", &junk).unwrap();
    w.c.execute("DELETE FROM server_meta WHERE key = 'zqxjunk'", []).unwrap();
    w.c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
    assert!(contains(&fs::read(w.cfg.db_path()).unwrap(), "zqxjunk"), "the test needs free-page residue");
    let snapshot = backup::create(&w.cfg, Some(&w.scratch().join("backups"))).unwrap();
    assert!(files_with(&snapshot, "zqxjunk").is_empty(), "a backup copied free pages");

    // a database genuinely one migration behind (built by applying all but the last, so it
    // lacks that migration's indexes), with deleted bytes in its free space
    let len = db::MIGRATIONS.len();
    let mut cfg = w.cfg.clone();
    cfg.server.data_dir = w.scratch().join("old");
    cfg.backup.dir = Some(w.scratch().join("pre"));
    {
        let old = db::open(&cfg.db_path()).unwrap();
        for (_, sql) in &db::MIGRATIONS[..len - 1] {
            old.execute_batch(sql).unwrap();
        }
        db::set_meta(&old, "schema_version", &(len - 1).to_string()).unwrap();
        db::set_meta(&old, "zqxjunk", &junk).unwrap();
        old.execute("DELETE FROM server_meta WHERE key = 'zqxjunk'", []).unwrap();
        old.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
    }
    assert!(contains(&fs::read(cfg.db_path()).unwrap(), "zqxjunk"), "the test needs free-page residue");
    fs::create_dir_all(cfg.backup_dir()).unwrap();
    fs::write(cfg.backup_dir().join(".chorus-backups"), b"Chorus backups\n").unwrap();
    let index = |c: &Connection| -> bool {
        c.query_row("SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'message_time'", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
            == 1
    };
    let conn = chorus_server::open_and_migrate(&cfg).unwrap();
    assert!(index(&conn), "migrated");
    drop(conn);
    // the backup root also holds the owner-only blob pool D7's `prepare_private_root` makes
    let pre: Vec<PathBuf> = fs::read_dir(w.scratch().join("pre"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("pre-migrate-")))
        .collect();
    assert_eq!(pre.len(), 1, "{pre:?}");
    assert!(files_with(&w.scratch().join("pre"), "zqxjunk").is_empty(), "the pre-migration snapshot copied free pages");
    let old = Connection::open(&pre[0]).unwrap();
    assert_eq!(db::schema_version(&old).unwrap(), len - 1, "it is the database from before the migration");
    // and it lacks whatever the last migration creates, read from the migration itself rather than
    // hard-coded (D1/D3 append migrations; round 2 nit)
    let created = created_object(db::MIGRATIONS[len - 1].1);
    let present: i64 =
        old.query_row("SELECT count(*) FROM sqlite_master WHERE name = ?1", [&created], |r| r.get(0)).unwrap();
    assert_eq!(present, 0, "{created} comes from the last migration, so the older schema has none");
}

/// The name of the first object a migration's SQL creates (`CREATE TABLE`/`INDEX`/`VIEW`, optional
/// `IF NOT EXISTS`), so a test can prove an older database lacks it without hard-coding a name.
fn created_object(sql: &str) -> String {
    for keyword in [
        "CREATE TABLE IF NOT EXISTS",
        "CREATE INDEX IF NOT EXISTS",
        "CREATE UNIQUE INDEX IF NOT EXISTS",
        "CREATE TABLE",
        "CREATE INDEX",
        "CREATE UNIQUE INDEX",
        "CREATE VIEW",
    ] {
        if let Some(at) = sql.find(keyword) {
            let rest = &sql[at + keyword.len()..];
            let name: String = rest
                .trim_start()
                .split(|c: char| c.is_whitespace() || c == '(' || c == ';')
                .next()
                .unwrap_or("")
                .into();
            return name.trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']').to_string();
        }
    }
    panic!("the last migration creates no object the test can look for");
}

// ─── finding 5: no reader serves purged text once purge has reported ─────────────────────────

#[test]
fn a_purge_that_cannot_finish_changes_nothing() {
    let mut w = world();
    // legacy history of a post with no post.create: the rebuild refuses (D-107) after the purge
    // has chosen its ops
    exec(
        &w.c,
        "INSERT INTO post_revision(post_id, rev, text, entities, edited_at, hlc) VALUES ('ghost', 0, 'x', '[]', 1, 'h')",
        [],
    );
    let err = purge::run(&w.cfg, &mut w.c, &purge::Target::Message(M.into()), "test");
    assert!(err.is_err(), "the rebuild should refuse");
    let payload: String = w.c.query_row("SELECT payload FROM op WHERE id = ?1", [&w.send_op.id], |r| r.get(0)).unwrap();
    assert!(payload.contains("zqxmone"), "a failed purge left the log rewritten but the projections not: {payload}");

    // fixed, the same purge finishes, and the REST read stops serving the text at once
    exec(&w.c, "DELETE FROM post_revision WHERE post_id = 'ghost'", []);
    let done = purge::run(&w.cfg, &mut w.c, &purge::Target::Message(M.into()), "test").unwrap();
    assert!(done.contains(&w.send_op.id), "{done:?}");
    let seen = messages::one(&w.c, &api_data::Principal::owner(B), M).unwrap();
    assert!(seen.is_none(), "REST still serves the purged message: {seen:?}");
}

// ─── H1: an Op purge of a member/state/front op reaches what followers see ───────────────────

/// A purge's only true erase (D-053) must not leave a purged member's name in what other accounts
/// read: followers' front views, their history log, a space's view and the switch notifications
/// snapshotted all of it when the change was queued.
#[test]
fn an_op_purge_takes_its_content_out_of_followers_views_log_and_switch_notifications() {
    let mut w = world();
    let ids = purge::run(&w.cfg, &mut w.c, &purge::Target::Op(w.member_op.clone()), "fronts").unwrap();
    assert_eq!(ids, vec![w.member_op.clone()], "the member's create op was rewritten");
    let rows = rows_with(&w.c, "zqxomember");
    assert!(rows.is_empty(), "a purged member's name is still in {rows:?}");
    // and the API reads agree: a space member's front list no longer names it
    let seen = chorus_server::space_fronts::list(&w.c, B, SHARED).unwrap();
    assert!(!seen.to_string().contains("zqxomember"), "the space front API still shows the name: {seen}");
    // B's own content is untouched
    assert!(!rows_with(&w.c, "zqxbkeep").is_empty());
}

// ─── H2 (round 2): everything after the commit is durable and a rerun finishes it ─────────────

/// A purge that dies after its commit used to leave the target's attachment, its bundles and no
/// audit line for good: a rerun said "nothing to purge". The pending work is recorded in the
/// commit now, and any later purge, start or CLI run finishes it. One test per step.
#[test]
fn a_purge_cut_short_after_its_commit_is_finished_later() {
    for step in purge::CRASH_STEPS {
        let mut w = world();
        purge::crashes_after(*step);
        let err = purge::run(&w.cfg, &mut w.c, &purge::Target::Message(M.into()), "cut short").unwrap_err();
        assert!(err.to_string().contains("stopped after step"), "step {step}: {err}");
        assert!(purge::pending(&w.c).unwrap(), "step {step}: the committed purge left no record of its work");
        // the purge is over in the database whoever finishes the files
        assert!(rows_with(&w.c, "zqxmtwo").is_empty(), "step {step}: the transaction did not commit");

        let done = purge::finish_pending(&w.cfg, &w.c).unwrap();
        assert!(done.is_some(), "step {step}: a rerun found nothing to finish");
        assert!(!purge::pending(&w.c).unwrap(), "step {step}: the key stays set");
        for marker in ["zqxmblob", "zqxmfile", "zqxmone"] {
            let left = files_with(&w.data(), marker);
            assert!(left.is_empty(), "step {step}: {marker} is still under data/: {left:?}");
        }
        let snapshot = backup::create(&w.cfg, Some(&w.scratch().join(format!("b-{step}")))).unwrap();
        for marker in ["zqxmblob", "zqxmfile", "zqxmone"] {
            let left = files_with(snapshot.parent().unwrap(), marker);
            assert!(left.is_empty(), "step {step}: the next backup holds {marker}: {left:?}");
        }
        // one audit line for the purge, however many times it was retried
        let log = fs::read_to_string(w.data().join("purge.log")).unwrap();
        let lines = log.lines().filter(|l| l.contains(&w.send_op.id)).count();
        assert_eq!(lines, 1, "step {step}: purge.log has {lines} line(s) for the purge:\n{log}");
    }
}

/// Finding 4 (round 3): a purge whose after-commit work stopped (a crash on the same boundary a
/// failed scrub leaves) must not replay its file phases over what arrived after the purge: a
/// survivor's new upload of the same bytes and a new CLI export both stay (D-462, round 3 finding 4).
#[test]
fn a_failed_scrub_does_not_replay_blob_deletion_onto_a_new_upload() {
    let mut w = world();
    let body: &[u8] = b"zqxmblob the attached bytes";
    let hash = format!("{:x}", Sha256::digest(body));
    // the file phase is done and the transaction committed; the step after the blobs is where a
    // failed scrub leaves the work - the durable key still says there is work to finish
    purge::crashes_after(4);
    let err = purge::run(&w.cfg, &mut w.c, &purge::Target::Message(M.into()), "cut short").unwrap_err();
    assert!(err.to_string().contains("stopped after step"), "{err}");
    assert!(purge::pending(&w.c).unwrap(), "the committed purge left no record of its work");
    let old_file = w.cfg.blob_dir().join(&hash[..2]).join(&hash[2..4]).join(&hash);
    assert!(!old_file.exists(), "the purge's own file phase deleted the attachment");

    // A is a survivor of a message purge and re-uploads the same bytes (an acknowledged 201) before
    // its op arrives; a CLI export of A is made too
    fs::create_dir_all(old_file.parent().unwrap()).unwrap();
    fs::write(&old_file, body).unwrap();
    exec(
        &w.c,
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete) VALUES (?1,?2,'image/png',0,?3,?2,1)",
        params![hash, body.len() as i64, A],
    );
    let fresh = export_job::dir(&w.cfg).join(format!("{A}-{}-0000beef", NOW + 1));
    fs::create_dir_all(&fresh).unwrap();
    fs::write(fresh.join("ops.jsonl"), b"zqxafresh").unwrap();

    purge::finish_pending(&w.cfg, &w.c).unwrap();
    let rows: i64 = w.c.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(rows, 1, "the retried purge deleted the survivor's new upload row");
    assert!(old_file.exists(), "the retried purge deleted the survivor's new file");
    assert!(fresh.exists(), "the retried purge deleted the new CLI export");
    assert!(!purge::pending(&w.c).unwrap(), "the work really finished");
}

/// Round 4 finding 9a: the remaining stored-file hashes are persisted one at a time. An error on
/// the second must not replay the first onto a survivor's post-purge re-upload of the same bytes.
#[test]
fn a_later_blob_error_does_not_leave_an_earlier_hash_to_replay() {
    let w = world();
    let h1 = format!("{:064x}", 11u32);
    let h2 = format!("{:064x}", 12u32);
    for h in [&h1, &h2] {
        let path = w.cfg.blob_dir().join(&h[..2]).join(&h[2..4]).join(h);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"bytes").unwrap();
        exec(
            &w.c,
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,5,'text/plain',0,?2,5,1)",
            params![h, B],
        );
    }
    let pending = purge::Pending {
        run: "r9a".into(),
        at: NOW,
        asked: "message".into(),
        ids: vec![],
        authors: vec![B.to_string()],
        account: None,
        blobs: vec![h1.clone(), h2.clone()],
        uploads: vec![],
        deleted: vec![],
        exports_done: true,
    };
    exec(
        &w.c,
        "INSERT INTO server_meta(key,value) VALUES ('purge_pending',?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [serde_json::to_string(&pending).unwrap()],
    );
    exec(
        &w.c,
        &format!(
            "CREATE TEMP TRIGGER abort_h2 BEFORE DELETE ON blob WHEN old.hash = '{h2}' \
             BEGIN SELECT RAISE(ABORT, 'injected'); END"
        ),
        [],
    );
    assert!(purge::finish_pending(&w.cfg, &w.c).is_err(), "the injected error must stop the loop");
    let left: String =
        w.c.query_row("SELECT value FROM server_meta WHERE key = 'purge_pending'", [], |r| r.get(0)).unwrap();
    let left: purge::Pending = serde_json::from_str(&left).unwrap();
    assert_eq!(left.blobs, vec![h2.clone()], "a finished hash stayed queued for a replay");
    let h1_path = w.cfg.blob_dir().join(&h1[..2]).join(&h1[2..4]).join(&h1);
    assert!(!h1_path.exists(), "the first file was deleted");
}

/// Round 4 finding 9b: `pending.uploads` is persisted one processed entry at a time, exactly like
/// `pending.blobs`. An error on the second must not leave the first queued for a replay whose file
/// is already gone.
#[test]
fn a_later_upload_error_does_not_leave_an_earlier_file_to_replay() {
    let w = world();
    let h1 = format!("{:064x}", 21u32);
    let h2 = format!("{:064x}", 22u32);
    let n1 = format!("{h1}.{B}.part");
    let n2 = format!("{h2}.{B}.part");
    for (h, n) in [(&h1, &n1), (&h2, &n2)] {
        let path = w.cfg.blob_dir().join(&h[..2]).join(&h[2..4]).join(n);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"bytes").unwrap();
        exec(&w.c, "INSERT INTO blob_cleanup(hash,account_id,name,at) VALUES (?1,?2,?3,0)", params![h, B, n]);
    }
    let entry = |h: &str, n: &str| (h.to_string(), B.to_string(), n.to_string());
    let pending = purge::Pending {
        run: "r9b".into(),
        at: NOW,
        asked: "account".into(),
        ids: vec![],
        authors: vec![B.to_string()],
        account: None,
        blobs: vec![],
        uploads: vec![entry(&h1, &n1), entry(&h2, &n2)],
        deleted: vec![],
        exports_done: true,
    };
    exec(
        &w.c,
        "INSERT INTO server_meta(key,value) VALUES ('purge_pending',?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [serde_json::to_string(&pending).unwrap()],
    );
    exec(
        &w.c,
        &format!(
            "CREATE TEMP TRIGGER abort_part2 BEFORE DELETE ON blob_cleanup WHEN old.hash = '{h2}' \
             BEGIN SELECT RAISE(ABORT, 'injected'); END"
        ),
        [],
    );
    assert!(purge::finish_pending(&w.cfg, &w.c).is_err(), "the injected error must stop the loop");
    let left: String =
        w.c.query_row("SELECT value FROM server_meta WHERE key = 'purge_pending'", [], |r| r.get(0)).unwrap();
    let left: purge::Pending = serde_json::from_str(&left).unwrap();
    assert_eq!(left.uploads, vec![entry(&h2, &n2)], "a finished upload entry stayed queued for a replay");
    let h1_path = w.cfg.blob_dir().join(&h1[..2]).join(&h1[2..4]).join(&n1);
    assert!(!h1_path.exists(), "the first part file was deleted");
}

/// The CLI finds a purge an earlier run could not finish, even when the target is gone by now: it
/// finishes it instead of saying there is nothing to purge.
#[test]
fn the_purge_cli_finishes_what_an_earlier_run_left() {
    let mut w = world();
    purge::crashes_after(1);
    purge::run(&w.cfg, &mut w.c, &purge::Target::Account(A.into()), "cut short").unwrap_err();
    let toml = w.root.join("chorus.toml");
    fs::write(&toml, format!("[server]\ndata_dir = '{}'\n", w.data().to_string_lossy().replace('\\', "/"))).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_chorus-server"))
        .arg("--config")
        .arg(&toml)
        .args(["purge", "--account", A, "--yes", "--online"])
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{said}");
    let left = files_with(&w.data(), "zqxapart");
    assert!(left.is_empty(), "the earlier purge's part file is still there: {left:?}\n{said}");
    assert!(!said.contains("no account"), "{said}");
}

// ─── H3 (round 2): the scrub uses disk, and a scrub that cannot run never stops the server ──────

/// The VACUUM builds the new database in a temporary copy. In RAM that copy was the whole database
/// on top of the rebuild's cache (an OOM kill that then left `purge_scrub` set and stopped the
/// server from starting: a systemd restart loop). It is on disk now, and the scrub's own log line
/// says so.
#[test]
fn the_scrub_builds_the_database_on_disk_not_in_ram() {
    use std::sync::atomic::Ordering;
    let w = world();
    let before: i64 = w.c.query_row("PRAGMA temp_store", [], |r| r.get(0)).unwrap();
    purge::SCRUB_TEMP_STORE.store(-1, Ordering::Relaxed);
    purge::scrub(&w.cfg, &w.c).unwrap();
    assert_eq!(purge::SCRUB_TEMP_STORE.load(Ordering::Relaxed), 1, "the scrub ran with temp_store = FILE");
    let after: i64 = w.c.query_row("PRAGMA temp_store", [], |r| r.get(0)).unwrap();
    assert_eq!(after, before, "and the connection goes back to the server's setting");
}

/// A failed scrub is recorded and retried, never fatal: the server starts, serves, and the next
/// purge or start tries again (D-462).
#[test]
fn a_scrub_that_cannot_run_does_not_stop_the_server() {
    let w = world();
    db::set_meta(&w.c, "purge_scrub", "1").unwrap();
    // a second connection holds the write lock, so the VACUUM cannot take it (busy timeout 5 s)
    let other = Connection::open(w.cfg.db_path()).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = std::time::Instant::now();
    purge::finish_if_pending(&w.cfg, &w.c); // open_and_migrate calls this and ignores its outcome
    let waited = started.elapsed();
    other.execute_batch("ROLLBACK").unwrap();
    assert!(waited >= std::time::Duration::from_secs(1), "the scrub did try (and waited)");
    let state = purge::state(&w.c).unwrap();
    assert_eq!(state["scrub_pending"], true, "the scrub stays pending for the next attempt");
    let health = chorus_server::health::snapshot_db(&w.c, 0).unwrap();
    assert_eq!(health["purge"]["scrub_pending"], true, "/admin/health shows it: {health}");
    // and once the lock is free, the same call finishes it
    purge::finish_if_pending(&w.cfg, &w.c);
    assert_eq!(purge::state(&w.c).unwrap()["scrub_pending"], false);
}

// ─── M1/M2 (round 2): a backup that overlaps a purge, an export that finishes during one ──────

/// A nightly `VACUUM INTO` takes its read snapshot at the start; a purge committing while it runs
/// leaves the copy holding what the purge erased, dated after it. The purge bumps a generation in
/// its transaction and the copy carries the value it was taken at, so a stale one is recognised
/// and never published (M1).
#[test]
fn a_backup_taken_before_a_purge_committed_is_stale() {
    let mut w = world();
    let copy = w.scratch().join("during.db");
    db::backup_to(&w.c, &copy).unwrap();
    assert!(backup::copy_is_current(&copy, &w.c).unwrap(), "nothing purged yet, so it is current");
    purge::run(&w.cfg, &mut w.c, &purge::Target::Message(M.into()), "test").unwrap();
    assert!(!backup::copy_is_current(&copy, &w.c).unwrap(), "the copy predates the purge and is stale");
    // and a fresh backup is current again
    let snapshot = backup::create(&w.cfg, Some(&w.scratch().join("b"))).unwrap();
    let live = db::open(&w.cfg.db_path()).unwrap();
    assert!(backup::copy_is_current(&snapshot.join("chorus.db"), &live).unwrap());
}

/// An export whose last report passes just before a purge cancels its job, and whose `finish` write
/// waits on the purge's lock, must not publish the bundle the purge cancelled (M2).
#[test]
fn a_cancelled_export_job_does_not_finish_done() {
    let w = world();
    let id = match export_job::create(&w.c, A, NOW).unwrap() {
        export_job::Created::New(id) => id,
        export_job::Created::Busy(id) => id,
    };
    assert!(export_job::cancel(&w.c, &w.cfg, A, &id, NOW).unwrap());
    export_job::finish(&w.c, &id, Ok(("late.zip".into(), 10)), NOW).unwrap();
    let (status, key): (String, Option<String>) = w
        .c
        .query_row("SELECT status, download_key FROM export_job WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!((status.as_str(), key), ("cancelled", None), "a cancelled job must not become done");
    let told: i64 =
        w.c.query_row(
            "SELECT count(*) FROM notification WHERE kind = 'export_ready' AND instr(payload, ?1) > 0",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(told, 0, "and nobody is told it is ready");
}

/// L1 (round 2): a purged `post.edit` takes its own retained revision. `post_history::write` keeps
/// legacy rows unless the reconstruction is complete, and with the edit purged it never is, so the
/// edit's text used to stay in `post_revision` for good.
#[test]
fn an_op_purge_of_a_post_edit_takes_its_retained_revision() {
    let mut w = world();
    let edit = w.push(A, "post.edit", &format!("account:{A}"), P, json!({"text": "zqxolegacyedit", "entities": []}));
    // legacy history of that edit, keyed by the op's own clock, which no op can rebuild (D-107);
    // `post_history::write` keeps it because the reconstruction is incomplete once the edit is gone
    let hlc = edit.hlc.to_string();
    exec(
        &w.c,
        "INSERT INTO post_revision(post_id, rev, title, text, entities, edited_at, hlc) VALUES (?1, 99, NULL, 'zqxolegacyedit', '[]', 2, ?2)",
        params![P, hlc],
    );
    let before = rows_with(&w.c, "zqxolegacyedit");
    assert!(before.iter().any(|r| r.starts_with("post_revision.")), "the world seeds retained history: {before:?}");
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(edit.id.clone()), "test").unwrap();
    let after = rows_with(&w.c, "zqxolegacyedit");
    assert!(after.is_empty(), "the purged edit's retained text is still in {after:?}");
}

// ─── addendum 2/3: the tombstone keeps the structure, never the content ───────────────────────

/// A purged op's tombstone keeps the structural fields (channel, reply, visibility) so a rebuild
/// keeps the thread/channel structure the message was part of - and nothing it said.
#[test]
fn a_purged_message_keeps_its_structure_and_loses_its_content() {
    let mut w = world();
    // a thread under M, and a reply to M
    let thread = "0192f8c2-0000-7000-8000-000000000601";
    let in_thread = "0192f8c2-0000-7000-8000-000000000602";
    w.push(
        A,
        "channel.create",
        &format!("space:{SHARED}"),
        thread,
        json!({"space_id": SHARED, "kind": "thread", "name": "zqxmthread", "parent_message_id": M}),
    );
    w.push(
        A,
        "message.send",
        &format!("space:{SHARED}"),
        in_thread,
        json!({"channel_id": thread, "authors": [KAI], "text": "zqxminthead", "entities": []}),
    );
    let reply = "0192f8c2-0000-7000-8000-000000000603";
    w.push(
        A,
        "message.send",
        &format!("space:{SHARED}"),
        reply,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxmreply", "entities": [],
               "reply_to": M}),
    );
    purge::run(&w.cfg, &mut w.c, &purge::Target::Message(M.into()), "test").unwrap();

    // the tombstone: structure kept, content gone
    let payload: String = w.c.query_row("SELECT payload FROM op WHERE id = ?1", [&w.send_op.id], |r| r.get(0)).unwrap();
    let v: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(v["purged"], json!(true), "{payload}");
    assert_eq!(v["channel_id"], json!(GENERAL), "where it was is kept: {payload}");
    assert!(v.get("text").is_none() && v.get("authors").is_none() && v.get("entities").is_none(), "{payload}");
    assert!(!payload.contains("zqxmone"), "{payload}");

    // the thread channel and its messages keep their structure
    let thread_channel: String =
        w.c.query_row("SELECT parent_message_id FROM channel WHERE id = ?1", [thread], |r| r.get(0)).unwrap();
    assert_eq!(thread_channel, M, "the thread is still the thread of M");
    let still_there = messages::one(&w.c, &api_data::Principal::owner(B), in_thread).unwrap();
    assert!(still_there.is_some(), "a thread under a purged public message is still readable");
    // the reply keeps pointing at where M was
    let reply_row: (String, Option<String>) = w
        .c
        .query_row("SELECT channel_id, reply_to_id FROM message WHERE id = ?1", [reply], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(reply_row, (GENERAL.to_string(), Some(M.to_string())), "the reply's structure is unchanged");
    // and no content of M survives anywhere
    for marker in ["zqxmone", "zqxmtwo", "zqxmfile"] {
        assert!(rows_with(&w.c, marker).is_empty(), "{marker} survived: {:?}", rows_with(&w.c, marker));
    }
}

/// Addendum 3: a thread under an erased ASIDE stays invisible to an account that could not see the
/// aside. The parent row is gone, so the aside check reads the tombstone's visibility mode.
#[test]
fn a_thread_under_an_erased_aside_stays_hidden() {
    let mut w = world();
    let aside = "0192f8c2-0000-7000-8000-000000000701";
    let thread = "0192f8c2-0000-7000-8000-000000000702";
    let in_thread = "0192f8c2-0000-7000-8000-000000000703";
    let op = w.push(
        A,
        "message.send",
        &format!("space:{SHARED}"),
        aside,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxmaside", "entities": [],
               "visibility": {"mode": "aside"}}),
    );
    w.push(
        A,
        "channel.create",
        &format!("space:{SHARED}"),
        thread,
        json!({"space_id": SHARED, "kind": "thread", "name": "zqxmasidethread", "parent_message_id": aside}),
    );
    w.push(
        A,
        "message.send",
        &format!("space:{SHARED}"),
        in_thread,
        json!({"channel_id": thread, "authors": [KAI], "text": "zqxminthead", "entities": []}),
    );
    // B (another member of the space) cannot see the aside's thread, before or after the purge
    assert!(messages::one(&w.c, &api_data::Principal::owner(B), in_thread).unwrap().is_none(), "hidden as an aside");
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(op.id.clone()), "test").unwrap();
    let seen = messages::one(&w.c, &api_data::Principal::owner(B), in_thread).unwrap();
    assert!(seen.is_none(), "erasing the aside made its thread public: {seen:?}");
    let payload: String = w.c.query_row("SELECT payload FROM op WHERE id = ?1", [&op.id], |r| r.get(0)).unwrap();
    assert!(payload.contains("\"mode\":\"aside\""), "the tombstone keeps the mode the check reads: {payload}");
    // the author still reads their own thread
    assert!(messages::one(&w.c, &api_data::Principal::owner(A), in_thread).unwrap().is_some());
}

// ─── finding 1 (round 3): a structured tombstone is purged everywhere the log is replayed ─────

/// Finding 1: the tombstone keeps the structural fields, so `op::is_purged` must not require the
/// marker alone. A second purge, `chorus-server rebuild` and `backup::restore`'s verify-rebuild all
/// replay the log: each used to project ghost `message`/`post` rows the purge had erased.
#[test]
fn backup_restore_and_rebuild_keep_structured_tombstones_unprojected() {
    let mut w = world();
    purge::run(&w.cfg, &mut w.c, &purge::Target::Message(M.into()), "first").unwrap();
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(w.post_op.clone()), "second").unwrap();
    // both tombstones carry structural fields (channel_id, visibility)
    for (id, kind) in [(&w.send_op.id, "message.send"), (&w.post_op, "post.create")] {
        let payload: String = w.c.query_row("SELECT payload FROM op WHERE id = ?1", [id], |r| r.get(0)).unwrap();
        let v: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(v["purged"], json!(true), "{kind}: {payload}");
        assert!(v.get("channel_id").is_some() || v.get("visibility").is_some(), "{kind} keeps no structure: {payload}");
    }
    let ghosts = |c: &Connection| -> i64 {
        c.query_row(
            "SELECT (SELECT count(*) FROM message WHERE id = ?1) + (SELECT count(*) FROM post WHERE id = ?2)",
            params![M, P],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(ghosts(&w.c), 0, "the second purge's rebuild projected a purged row");

    let snapshot = backup::create(&w.cfg, Some(&w.scratch().join("b"))).unwrap();
    let into = w.scratch().join("restored");
    backup::restore(&snapshot, &into).unwrap();
    let mut restored = Connection::open(into.join("chorus.db")).unwrap();
    chorus_server::project::rebuild(&mut restored).unwrap();
    assert_eq!(ghosts(&restored), 0, "a rebuild of the restored backup projected a purged row");
    // and the tombstones are still the tombstones (a rebuild does not rewrite the log)
    let still: i64 = restored
        .query_row("SELECT count(*) FROM op WHERE id IN (?1, ?2)", params![w.send_op.id, w.post_op], |r| r.get(0))
        .unwrap();
    assert_eq!(still, 2);
}

// ─── finding 6 (round 3): an Op purge reaches member state, notifications and avatars ─────────

/// Finding 6: a member's state note (`pref.set` `member_status:`) is snapshotted into followers'
/// front views; no front-facing kind names `pref`, so an Op purge left it there.
#[test]
fn an_op_purge_of_a_member_status_note_clears_followers_views_and_switches() {
    let mut w = world();
    let key = format!("member_status:{KAI2}");
    let status = w.push(
        A,
        "pref.set",
        &format!("account:{A}"),
        KAI2,
        json!({"key": key, "value": {"tags": ["zqxstatustag"], "note": "zqxstatusnote", "at": NOW,
                                      "audience": {"mode": "followers"}}}),
    );
    // what the notifier had already snapshotted for B (follower_front_view.entries and a switch)
    exec(
        &w.c,
        "INSERT INTO follower_front_view(follower_account_id,target_account_id,front_id,front_name,entries,displayed_since,revealed_at)
         VALUES (?1,?2,'f2','zqxafront','[{\"name\":\"zqxomember\",\"state\":{\"note\":\"zqxstatusnote\"}}]',0,0)",
        params![B, A],
    );
    exec(
        &w.c,
        "INSERT INTO notification(id,recipient_account_id,kind,source_op_id,payload,created_at,due_at,delivered_at)
         VALUES (?1,?2,'switch',NULL,?3,0,0,0)",
        params![
            new_id(NOW as u64, [230; 10]),
            B,
            json!({"target_account_id": A, "states": {KAI2: "zqxstatusnote"}}).to_string()
        ],
    );
    assert!(!rows_with(&w.c, "zqxstatusnote").is_empty(), "the world seeds the snapshot");
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(status.id.clone()), "test").unwrap();
    let left = rows_with(&w.c, "zqxstatusnote");
    assert!(left.is_empty(), "a purged member state note is still in {left:?}");
}

/// Finding 6: purging a member's `member.create` left its name in `post`/`alert_request` rows and
/// in a chat notification's `sender` snapshot (only switches were matched).
#[test]
fn an_op_purge_of_a_member_clears_alert_and_chat_notifications_naming_it() {
    let mut w = world();
    let note = |c: &Connection, n: u8, kind: &str, payload: Value| {
        exec(
            c,
            "INSERT INTO notification(id,recipient_account_id,kind,source_op_id,payload,created_at,due_at,delivered_at)
             VALUES (?1,?2,?3,NULL,?4,0,0,0)",
            params![new_id(NOW as u64, [240 + n; 10]), B, kind, payload.to_string()],
        );
    };
    note(
        &w.c,
        1,
        "alert_request",
        json!({"t": "alert", "kind": "alert_request", "title": "B asked", "text": "zqxalertnote",
               "member_id": KAI2, "account_id": B}),
    );
    note(
        &w.c,
        2,
        "message",
        json!({"t": "message", "kind": "mention", "title": "zqxchatnote", "text": "hi",
               "channel_id": GENERAL, "message_id": M, "scope": format!("space:{SHARED}"),
               "sender": {"name": "zqxomember"}}),
    );
    note(
        &w.c,
        3,
        "post",
        json!({"t": "post", "kind": "post", "title": "zqxpostnote", "text": "hi",
               "post_id": P, "account_id": A, "member_id": KAI2}),
    );
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(w.member_op.clone()), "test").unwrap();
    for marker in ["zqxalertnote", "zqxchatnote", "zqxpostnote"] {
        let left = rows_with(&w.c, marker);
        assert!(left.is_empty(), "a notification naming the purged member is still in {left:?}");
    }
    // and not just the marker: the member's name is gone from every notification row
    let named: i64 =
        w.c.query_row("SELECT count(*) FROM notification WHERE instr(payload, 'zqxomember') > 0", [], |r| r.get(0))
            .unwrap();
    assert_eq!(named, 0, "a purged member's name survives in a notification");
}

/// Round 4 finding 5: a chat, handover or post notification names a co-authored message or post
/// only by its id, while its `sender`/`title` snapshots every author. Purging one co-author must
/// take those rows even though none of their payloads names the member by id.
#[test]
fn an_op_purge_of_a_co_authored_member_clears_chat_and_post_notifications() {
    let mut w = world();
    let shared = format!("space:{SHARED}");
    let co = "0192f8c2-0000-7000-8000-000000000c01";
    w.push(
        A,
        "message.send",
        &shared,
        co,
        json!({"channel_id": GENERAL, "authors": [KAI, KAI2], "text": "zqxcoauthored", "entities": []}),
    );
    // P already has KAI as its first author; the second author is the purged member
    exec(&w.c, "INSERT INTO post_author(post_id,member_id,position) VALUES (?1,?2,1)", params![P, KAI2]);
    let note = |c: &Connection, n: u8, kind: &str, payload: Value| {
        exec(
            c,
            "INSERT INTO notification(id,recipient_account_id,kind,source_op_id,payload,created_at,due_at,delivered_at)
             VALUES (?1,?2,?3,NULL,?4,0,0,0)",
            params![new_id(NOW as u64, [250 + n; 10]), B, kind, payload.to_string()],
        );
    };
    note(
        &w.c,
        1,
        "message",
        json!({"t": "message", "kind": "mention", "title": "Kai & zqxomember", "text": "zqxcotext",
               "message_id": co, "scope": shared, "sender": {"name": "Kai & zqxomember"}}),
    );
    note(
        &w.c,
        2,
        "handover",
        json!({"t": "handover", "kind": "handover", "title": "Kai & zqxomember", "text": "zqxhandovertext",
               "message_id": co, "scope": shared, "sender": {"name": "Kai & zqxomember"}}),
    );
    note(
        &w.c,
        3,
        "post",
        json!({"t": "post", "kind": "post", "title": "Kai & zqxomember posted", "text": "zqxposttext",
               "post_id": P, "account_id": A, "member_id": KAI, "sender": {"name": "Kai & zqxomember"}}),
    );
    assert!(!rows_with(&w.c, "zqxomember").is_empty());
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(w.member_op.clone()), "test").unwrap();
    let left = rows_with(&w.c, "zqxomember");
    assert!(left.is_empty(), "a co-authored chat, handover or post notification survived: {left:?}");
}

/// Round 4 finding 5: a kept chat's "for <name>" title and `reply_as`, and a poll nudge's
/// "<who> nudged <name>" title, are name-only snapshots. They belong to the purge author's account
/// and spaces, and are cleared there.
#[test]
fn an_op_purge_of_a_member_clears_kept_titles_and_poll_nudges_in_the_authors_scope() {
    let mut w = world();
    let shared = format!("space:{SHARED}");
    let note = |c: &Connection, n: u8, kind: &str, recipient: &str, payload: Value| {
        exec(
            c,
            "INSERT INTO notification(id,recipient_account_id,kind,source_op_id,payload,created_at,due_at,delivered_at)
             VALUES (?1,?2,?3,NULL,?4,0,0,0)",
            params![new_id(NOW as u64, [n; 10]), recipient, kind, payload.to_string()],
        );
    };
    // kept chat: title and reply_as both name the member, message id names a live message
    note(
        &w.c,
        4,
        "message",
        B,
        json!({"t": "message", "kind": "mention", "title": "Club for zqxomember", "text": "zqxkepttext",
               "message_id": M, "scope": shared, "sender": {"name": "Kai"}, "reply_as": KAI2}),
    );
    // kept title alone (a delivery-time refresh may drop reply_as but keep the title)
    note(
        &w.c,
        5,
        "message",
        B,
        json!({"t": "message", "kind": "mention", "title": "Club for zqxomember", "text": "zqxkepttitle",
               "message_id": M, "scope": shared, "sender": {"name": "Kai"}}),
    );
    // poll nudge: only the title names the nudged member, and it is sent to the author's account
    note(
        &w.c,
        6,
        "poll_nudge",
        A,
        json!({"t": "poll", "kind": "poll_nudge", "title": "Kai nudged zqxomember", "text": "zqxpolltext",
               "message_id": M, "scope": shared, "sender": {"name": "Kai"}}),
    );
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(w.member_op.clone()), "test").unwrap();
    for marker in ["zqxkepttext", "zqxkepttitle", "zqxpolltext"] {
        assert!(
            rows_with(&w.c, marker).is_empty(),
            "{marker} survived the member purge: {:?}",
            rows_with(&w.c, marker)
        );
    }
}

/// Purge r5 Finding #3: `instr(title, name)` stopped at the first match inside a prefix-sharing
/// name like `"Kaitlyn"`, leaving `"Kaitlyn nudged Kai"` and `"Kaitlyn · for Kai"` behind.
#[test]
fn an_op_purge_of_a_member_clears_poll_nudges_and_kept_titles_when_another_name_shares_its_prefix() {
    let mut w = world();
    let sa = format!("account:{A}");
    let shared = format!("space:{SHARED}");
    let kaitlyn = "0192f8c2-0000-7000-8000-000000000a11";
    let kai_short = "0192f8c2-0000-7000-8000-000000000a12";
    let poll_msg = "0192f8c2-0000-7000-8000-000000000881";

    w.push(A, "member.create", &sa, kaitlyn, json!({"name": "Kaitlyn"}));
    let kai_op = w.push(A, "member.create", &sa, kai_short, json!({"name": "Kai"}));
    w.push(
        A,
        "message.send",
        &shared,
        poll_msg,
        json!({
            "channel_id": GENERAL,
            "authors": [kaitlyn],
            "text": "zqxprefixquestion",
            "entities": [],
            "poll": {"question": "zqxprefixpollq", "multiple": false,
                     "options": [{"id": "a", "text": "A"}, {"id": "b", "text": "B"}]}
        }),
    );
    w.push(A, "poll.nudge", &sa, poll_msg, json!({"by_member_id": kaitlyn, "member_ids": [kai_short]}));

    let note = |c: &Connection, n: u8, kind: &str, recipient: &str, payload: Value| {
        exec(
            c,
            "INSERT INTO notification(id,recipient_account_id,kind,source_op_id,payload,created_at,due_at,delivered_at)
             VALUES (?1,?2,?3,NULL,?4,0,0,0)",
            params![new_id(NOW as u64, [n; 10]), recipient, kind, payload.to_string()],
        );
    };
    // Orphaned poll nudge (NULL source_op_id) + kept chat without `reply_as`
    note(
        &w.c,
        11,
        "poll_nudge",
        A,
        json!({"t": "poll", "kind": "poll_nudge", "title": "Kaitlyn nudged Kai", "text": "zqxprefixorphan",
               "message_id": M, "scope": shared, "sender": {"name": "Kaitlyn"}}),
    );
    note(
        &w.c,
        12,
        "message",
        B,
        json!({"t": "message", "kind": "mention", "title": "Kaitlyn · for Kai", "text": "zqxprefixkept",
               "message_id": M, "scope": shared, "sender": {"name": "Kaitlyn"}}),
    );
    // Control: another member whose name only starts with "Kai" must NOT be false-matched
    note(
        &w.c,
        13,
        "message",
        B,
        json!({"t": "message", "kind": "mention", "title": "Kaitlyn · for Kaitlyn", "text": "zqxprefixcontrol",
               "message_id": M, "scope": shared, "sender": {"name": "Kaitlyn"}}),
    );

    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(kai_op.id), "test").unwrap();

    let poll_notes: i64 =
        w.c.query_row("SELECT count(*) FROM notification WHERE instr(payload, 'zqxprefixpollq') > 0", [], |r| r.get(0))
            .unwrap();
    assert_eq!(poll_notes, 0, "poll_nudge notification for Kai survived");
    for marker in ["zqxprefixorphan", "zqxprefixkept"] {
        assert!(rows_with(&w.c, marker).is_empty(), "{marker} survived purging Kai: {:?}", rows_with(&w.c, marker));
    }
    assert!(
        !rows_with(&w.c, "zqxprefixcontrol").is_empty(),
        "a prefix-sharing name without whole-word Kai was falsely deleted"
    );
}

/// Purge r5 Finding #5: the name-only rule is scoped to the purge author's *content*, not only
/// the space. A and B share space S and both have a member named "Alex"; B's live message in S
/// carries B's "Alex" in its notification snapshot, so purging A's "Alex" must leave it alone.
#[test]
fn an_op_purge_of_a_member_leaves_a_shared_space_namesakes_live_message_alone() {
    let mut w = world();
    let sa = format!("account:{A}");
    let sb = format!("account:{B}");
    let shared = format!("space:{SHARED}");
    const ALEX_A: &str = "0192f8c2-0000-7000-8000-000000000a21";
    const ALEX_B: &str = "0192f8c2-0000-7000-8000-000000000b21";
    const B_MESSAGE: &str = "0192f8c2-0000-7000-8000-0000000003b1";

    let alex_a = w.push(A, "member.create", &sa, ALEX_A, json!({"name": "Alex"}));
    w.push(B, "member.create", &sb, ALEX_B, json!({"name": "Alex"}));
    w.push(
        B,
        "message.send",
        &shared,
        B_MESSAGE,
        json!({"channel_id": GENERAL, "authors": [ALEX_B], "text": "zqxbnamesake", "entities": []}),
    );

    let note = |c: &Connection, n: u8, recipient: &str, payload: Value| {
        exec(
            c,
            "INSERT INTO notification(id,recipient_account_id,kind,source_op_id,payload,created_at,due_at,delivered_at)
             VALUES (?1,?2,'message',NULL,?3,0,0,0)",
            params![new_id(NOW as u64, [n; 10]), recipient, payload.to_string()],
        );
    };
    // B's live message in the shared space: the snapshot names "Alex", but the message is B's. Its
    // base title never carries a kept chat's " · for <name>" suffix (that names the recipient's own
    // member and only appears in kept DMs), so the namesake row here is a shared-space one.
    note(
        &w.c,
        21,
        A,
        json!({"t": "message", "kind": "mention", "title": "Alex · #general", "text": "zqxbnamesakenote",
               "message_id": B_MESSAGE, "scope": shared, "sender": {"name": "Alex"}}),
    );
    // A's own live message: its name-only snapshot still goes
    note(
        &w.c,
        22,
        A,
        json!({"t": "message", "kind": "mention", "title": "Alex · for Alex", "text": "zqxanamesakenote",
               "message_id": M, "scope": shared, "sender": {"name": "Alex"}}),
    );
    // an orphaned snapshot (its message is gone) still goes
    note(
        &w.c,
        23,
        A,
        json!({"t": "message", "kind": "mention", "title": "Alex · for Alex", "text": "zqxonamesakenote",
               "scope": shared, "sender": {"name": "Alex"}}),
    );

    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(alex_a.id), "test").unwrap();

    assert!(
        !rows_with(&w.c, "zqxbnamesakenote").is_empty(),
        "B's live message in the shared space lost its notification: {:?}",
        rows_with(&w.c, "zqxbnamesakenote")
    );
    for marker in ["zqxanamesakenote", "zqxonamesakenote"] {
        assert!(
            rows_with(&w.c, marker).is_empty(),
            "{marker} survived purging A's Alex: {:?}",
            rows_with(&w.c, marker)
        );
    }
}

/// Purge r6 Finding #1: a kept DM's " · for <name>" title suffix and a poll nudge's "<who> nudged
/// <name>" title name the *recipient's* own members, never the sender's. Another account's live
/// message (its `message.account_id` is not the purge author's) must not spare them, while a kept
/// title that names an unpurged member of the recipient stays.
#[test]
fn an_op_purge_of_a_member_clears_kept_dm_titles_and_poll_nudges_on_another_accounts_live_message() {
    let mut w = world();
    let sa = format!("account:{A}");
    let shared = format!("space:{SHARED}");
    const KAI_NEW: &str = "0192f8c2-0000-7000-8000-000000000a31";
    const B_MESSAGE: &str = "0192f8c2-0000-7000-8000-000000000b31";

    let kai = w.push(A, "member.create", &sa, KAI_NEW, json!({"name": "Kai"}));
    w.push(
        B,
        "message.send",
        &shared,
        B_MESSAGE,
        json!({"channel_id": GENERAL, "authors": [JUNE], "text": "zqxr6live", "entities": []}),
    );
    let note = |c: &Connection, n: u8, kind: &str, payload: Value| {
        exec(
            c,
            "INSERT INTO notification(id,recipient_account_id,kind,source_op_id,payload,created_at,due_at,delivered_at)
             VALUES (?1,?2,?3,NULL,?4,0,0,0)",
            params![new_id(NOW as u64, [n; 10]), A, kind, payload.to_string()],
        );
    };
    // (a) a kept DM's title suffix names A's own kept member "Kai" (reply_as is another, unpurged)
    note(
        &w.c,
        31,
        "dm",
        json!({"t": "message", "kind": "dm", "title": "June · for Kai", "text": "zqxr6keptdm",
               "message_id": B_MESSAGE, "scope": shared, "sender": {"name": "June"}, "reply_as": KAI2}),
    );
    // (b) an orphaned poll nudge (no source op) names A's nudged member "Kai"
    note(
        &w.c,
        32,
        "poll_nudge",
        json!({"t": "poll", "kind": "poll_nudge", "title": "Kaitlyn nudged Kai", "text": "zqxr6nudge",
               "message_id": B_MESSAGE, "scope": shared, "sender": {"name": "Kaitlyn"}}),
    );
    // (c) control: the suffix names A's unpurged "Bob", so the row stays
    note(
        &w.c,
        33,
        "dm",
        json!({"t": "message", "kind": "dm", "title": "Kai · for Bob", "text": "zqxr6control",
               "message_id": B_MESSAGE, "scope": shared, "sender": {"name": "Kai"}}),
    );

    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(kai.id), "test").unwrap();

    for marker in ["zqxr6keptdm", "zqxr6nudge"] {
        assert!(rows_with(&w.c, marker).is_empty(), "{marker} survived purging A's Kai: {:?}", rows_with(&w.c, marker));
    }
    assert!(!rows_with(&w.c, "zqxr6control").is_empty(), "a kept title naming A's unpurged Bob was falsely deleted");
}

/// Round 4 finding 5: a name-only snapshot is scoped to the purge author. Another account's
/// notification from its own member with the same name must survive.
#[test]
fn an_op_purge_of_a_member_leaves_another_accounts_same_named_member_alone() {
    let mut w = world();
    const C: &str = "0192f8c2-0000-7000-8000-0000000000c4";
    const OTHER: &str = "0192f8c2-0000-7000-8000-0000000000d4";
    exec(
        &w.c,
        "INSERT INTO account(id, kind, handle, display_name, is_admin, created_at)
         VALUES (?1,'system','zqxchandle3','zqxchandle3',0,0)",
        [C],
    );
    let note = new_id(NOW as u64, [252; 10]);
    exec(
        &w.c,
        "INSERT INTO notification(id,recipient_account_id,kind,source_op_id,payload,created_at,due_at,delivered_at)
         VALUES (?1,?2,'message',NULL,?3,0,0,0)",
        params![
            note,
            C,
            json!({"t": "message", "kind": "mention", "title": "zqxotherchat from zqxomember", "text": "zqxothertext",
                   "message_id": "0192f8c2-0000-7000-8000-000000000c99",
                   "scope": format!("space:{OTHER}"), "sender": {"name": "zqxomember"}})
            .to_string()
        ],
    );
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(w.member_op.clone()), "test").unwrap();
    let left: String = w.c.query_row("SELECT payload FROM notification WHERE id = ?1", [&note], |r| r.get(0)).unwrap();
    assert!(left.contains("zqxotherchat"), "another account's same-named member notification was deleted: {left}");
}

/// Finding 6: `blobs_of` looked at `blob_hash`/`thumb_blob_hash` only, so purging an op that set an
/// avatar left the file and its row (and every later backup held them).
#[test]
fn an_op_purge_of_a_member_avatar_queues_and_deletes_the_unused_blob() {
    let mut w = world();
    let body = b"zqxavatarbytes";
    let hash = format!("{:x}", Sha256::digest(body));
    let file = w.cfg.blob_dir().join(&hash[..2]).join(&hash[2..4]).join(&hash);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, body).unwrap();
    exec(
        &w.c,
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete) VALUES (?1,?2,'image/png',0,?3,?2,1)",
        params![hash, body.len() as i64, A],
    );
    let avatar = w.push(A, "member.set", &format!("account:{A}"), KAI, json!({"avatar_blob": hash}));
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(avatar.id.clone()), "test").unwrap();
    let rows: i64 = w.c.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0, "the purged avatar's blob row stays");
    assert!(!file.exists(), "the purged avatar's file stays");
}

/// Finding 9 (round 3): the purge CLI used `BEGIN EXCLUSIVE` in WAL mode, which succeeds against
/// an idle server (open connections, no write in flight): the server's own lock file answers it.
#[test]
fn an_idle_running_server_stops_the_purge_before_it_finishes_pending_work() {
    let mut w = world();
    purge::crashes_after(1);
    purge::run(&w.cfg, &mut w.c, &purge::Target::Account(A.into()), "cut short").unwrap_err();
    assert!(purge::pending(&w.c).unwrap(), "an earlier purge left work to finish");
    let toml = w.root.join("chorus.toml");
    fs::write(&toml, format!("[server]\ndata_dir = '{}'\n", w.data().to_string_lossy().replace('\\', "/"))).unwrap();
    // an idle server: it holds the lock and does nothing else, exactly what BEGIN EXCLUSIVE missed
    let lock = chorus_server::server_lock::ServerLock::hold(&w.cfg).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_chorus-server"))
        .arg("--config")
        .arg(&toml)
        .args(["purge", "--account", A, "--yes"])
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!out.status.success(), "the purge ran against a live server: {said}");
    assert!(said.contains("a server is running"), "{said}");
    // and it did not finish the earlier purge's work under the server
    assert!(purge::pending(&w.c).unwrap(), "the CLI finished a purge while a server was up: {said}");
    let left = files_with(&w.data(), "zqxapart");
    assert!(!left.is_empty(), "the earlier purge's files were finished under the server: {left:?}");
    drop(lock);
    // with --online the operator may go on
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_chorus-server"))
        .arg("--config")
        .arg(&toml)
        .args(["purge", "--account", A, "--yes", "--online"])
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{said}");
}

/// Finding 9 (round 3): a mistyped or admin account id answered "it was purged before" whenever an
/// unrelated purge's work was finished first, hiding the real error.
#[test]
fn a_finished_purge_of_another_account_does_not_mask_this_accounts_error() {
    let mut w = world();
    purge::crashes_after(1);
    purge::run(&w.cfg, &mut w.c, &purge::Target::Account(A.into()), "cut short").unwrap_err();
    let toml = w.root.join("chorus.toml");
    fs::write(&toml, format!("[server]\ndata_dir = '{}'\n", w.data().to_string_lossy().replace('\\', "/"))).unwrap();
    let typo = "0192f8c2-0000-7000-8000-0000000000ff";
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_chorus-server"))
        .arg("--config")
        .arg(&toml)
        .args(["purge", "--account", typo, "--yes", "--online"])
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!out.status.success(), "a typo exited 0: {said}");
    assert!(said.contains("no account"), "the typo's own error was masked: {said}");
    assert!(!said.contains("it was purged before"), "{said}");
}

/// Finding 10 (round 3): the free-space check ran only inside `scrub`, after the purge had committed
/// and deleted files. `purge::run` refuses before its transaction now, so nothing changed.
#[test]
fn a_purge_refuses_early_when_the_scrub_would_not_fit() {
    let mut w = world();
    purge::scrub_free_overrides(Some(1));
    let err = purge::run(&w.cfg, &mut w.c, &purge::Target::Message(M.into()), "test").unwrap_err();
    purge::scrub_free_overrides(None);
    assert!(err.to_string().contains("not enough free disk space"), "{err}");
    // the purge did not commit: the op still carries its text and there is no work pending
    let payload: String = w.c.query_row("SELECT payload FROM op WHERE id = ?1", [&w.send_op.id], |r| r.get(0)).unwrap();
    assert!(payload.contains("zqxmone"), "the purge committed before it checked the space: {payload}");
    assert!(!purge::pending(&w.c).unwrap(), "it left work pending");
}

/// Finding 10 (round 3): `PRAGMA temp_store = FILE` was restored in the same batch as the deprecated
/// temp directory, so a previous directory that has gone since skipped the restore and left every
/// later sort (and the test's own connection) on disk.
#[test]
fn a_scrub_restores_temp_store_even_when_the_previous_directory_is_gone() {
    let w = world();
    let before: i64 = w.c.query_row("PRAGMA temp_store", [], |r| r.get(0)).unwrap();
    // the value a connection may carry from a data directory that no longer exists: SQLite only
    // accepts a writable directory, so point it at one and take it away
    let gone = w.root.join("zqxtmp");
    fs::create_dir_all(&gone).unwrap();
    w.c.execute_batch(&format!("PRAGMA temp_store_directory = '{}'", gone.display().to_string().replace('\\', "/")))
        .unwrap();
    fs::remove_dir_all(&gone).unwrap();
    purge::scrub(&w.cfg, &w.c).unwrap();
    let after: i64 = w.c.query_row("PRAGMA temp_store", [], |r| r.get(0)).unwrap();
    assert_eq!(after, before, "the scrub left temp_store = FILE on the connection");
}

/// Astra R6-6 (round 6 finding 6): the final generation comparison and the publication are one
/// step. A purge trying to commit between them cannot: the backup holds a write reservation on the
/// live database from the comparison through the rename, so the snapshot that is published is never
/// one that predates a purge that already committed, and the purge waits instead of slipping in.
#[test]
fn a_purge_cannot_commit_between_the_checks_and_the_publication_of_a_backup() {
    let w = world();
    let live = w.cfg.db_path();
    let attempted = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let seen = attempted.clone();
    let hook_live = live.clone();
    backup::before_publish(Some(Box::new(move |_path: &Path| {
        // exactly the gap: the snapshot is checked and not yet renamed
        let c = Connection::open(&hook_live).unwrap();
        c.busy_timeout(std::time::Duration::from_millis(100)).unwrap();
        let outcome = c
            .execute_batch(
                "BEGIN IMMEDIATE; UPDATE server_meta SET value = '2' WHERE key = 'purge_generation'; COMMIT;",
            )
            .map_err(|error| error.to_string());
        *seen.lock().unwrap() = Some(match outcome {
            Ok(()) => "committed".into(),
            Err(error) => error,
        });
    })));
    let snapshot = backup::create(&w.cfg, None);
    backup::before_publish(None);
    let snapshot = snapshot.expect("the snapshot is taken and published");
    let outcome = attempted.lock().unwrap().clone().unwrap_or_default();
    assert!(outcome.contains("locked") || outcome.contains("busy"), "a purge committed in the gap: {outcome}");
    assert!(snapshot.join("manifest.json").is_file(), "the snapshot was published");
    // the live generation did not move: the attempted purge rolled back entirely
    assert_eq!(backup::generation(&w.c).unwrap(), 0);
}

/// Round 7 finding 4 (Astra R6-7, D-443): a purge used to give up the pool's exclusive claim when a
/// backup held the shared one and forget the copy, with nothing left to retry it. It now waits (a
/// run holds the claim only while it copies) and removes the purged bytes inside the purge itself,
/// while an attachment no purge asks for keeps its pool copy.
#[test]
fn a_purge_waits_for_an_active_backup_before_forgetting_the_pool_copy() {
    let w = world();
    let body: &[u8] = b"zqxmblob the attached bytes";
    let hash = format!("{:x}", Sha256::digest(body));
    let shared_hash = format!("{:x}", Sha256::digest(b"zqxbshared bytes"));
    let pool = w.scratch().join("wait-pool");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(pool.clone());
    // a snapshot holding both attachments, rotated away: only the pool copies are left
    let snapshot = backup::create(&cfg, Some(&pool)).unwrap();
    fs::remove_dir_all(&snapshot).unwrap();
    let pooled = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
    let live_pooled = pool.join("blobs").join(&shared_hash[..2]).join(&shared_hash[2..4]).join(&shared_hash);
    assert!(pooled.is_file() && live_pooled.is_file(), "the fixture has both copies in the pool");

    // a backup is copying into the pool: its shared claim is held across the purge
    let claim = backup::hold_pool_share(&cfg).unwrap();
    let purge_cfg = cfg.clone();
    let db_path = cfg.db_path();
    let worker = std::thread::spawn(move || {
        let mut c = Connection::open(&db_path).unwrap();
        c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        purge::run(&purge_cfg, &mut c, &purge::Target::Message(M.into()), "test")
    });
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert!(pooled.is_file(), "the purge took the pool while a backup still held it");
    drop(claim);
    worker.join().unwrap().unwrap();

    assert!(!pooled.exists(), "the purge forgot the purged copy in the backup pool");
    assert!(live_pooled.is_file(), "a live attachment's pool copy is never removed");
    assert!(files_with(&w.data(), "zqxm").is_empty(), "the purged attachment's live copy is gone too");
    assert!(!files_with(&w.data(), "zqxbshared").is_empty(), "the live attachment itself stays");
}

/// Round 5 rule 2 (was round 4 finding 1): the pool wait is bounded (a run holds the shared claim
/// for all of `create`), so a run still holding it when the wait expires must not cost the purge its
/// only retry. The hash goes to its own durable queue, the first purge pass finishes and deletes its
/// record, and the retry every later pass and every start runs removes the copy once the pool is
/// free - never a future backup.
#[test]
fn a_purge_that_cannot_take_the_pool_keeps_the_copy_in_its_durable_queue() {
    let w = world();
    let body: &[u8] = b"zqxmblob the attached bytes";
    let hash = format!("{:x}", Sha256::digest(body));
    let shared_hash = format!("{:x}", Sha256::digest(b"zqxbshared bytes"));
    let pool = w.scratch().join("pending-pool");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(pool.clone());
    // a snapshot holding both attachments, rotated away: only the pool copies are left
    let snapshot = backup::create(&cfg, Some(&pool)).unwrap();
    fs::remove_dir_all(&snapshot).unwrap();
    let pooled = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
    let live_pooled = pool.join("blobs").join(&shared_hash[..2]).join(&shared_hash[2..4]).join(&shared_hash);
    assert!(pooled.is_file() && live_pooled.is_file(), "the fixture has both copies in the pool");

    // a run holds the pool's shared claim for the whole first purge pass: the bounded wait expires
    let claim = backup::hold_pool_share(&cfg).unwrap();
    let db_path = cfg.db_path();
    let purge_cfg = cfg.clone();
    let mut c = Connection::open(&db_path).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(10)).unwrap();
    purge::run(&purge_cfg, &mut c, &purge::Target::Message(M.into()), "test").unwrap();

    assert!(pooled.is_file(), "the purge took the pool while a run still held it");
    assert_eq!(purge::pool_owed(&c).unwrap(), vec![hash.clone()], "the purge forgot the copy it could not remove");
    assert!(!purge::pending(&c).unwrap(), "the pool copy is owed by its own queue, not by a purge record");
    assert!(files_with(&w.data(), "zqxmblob").is_empty(), "the live copy is still gone");

    // the retry every later purge pass and every start runs (here: the start's own call)
    drop(claim);
    purge::finish_if_pending(&cfg, &c);
    assert!(!pooled.exists(), "the retry never removed the purged copy");
    assert_pool_debt_after_cleanup(&c, &[&hash]);
    assert!(live_pooled.is_file(), "a live attachment's pool copy is never removed");
    assert!(!files_with(&w.data(), "zqxbshared").is_empty(), "a live attachment itself stays");
}

/// Round 4 finding 1, round 5 rule 2: the retry never removes a copy a snapshot a restore accepted
/// still names. The hash is settled without an unlink - the bytes are not purged content any more -
/// and the snapshot still restores; the pool file stays until that snapshot rotates out.
#[test]
fn the_pool_retry_never_removes_a_copy_a_verified_snapshot_names() {
    let w = world();
    let body: &[u8] = b"zqxmblob the attached bytes";
    let hash = format!("{:x}", Sha256::digest(body));
    let pool = w.scratch().join("named-pool");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(pool.clone());
    // a published, restore-checked snapshot holding the attachment: it stays
    let snapshot = backup::create(&cfg, Some(&pool)).unwrap();
    assert!(backup::snapshots(&pool).unwrap().contains(&snapshot), "the fixture's snapshot is verified");
    let pooled = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
    assert!(pooled.is_file(), "the fixture has the attachment in the backup pool");

    // the same bounded wait as above: the copy is left in the queue while the pool is busy
    let claim = backup::hold_pool_share(&cfg).unwrap();
    let db_path = cfg.db_path();
    let purge_cfg = cfg.clone();
    let mut c = Connection::open(&db_path).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(10)).unwrap();
    purge::run(&purge_cfg, &mut c, &purge::Target::Message(M.into()), "test").unwrap();
    assert!(pooled.is_file(), "a run holding the pool still owns the copy");
    assert_eq!(
        purge::pool_owed(&c).unwrap().as_slice(),
        std::slice::from_ref(&hash),
        "a busy pool cannot prove sibling cleanup"
    );

    drop(claim);
    purge::finish_if_pending(&cfg, &c);
    assert!(pooled.is_file(), "the retry removed a copy a verified snapshot still names");
    assert_pool_debt_after_cleanup(&c, &[&hash]);
    // the snapshot is still one a restore takes, with the attachment's bytes
    let work = w.scratch().join("named-work");
    fs::create_dir(&work).unwrap();
    backup::check_restorable(&snapshot, &work).unwrap();
}

#[cfg(windows)]
fn lock_dir_until_drop(path: &Path) -> Option<impl Drop> {
    use windows_permissions::constants::{SeObjectType, SecurityInformation};
    use windows_permissions::wrappers::SetNamedSecurityInfo;
    use windows_permissions::{LocalBox, SecurityDescriptor};
    use winsafe::{HACCESSTOKEN, TokenInfo, co};

    struct RestoreAcl(PathBuf, PathBuf, String);
    impl Drop for RestoreAcl {
        fn drop(&mut self) {
            let dir_sddl = format!("D:P(A;OICI;FA;;;{})", self.2);
            let dir_acl = dir_sddl.parse::<LocalBox<SecurityDescriptor>>().unwrap();
            let _ = SetNamedSecurityInfo(
                self.0.as_os_str(),
                SeObjectType::SE_FILE_OBJECT,
                SecurityInformation::Dacl | SecurityInformation::ProtectedDacl,
                None,
                None,
                dir_acl.dacl(),
                None,
            );
            let file_sddl = format!("D:P(A;;FA;;;{})", self.2);
            let file_acl = file_sddl.parse::<LocalBox<SecurityDescriptor>>().unwrap();
            let _ = SetNamedSecurityInfo(
                self.1.as_os_str(),
                SeObjectType::SE_FILE_OBJECT,
                SecurityInformation::Dacl | SecurityInformation::ProtectedDacl,
                None,
                None,
                file_acl.dacl(),
                None,
            );
        }
    }

    let token = HACCESSTOKEN::GetCurrentThreadEffectiveToken();
    let TokenInfo::User(user) = token.GetTokenInformation(co::TOKEN_INFORMATION_CLASS::User).unwrap() else {
        panic!("expected User token info");
    };
    let sid = winsafe::ConvertSidToStringSid(user.User.Sid().unwrap()).unwrap();
    // An empty protected DACL (`D:P`) denies all data/attribute reads while keeping the owner's
    // implicit WRITE_DAC right so `RestoreAcl::drop` can reliably restore access. Lock both the
    // root directory (parent listing) and `.chorus-backups` (direct attribute read with Windows'
    // default SeChangeNotifyPrivilege bypass).
    let marker = path.join(".chorus-backups");
    let empty_dacl = "D:P".parse::<LocalBox<SecurityDescriptor>>().unwrap();
    for target in [&marker, path] {
        SetNamedSecurityInfo(
            target.as_os_str(),
            SeObjectType::SE_FILE_OBJECT,
            SecurityInformation::Dacl | SecurityInformation::ProtectedDacl,
            None,
            None,
            empty_dacl.dacl(),
            None,
        )
        .unwrap();
    }
    Some(RestoreAcl(path.to_path_buf(), marker, sid))
}

#[cfg(unix)]
fn lock_dir_until_drop(path: &Path) -> Option<impl Drop> {
    use std::os::unix::fs::PermissionsExt;

    struct RestoreMode(PathBuf);
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
        }
    }

    fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    Some(RestoreMode(path.to_path_buf()))
}

/// Round 9/10 finding 6: a transient error inspecting `.chorus-backups` under the configured backup
/// directory (for example `PermissionDenied` or an unreadable mount) must fail closed and leave
/// `purge_pool_owed` queued instead of assuming there is no backup pool and clearing the owed work.
#[test]
fn a_transient_backup_root_error_does_not_clear_purge_pool_owed() {
    let w = world();
    let body: &[u8] = b"zqxmblob the attached bytes";
    let hash = format!("{:x}", Sha256::digest(body));
    let pool = w.scratch().join("transient-root-pool");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(pool.clone());
    let snapshot = backup::create(&cfg, Some(&pool)).unwrap();
    fs::remove_dir_all(&snapshot).unwrap();
    let pooled = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
    assert!(pooled.is_file());

    let claim = backup::hold_pool_share(&cfg).unwrap();
    let mut c = Connection::open(cfg.db_path()).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(10)).unwrap();
    purge::run(&cfg, &mut c, &purge::Target::Message(M.into()), "test").unwrap();
    drop(claim);
    assert_eq!(purge::pool_owed(&c).unwrap(), vec![hash.clone()]);

    let guard = lock_dir_until_drop(&pool);
    assert_eq!(
        pool.join(".chorus-backups").symlink_metadata().unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied,
        "fixture must make .chorus-backups stat return PermissionDenied"
    );
    purge::finish_if_pending(&cfg, &c);
    assert_eq!(
        purge::pool_owed(&c).unwrap(),
        vec![hash.clone()],
        "a transient backup root error must not clear purge_pool_owed"
    );

    drop(guard);
    assert!(pooled.is_file(), "the purged pool blob is still on disk while root was inaccessible");
    purge::finish_if_pending(&cfg, &c);
    assert!(!pooled.exists(), "once the backup root is readable again, finish_if_pending removes the copy");
    assert_pool_debt_after_cleanup(&c, &[&hash]);
}

/// Round 5 rule 2 (finding 2): owed pool work is one append-only durable queue, not part of a purge
/// record a later purge replaces. Two purges of different targets while a run holds the pool each
/// owe a copy; the second must not overwrite the first's retry, and one start then removes both.
#[test]
fn two_busy_purges_keep_both_pool_retries() {
    let mut w = world();
    let first_body: &[u8] = b"zqxmblob the attached bytes";
    let first = format!("{:x}", Sha256::digest(first_body));
    // a second message with its own attachment, the second purge's target
    let second_body: &[u8] = b"zqxmtwo attachment bytes";
    let second = format!("{:x}", Sha256::digest(second_body));
    let file = w.cfg.blob_dir().join(&second[..2]).join(&second[2..4]).join(&second);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, second_body).unwrap();
    exec(
        &w.c,
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete) VALUES (?1,?2,'image/png',0,?3,?2,1)",
        params![second, second_body.len() as i64, A],
    );
    let (file2, m2) = ("0192f8c2-0000-7000-8000-000000000402", "0192f8c2-0000-7000-8000-000000000304");
    let scope = format!("space:{SHARED}");
    w.push(
        A,
        "attachment.create",
        &scope,
        file2,
        json!({"blob_hash": second.clone(), "filename": "zqxm2.png", "mime": "image/png", "size": second_body.len()}),
    );
    w.push(
        A,
        "message.send",
        &scope,
        m2,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxmsecond", "entities": [], "attachments": [file2]}),
    );

    let pool = w.scratch().join("two-purges-pool");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(pool.clone());
    // a snapshot holding both attachments, rotated away: only the two pool copies are left
    let snapshot = backup::create(&cfg, Some(&pool)).unwrap();
    fs::remove_dir_all(&snapshot).unwrap();
    let pooled = |hash: &str| pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(hash);
    assert!(pooled(&first).is_file() && pooled(&second).is_file(), "the fixture has both copies in the pool");

    // one run holds the pool's shared claim across two purges of different targets
    let claim = backup::hold_pool_share(&cfg).unwrap();
    let db_path = cfg.db_path();
    let mut c = Connection::open(&db_path).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(10)).unwrap();
    purge::run(&cfg, &mut c, &purge::Target::Message(M.into()), "first").unwrap();
    purge::run(&cfg, &mut c, &purge::Target::Message(m2.into()), "second").unwrap();
    let mut queued = purge::pool_owed(&c).unwrap();
    queued.sort();
    let mut both = vec![first.clone(), second.clone()];
    both.sort();
    assert_eq!(queued, both, "the second purge lost the first one's retry");

    // one retry (what every start runs) removes both copies once the pool is free
    drop(claim);
    purge::finish_if_pending(&cfg, &c);
    assert!(!pooled(&first).exists(), "the first purge's pool copy was never removed");
    assert!(!pooled(&second).exists(), "the second purge's pool copy was never removed");
    assert_pool_debt_after_cleanup(&c, &[&first, &second]);
}

/// Astra R6-7 (D-443): the backup pool is a second copy of the bytes a purge erases. A pool entry
/// no complete snapshot names leaves with the purge, as the live file does; one a complete snapshot
/// names stays with that snapshot until it rotates out.
#[test]
fn a_purge_removes_the_attachment_from_the_backup_pool() {
    let mut w = world();
    let body: &[u8] = b"zqxmblob the attached bytes";
    let hash = format!("{:x}", Sha256::digest(body));
    let pool = w.scratch().join("purge-pool");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(pool.clone());
    // a snapshot holding the attachment, then rotated away: only the pool copy is left
    let snapshot = backup::create(&cfg, Some(&pool)).unwrap();
    fs::remove_dir_all(&snapshot).unwrap();
    let pooled = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
    assert!(pooled.is_file(), "the fixture has the attachment in the backup pool");

    purge::run(&cfg, &mut w.c, &purge::Target::Message(M.into()), "test").unwrap();
    assert!(!pooled.exists(), "the purged attachment stayed in the backup pool");
    assert!(files_with(&w.data(), "zqxmblob").is_empty(), "and the live copy is gone too");
}

/// Round 5 rule 1 (D-466): protecting a snapshot's bytes and judging whether a snapshot counts are
/// different questions. A snapshot an older build published carries no marker yet; a purge before
/// the first rotation must not take the attachment its manifest names out of the shared pool, or
/// the upgrade path destroys a good old backup. The pool's keep set comes from every complete
/// snapshot directory on disk, marked or not.
#[test]
fn a_legacy_snapshot_survives_a_purge_before_its_first_marker_rotation() {
    let mut w = world();
    let body: &[u8] = b"zqxmblob the attached bytes";
    let hash = format!("{:x}", Sha256::digest(body));
    let pool = w.scratch().join("legacy-pool");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(pool.clone());
    let snapshot = backup::create(&cfg, Some(&pool)).unwrap();
    // what an older build left: a complete, published snapshot with no marker
    fs::remove_file(snapshot.join("verified.json")).unwrap();
    let pooled = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
    assert!(pooled.is_file(), "the fixture has the attachment in the backup pool");

    purge::run(&cfg, &mut w.c, &purge::Target::Message(M.into()), "test").unwrap();

    assert!(pooled.is_file(), "the purge took a legacy snapshot's only copy of the attachment");
    assert!(files_with(&w.data(), "zqxmblob").is_empty(), "and the live copy is gone");
    // the legacy copy still restores, so the pool entry was protecting a real backup
    let work = w.scratch().join("legacy-work");
    fs::create_dir(&work).unwrap();
    backup::check_restorable(&snapshot, &work).unwrap();
    assert!(backup::snapshots(&pool).unwrap().contains(&snapshot), "the restored legacy copy now counts");
}

/// Finding 11 (round 3): `create` used to copy every blob of a stale copy into the shared pool
/// before noticing the purge, and nothing ever cleaned an unreferenced pool file up. The overlap is
/// checked right after `VACUUM INTO` now, so no blob of a purged copy is copied at all.
#[test]
fn a_backup_that_straddles_a_purge_copies_no_blob_of_it() {
    let w = world();
    let body: &[u8] = b"zqxmblob the attached bytes";
    let hash = format!("{:x}", Sha256::digest(body));
    let pool = w.scratch().join("straddle-pool");
    let hook_hash = hash.clone();
    // the purge, as it looks to a backup: the blob row goes and the generation moves, at exactly the
    // moment the database copy has been taken and no blob has been copied yet
    backup::after_db_copy(Some(Box::new(move |live: &Path| {
        let c = Connection::open(live).unwrap();
        c.execute("DELETE FROM blob WHERE hash = ?1", [&hook_hash]).unwrap();
        db::set_meta(&c, "purge_generation", "1").unwrap();
    })));
    let snapshot = backup::create(&w.cfg, Some(&pool)).unwrap();
    backup::after_db_copy(None);
    assert!(snapshot.is_dir(), "a fresh copy is published");
    let leaked = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
    assert!(!leaked.exists(), "the stale copy's blob was left in the shared pool: {}", leaked.display());
}

/// Round 9/10 finding 7a: a purge that commits *while* a backup copies blobs into the shared pool
/// causes `create_with` to discard the stale attempt and retry; `create_with` must drop its shared
/// claim and reclaim unreferenced pool files after discarding so the retried backup never leaves the
/// purged blob sitting in the pool.
#[test]
fn a_purge_during_blob_copy_does_not_leave_purged_bytes_in_a_backup_to_pool() {
    let w = world();
    let body: &[u8] = b"zqxmblob the attached bytes";
    let hash = format!("{:x}", Sha256::digest(body));
    let pool = w.scratch().join("during-blob-pool");
    let hook_hash = hash.clone();
    let once = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    backup::after_blob_copy(Some(Box::new(move |live: &Path| {
        if once.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let c = Connection::open(live).unwrap();
        c.execute("DELETE FROM blob WHERE hash = ?1", [&hook_hash]).unwrap();
        db::set_meta(&c, "purge_generation", "1").unwrap();
    })));
    let snapshot = backup::create(&w.cfg, Some(&pool)).unwrap();
    backup::after_blob_copy(None);
    assert!(snapshot.is_dir(), "the retried backup is published");
    let leaked = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
    assert!(!leaked.exists(), "a discarded attempt's purged blob was left in the shared pool: {}", leaked.display());
    assert!(files_with(&pool, "zqxmblob").is_empty(), "no purged blob bytes remain in the backup pool");
}

/// Astra D7 final H4 (a): failing `--to` backup mid-copy after copying an earlier attachment
/// must reclaim unreferenced pool files it published before returning the error, so purging that
/// attachment later never leaves stranded plaintext in the alternate pool.
#[test]
fn an_alternate_destination_backup_that_fails_mid_copy_reclaims_copied_blobs() {
    let mut w = world();
    let hash1 = format!("{:x}", Sha256::digest(b"zqxmblob the attached bytes"));
    let mut n = 0u64;
    let (hash2, file2) = loop {
        n += 1;
        let body = format!("second-attachment-{n}");
        let h = format!("{:x}", Sha256::digest(body.as_bytes()));
        if h > hash1 {
            let p = w.cfg.blob_dir().join(&h[..2]).join(&h[2..4]).join(&h);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, body.as_bytes()).unwrap();
            exec(
                &w.c,
                "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete) VALUES (?1,?2,'text/plain',0,?3,?2,1)",
                params![h, body.len() as i64, A],
            );
            break (h, p);
        }
    };
    assert!(hash1 < hash2);
    // Make the second attachment unreadable/missing so the first reaches the alternate pool first.
    fs::remove_file(&file2).unwrap();

    let alt_pool = w.scratch().join("failed-alt-pool");
    let err = backup::create(&w.cfg, Some(&alt_pool)).unwrap_err();
    assert!(!err.to_string().is_empty());

    // Delete the second broken row so live purge of M can run, then purge M against default root.
    exec(&w.c, "DELETE FROM blob WHERE hash = ?1", [&hash2]);
    purge::run(&w.cfg, &mut w.c, &purge::Target::Message(M.into()), "test").unwrap();

    let leaked = alt_pool.join("blobs").join(&hash1[..2]).join(&hash1[2..4]).join(&hash1);
    assert!(!leaked.exists(), "failed alternate-destination backup left unreferenced blob: {}", leaked.display());
    assert!(files_with(&alt_pool, "zqxmblob").is_empty(), "no purged bytes may remain in the alternate pool");
}

/// Astra D7 final H4 (b), extending `a_purge_during_blob_copy_does_not_leave_purged_bytes_in_a_backup_to_pool`:
/// when another shared writer holds the alternate root across retry and cleanup, it must pick up
/// the pending-reclaim flag when its shared claim releases so purged bytes do not stay stranded.
#[test]
fn a_contended_alternate_destination_reclaims_when_last_writer_leaves() {
    let w = world();
    let body: &[u8] = b"zqxmblob the attached bytes";
    let hash = format!("{:x}", Sha256::digest(body));
    let pool = w.scratch().join("contended-during-blob-pool");
    let hook_hash = hash.clone();
    let hook_pool = pool.clone();
    let hook_cfg = w.cfg.clone();
    let once = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let held_share: std::sync::Arc<std::sync::Mutex<Option<backup::PoolShare>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let held_clone = held_share.clone();

    backup::after_blob_copy(Some(Box::new(move |live: &Path| {
        if once.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let mut contender_cfg = hook_cfg.clone();
        contender_cfg.backup.dir = Some(hook_pool.clone());
        *held_clone.lock().unwrap() = Some(backup::hold_pool_share(&contender_cfg).unwrap().reclaim_on_release());
        let c = Connection::open(live).unwrap();
        c.execute("DELETE FROM blob WHERE hash = ?1", [&hook_hash]).unwrap();
        db::set_meta(&c, "purge_generation", "1").unwrap();
    })));
    let snapshot = backup::create(&w.cfg, Some(&pool)).unwrap();
    backup::after_blob_copy(None);
    assert!(snapshot.is_dir(), "the retried backup is published");

    // Once the contending shared writer releases its claim, pending reclaim runs cleanly.
    drop(held_share.lock().unwrap().take());

    let leaked = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
    assert!(
        !leaked.exists(),
        "contended alternate-destination retry left purged blob after last writer exited: {}",
        leaked.display()
    );
    assert!(files_with(&pool, "zqxmblob").is_empty(), "no purged blob bytes remain in the alternate pool");
}

/// Round 9/10 finding 7b: purging a hash from the backup pool must also remove any `{hash}.part-*`
/// and `{hash}.bad-*` sibling files in the same shard directory so quarantined or partial copies of
/// purged attachments do not survive a purge.
#[test]
fn a_purge_removes_bad_and_part_pool_siblings_of_the_purged_hash() {
    let mut w = world();
    let body: &[u8] = b"zqxmblob the attached bytes";
    let hash = format!("{:x}", Sha256::digest(body));
    let pool = w.scratch().join("purge-siblings-pool");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(pool.clone());
    let snapshot = backup::create(&cfg, Some(&pool)).unwrap();
    fs::remove_dir_all(&snapshot).unwrap();
    let pooled = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
    let part = pooled.with_extension("part-deadbeef");
    let bad = pooled.with_extension("bad-cafebabe");
    fs::write(&part, b"zqxmblob partial bytes").unwrap();
    fs::write(&bad, b"zqxmblob corrupt bytes").unwrap();
    assert!(pooled.is_file() && part.is_file() && bad.is_file());

    purge::run(&cfg, &mut w.c, &purge::Target::Message(M.into()), "test").unwrap();
    assert!(!pooled.exists(), "canonical pool file must be removed");
    assert!(!part.exists(), ".part-* sibling of purged hash must be removed");
    assert!(!bad.exists(), ".bad-* sibling of purged hash must be removed");
    assert!(files_with(&pool, "zqxmblob").is_empty(), "purged bytes stayed in pool siblings");
}

// ─── finding 7: no snapshot of what a purge is asked to erase ────────────────────────────────
#[test]
fn the_purge_cli_never_snapshots_what_it_is_asked_to_erase() {
    let w = world();
    let len = db::MIGRATIONS.len();
    db::set_meta(&w.c, "schema_version", &(len - 1).to_string()).unwrap();
    let toml = w.root.join("chorus.toml");
    fs::write(&toml, format!("[server]\ndata_dir = '{}'\n", w.data().to_string_lossy().replace('\\', "/"))).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_chorus-server"))
        .arg("--config")
        .arg(&toml)
        .args(["purge", "--message", M, "--yes"])
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let left = files_with(&w.cfg.backup_dir(), "zqxm");
    assert!(left.is_empty(), "the purge made a snapshot holding its own target: {left:?}\n{said}");
    assert!(!out.status.success() && said.contains("migrating first"), "{said}");
    let c = Connection::open(w.cfg.db_path()).unwrap();
    let payload: String = c.query_row("SELECT payload FROM op WHERE id = ?1", [&w.send_op.id], |r| r.get(0)).unwrap();
    assert!(payload.contains("zqxmone"), "refused, so nothing was purged");
}

// ─── finding 10: the matrix, every registered store × every purge kind ───────────────────────

/// Before a purge: every registered store the purge erases holds something of its target in
/// this world, so the matrix below proves each rule, not just an empty table.
fn assert_seeded(w: &World, kind: Kind) {
    let t = target(kind, w);
    let account = match kind {
        Kind::Account => Some(A),
        _ => None,
    };
    let ids = purge::ops_for(&w.c, &t).unwrap();
    // A content table must hold the target's content, not merely change a row: a table with no
    // rule for this kind cannot pass by accident (round 2, H1). A hash column is a digest of bytes
    // whose markers the file scan checks, so it is not text to look for. Checked before the probe
    // erases anything.
    let mut missing = Vec::new();
    for table in data_locations::TABLES.iter().filter(|t| data_locations::applies(t, kind.target_kind())) {
        let unreached = table.unreached.iter().any(|(k, _)| *k == kind.target_kind()) || kind.not_reached(table.name);
        let text: Vec<&&str> = table.content.iter().filter(|c| **c != "hash").collect();
        if !unreached && !text.is_empty() {
            let held = text.iter().any(|col| {
                kind.seeded().iter().any(|marker| {
                    w.c.query_row(
                        &format!(
                            "SELECT EXISTS (SELECT 1 FROM \"{}\" WHERE instr(CAST(\"{col}\" AS BLOB), CAST(?1 AS BLOB)) > 0)",
                            table.name
                        ),
                        [marker],
                        |r| r.get::<_, bool>(0),
                    )
                    .unwrap_or(false)
                })
            });
            if !held {
                missing.push(format!("table {} (no seeded content of the target)", table.name));
            }
        }
    }
    w.c.execute_batch("SAVEPOINT probe").unwrap();
    data_locations::select(&w.c, &ids, account).unwrap();
    for table in data_locations::TABLES.iter().filter(|t| data_locations::applies(t, kind.target_kind())) {
        if kind.not_reached(table.name) {
            continue;
        }
        // in the purge's order (sessions before devices…), all undone below
        let n = data_locations::erase_table(&w.c, table, kind.target_kind(), account, "{}").unwrap();
        if n == 0 {
            missing.push(format!("table {}", table.name));
        }
    }
    w.c.execute_batch("ROLLBACK TO probe; RELEASE probe").unwrap();
    for loc in data_locations::FILES {
        let Some(at) = loc.path.map(|f| f(&w.cfg)) else { continue };
        let erased = match loc.erase {
            FileErase::Scrub | FileErase::Bundles | FileErase::CliExports | FileErase::Scratch => true,
            // neither op target names a file
            FileErase::Elsewhere(_) => !matches!(kind, Kind::Post | Kind::Member),
            _ => false,
        };
        if !erased {
            continue;
        }
        let dir = if at.is_dir() { at.clone() } else { at.parent().unwrap().to_path_buf() };
        let held = kind.gone().iter().any(|m| files_with(&dir, m).iter().any(|p| loc.covers(&w.cfg, p)));
        if !held {
            missing.push(format!("files: {}", loc.name));
        }
    }
    let projections: &[(&str, &str)] = match kind {
        Kind::Post => &[("post", "zqxopost"), ("post_fts", "zqxopost")],
        Kind::Member => &[("member", "zqxomember")],
        Kind::Message => &[
            ("message", "zqxmtwo"),
            ("message_fts", "zqxmtwo"),
            ("message_revision", "zqxmone"),
            ("attachment", "zqxmfile"),
        ],
        Kind::Account => &[("member", "zqxamember"), ("message", "zqxaprivate"), ("post", "zqxopost")],
    };
    for (name, marker) in projections {
        if !rows_with(&w.c, marker).iter().any(|r| r.starts_with(&format!("{name}."))) {
            missing.push(format!("projection {name}"));
        }
    }
    assert!(missing.is_empty(), "{kind:?}: the world seeds nothing of the target in: {missing:?}");
}

#[test]
fn every_store_is_clean_after_every_purge_kind() {
    for kind in [Kind::Post, Kind::Member, Kind::Message, Kind::Account] {
        let mut w = world();
        assert_seeded(&w, kind);
        let t = target(kind, &w);
        let done = purge::run(&w.cfg, &mut w.c, &t, "matrix").unwrap();
        assert!(!done.is_empty());

        // live database, its free pages and WAL, every file the server keeps, the next backup
        for marker in kind.gone() {
            let rows = rows_with(&w.c, marker);
            assert!(rows.is_empty(), "{kind:?}: {marker} still in {rows:?}");
            let files = files_with(&w.data(), marker);
            assert!(files.is_empty(), "{kind:?}: {marker} still in {files:?}");
        }
        let snapshot = backup::create(&w.cfg, Some(&w.scratch().join(format!("b-{kind:?}")))).unwrap();
        for marker in kind.gone() {
            let files = files_with(snapshot.parent().unwrap(), marker);
            assert!(files.is_empty(), "{kind:?}: the next backup holds {marker}: {files:?}");
        }
        // a purged op is recognised as purged, whatever else its tombstone keeps (round 2: the
        // tombstone gained structural fields, and an exact payload comparison stopped seeing it)
        assert!(purge::ops_for(&w.c, &t).unwrap().is_empty(), "{kind:?}: a purged op is still selected");
        // and only the target went
        for marker in kind.kept() {
            assert!(!rows_with(&w.c, marker).is_empty(), "{kind:?}: {marker} should have stayed");
        }
        // the search index is searched, not just scanned: a VACUUM must not leave a findable row
        // behind (round 2 nit)
        let search = match kind {
            Kind::Post => Some(("post_fts", "zqxopost")),
            Kind::Message => Some(("message_fts", "zqxmtwo")),
            Kind::Account => Some(("message_fts", "zqxaprivate")),
            Kind::Member => None,
        };
        if let Some((fts, term)) = search {
            let found: i64 =
                w.c.query_row(&format!("SELECT count(*) FROM {fts} WHERE {fts} MATCH ?1"), [term], |r| r.get(0))
                    .unwrap();
            assert_eq!(found, 0, "{kind:?}: search still finds {term}");
        }

        // the target can't come back: a device retrying its op gets a duplicate ack, and the
        // account's old bundle can't be imported over the tombstones
        match kind {
            Kind::Post | Kind::Member | Kind::Message => {
                let o = match kind {
                    Kind::Post => w.post.clone(),
                    Kind::Member => w.member.clone(),
                    _ => w.send_op.clone(),
                };
                let at = NOW + 1_000_000;
                let _ = ingest::accept(&w.c, &session(A, at), o.clone(), at, false).unwrap();
                let payload: String =
                    w.c.query_row("SELECT payload FROM op WHERE id = ?1", [&o.id], |r| r.get(0)).unwrap();
                assert!(
                    payload.contains("\"purged\":true") && !payload.contains(kind.gone()[0]),
                    "{kind:?}: a retried op brought its content back: {payload}"
                );
                for marker in kind.gone() {
                    assert!(rows_with(&w.c, marker).is_empty(), "{kind:?}: the retry restored {marker}");
                }
            }
            Kind::Account => {
                let opts = import::Options { handle: Some("zqxbagain".into()), check_only: false };
                let refused = import::import_account(&w.cfg, &mut w.c, &w.a_bundle_copy, &opts, NOW).unwrap_err();
                assert!(refused.to_string().contains("already on this server"), "{refused}");
                assert!(rows_with(&w.c, "zqxaprivate").is_empty());
            }
        }
    }
}

// ─── finding 2 (round 3): a purged parent never opens its thread ─────────────────────────────

/// A third account, so a test can hold a rule the space's owner and the author never meet.
const C: &str = "0192f8c2-0000-7000-8000-0000000000c3";

fn account_row(w: &World, id: &str, handle: &str) {
    exec(
        &w.c,
        "INSERT INTO account(id, kind, handle, display_name, is_admin, created_at) VALUES (?1,'system',?2,?2,0,0)",
        params![id, handle],
    );
    ingest::grant(&w.c, id, &format!("account:{id}")).unwrap();
    ingest::grant(&w.c, id, &format!("space:{SHARED}")).unwrap();
}

/// Finding 2: a thread's permissions are its parent message's channel's. Erasing the parent used to
/// fall back to the thread's own id, which has no deny rule, so B gained view on `#secret`'s thread.
#[test]
fn a_thread_in_a_restricted_channel_stays_denied_after_its_parent_is_purged() {
    let mut w = world();
    account_row(&w, C, "zqxchandle");
    let shared = format!("space:{SHARED}");
    let secret = "0192f8c2-0000-7000-8000-000000000801";
    let thread = "0192f8c2-0000-7000-8000-000000000802";
    let in_thread = "0192f8c2-0000-7000-8000-000000000803";
    let parent = "0192f8c2-0000-7000-8000-000000000804";
    w.push(B, "channel.create", &shared, secret, json!({"space_id": SHARED, "kind": "text", "name": "zqxcsecret"}));
    // every rule comes from an op, so the purge's rebuild restores it (a directly inserted row would
    // simply vanish in the rebuild and the test would prove nothing)
    w.push(
        B,
        "channel.set_permission",
        &shared,
        secret,
        json!({"target_type": "account", "target_id": C, "deny": ["view"]}),
    );
    w.push(B, "space.join", &shared, SHARED, json!({"account_id": C}));
    w.push(
        A,
        "message.send",
        &shared,
        parent,
        json!({"channel_id": secret, "authors": [KAI], "text": "zqxcparent", "entities": []}),
    );
    w.push(
        A,
        "channel.create",
        &shared,
        thread,
        json!({"space_id": SHARED, "kind": "thread", "name": "zqxcsecretthread", "parent_message_id": parent}),
    );
    w.push(
        A,
        "message.send",
        &shared,
        in_thread,
        json!({"channel_id": thread, "authors": [KAI], "text": "zqxcinthead", "entities": []}),
    );
    assert!(!chorus_server::perms::can(&w.c, C, thread, "view").unwrap(), "the deny hides the thread before");
    assert!(messages::one(&w.c, &api_data::Principal::owner(C), in_thread).unwrap().is_none());

    purge::run(&w.cfg, &mut w.c, &purge::Target::Message(parent.into()), "test").unwrap();

    assert!(
        !chorus_server::perms::can(&w.c, C, thread, "view").unwrap(),
        "erasing the parent fell back to the thread's own id and opened the restricted channel"
    );
    let seen = messages::one(&w.c, &api_data::Principal::owner(C), in_thread).unwrap();
    assert!(seen.is_none(), "erasing the parent served the thread to a denied account: {seen:?}");
    // and the other side is unchanged: the author still reads its thread
    assert!(messages::one(&w.c, &api_data::Principal::owner(A), in_thread).unwrap().is_some());

    // Finding 4 (round 4): the purged parent keeps its channel in the tombstone, so another member
    // cannot push `message.edit` on it in a channel it is denied `view`/`manage` in.
    let spoof =
        op(210, "message.edit", &shared, parent, json!({"message_id": parent, "text": "zqxspoof", "entities": []}));
    let at = NOW + 9_000_000;
    let (ack, _) = ingest::accept(&w.c, &session(C, at), spoof, at, false).unwrap();
    assert!(ack.error.is_some(), "another member edited a purged message in a restricted channel: {:?}", ack.error);
}

/// Finding 2: a public message sent before an account joined hides its thread without `history`.
/// Judging a purged parent by its tombstone's mode alone (and not its receive time) opened it.
#[test]
fn a_history_gated_thread_stays_hidden_after_its_parent_is_purged() {
    let mut w = world();
    account_row(&w, C, "zqxchandle2");
    let shared = format!("space:{SHARED}");
    // `history` is implied for every role (D-133); this account's is denied, so the join floor is
    // what decides - exactly the account the rule is for
    w.push(
        B,
        "space.set_permission",
        &shared,
        SHARED,
        json!({"target_type": "account", "target_id": C, "deny": ["history"]}),
    );
    let thread = "0192f8c2-0000-7000-8000-000000000811";
    let in_thread = "0192f8c2-0000-7000-8000-000000000812";
    let parent = "0192f8c2-0000-7000-8000-000000000813";
    let parent_op = w.push(
        A,
        "message.send",
        &shared,
        parent,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxchistparent", "entities": [],
               "visibility": {"mode": "all"}}),
    );
    // C joins after the parent was received (the op's receive time is the floor); the thread and its
    // reply come after, so only the parent's age can hide them
    w.push(B, "space.join", &shared, SHARED, json!({"account_id": C}));
    w.push(
        A,
        "channel.create",
        &shared,
        thread,
        json!({"space_id": SHARED, "kind": "thread", "name": "zqxchistthread", "parent_message_id": parent}),
    );
    let inside = w.push(
        A,
        "message.send",
        &shared,
        in_thread,
        json!({"channel_id": thread, "authors": [KAI], "text": "zqxchistreply", "entities": []}),
    );
    let hidden = |w: &World| {
        assert!(messages::one(&w.c, &api_data::Principal::owner(C), in_thread).unwrap().is_none(), "REST");
        assert!(!chorus_server::visibility::op_visible_to(&w.c, C, &inside).unwrap(), "sync");
        let listed = messages::channels(&w.c, &api_data::Principal::owner(C), SHARED).unwrap().unwrap();
        assert!(
            !listed["items"].as_array().unwrap().iter().any(|c| c["id"] == json!(thread)),
            "the channel list names the thread: {listed}"
        );
    };
    hidden(&w);

    purge::run(&w.cfg, &mut w.c, &purge::Target::Message(parent.into()), "test").unwrap();

    hidden(&w);
    // Finding 3 (round 4): the purged parent's own tombstone must not leak through catch-up just
    // because its `message` row is gone: the history rule reads the tombstone's receive time.
    let purged_parent = chorus_server::oplog::by_id(&w.c, &parent_op.id).unwrap().unwrap();
    assert!(
        !chorus_server::visibility::op_visible_to(&w.c, C, &purged_parent).unwrap(),
        "a pre-join tombstone leaked in sync: {purged_parent:?}"
    );
    // the author, who wrote it, still reads it
    assert!(messages::one(&w.c, &api_data::Principal::owner(A), in_thread).unwrap().is_some());
}

/// Finding 2: a forwarded aside (`message.forward`, `visibility.mode = aside`) is an aside too.
/// The aside check used to name `message.send` alone, so erasing a forward made its thread public.
#[test]
fn a_thread_under_a_purged_forwarded_aside_stays_hidden() {
    let mut w = world();
    let shared = format!("space:{SHARED}");
    let aside = "0192f8c2-0000-7000-8000-000000000821";
    let thread = "0192f8c2-0000-7000-8000-000000000822";
    let in_thread = "0192f8c2-0000-7000-8000-000000000823";
    let forward = w.push(
        A,
        "message.forward",
        &shared,
        aside,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxcfwd", "entities": [],
               "forward_of_id": M, "visibility": {"mode": "aside"}}),
    );
    w.push(
        A,
        "channel.create",
        &shared,
        thread,
        json!({"space_id": SHARED, "kind": "thread", "name": "zqxcfwdthread", "parent_message_id": aside}),
    );
    let inside = w.push(
        A,
        "message.send",
        &shared,
        in_thread,
        json!({"channel_id": thread, "authors": [KAI], "text": "zqxcinthead", "entities": []}),
    );
    assert!(messages::one(&w.c, &api_data::Principal::owner(B), in_thread).unwrap().is_none(), "hidden before");
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(forward.id.clone()), "test").unwrap();
    let seen = messages::one(&w.c, &api_data::Principal::owner(B), in_thread).unwrap();
    assert!(seen.is_none(), "erasing a forwarded aside made its thread public: {seen:?}");
    assert!(!chorus_server::visibility::op_visible_to(&w.c, B, &inside).unwrap(), "sync served it");
    // the forward's tombstone keeps the mode the check reads
    let payload: String = w.c.query_row("SELECT payload FROM op WHERE id = ?1", [&forward.id], |r| r.get(0)).unwrap();
    assert!(payload.contains("\"mode\":\"aside\""), "{payload}");
}

/// Finding 2: a legacy bare `{"purged":true}` tombstone says nothing about who saw the parent, so it
/// fails closed; a message purged now whose payload omitted `visibility` writes the public default,
/// so its thread stays visible in REST and in sync (which used to disagree).
#[test]
fn a_legacy_bare_tombstone_fails_closed_while_a_purged_public_parent_keeps_its_thread_visible() {
    let mut w = world();
    let shared = format!("space:{SHARED}");
    let thread = "0192f8c2-0000-7000-8000-000000000831";
    let in_thread = "0192f8c2-0000-7000-8000-000000000832";
    let thread_create = w.push(
        A,
        "channel.create",
        &shared,
        thread,
        json!({"space_id": SHARED, "kind": "thread", "name": "zqxclegacythread", "parent_message_id": M}),
    );
    let inside = w.push(
        A,
        "message.send",
        &shared,
        in_thread,
        json!({"channel_id": thread, "authors": [KAI], "text": "zqxclegacyreply", "entities": []}),
    );
    purge::run(&w.cfg, &mut w.c, &purge::Target::Message(M.into()), "test").unwrap();

    let payload: Value = serde_json::from_str(
        &w.c.query_row("SELECT payload FROM op WHERE id = ?1", [&w.send_op.id], |r| r.get::<_, String>(0)).unwrap(),
    )
    .unwrap();
    assert_eq!(payload["visibility"], json!({"mode": "all"}), "a public message keeps its audience: {payload}");
    assert!(
        messages::one(&w.c, &api_data::Principal::owner(B), in_thread).unwrap().is_some(),
        "REST hid a thread under a purged public message"
    );
    let listed = messages::channels(&w.c, &api_data::Principal::owner(B), SHARED).unwrap().unwrap();
    assert!(listed["items"].as_array().unwrap().iter().any(|c| c["id"] == json!(thread)), "{listed}");
    assert!(chorus_server::visibility::op_visible_to(&w.c, B, &inside).unwrap(), "sync hid it");
    assert!(
        chorus_server::visibility::op_visible_to(&w.c, B, &thread_create).unwrap(),
        "sync withheld the thread's channel.create although it served the replies"
    );
    let b_principal = api_data::Principal::owner(B);
    let mut view = search_view::CurrentView::new(&w.c, &b_principal).unwrap();
    assert!(view.channel_visible(thread).unwrap(), "search hid a thread under a purged public parent");
    assert!(view.message(in_thread).unwrap(), "search hid a reply under a purged public parent");

    // the pre-D-463 tombstone, bare: no visibility, so nothing may be assumed about it
    exec(&w.c, "UPDATE op SET payload = '{\"purged\":true}' WHERE id = ?1", [&w.send_op.id]);
    let seen = messages::one(&w.c, &api_data::Principal::owner(B), in_thread).unwrap();
    assert!(seen.is_none(), "a legacy bare tombstone opened its thread: {seen:?}");
    let listed = messages::channels(&w.c, &api_data::Principal::owner(B), SHARED).unwrap().unwrap();
    assert!(!listed["items"].as_array().unwrap().iter().any(|c| c["id"] == json!(thread)), "{listed}");
    assert!(!chorus_server::visibility::op_visible_to(&w.c, B, &inside).unwrap());
    assert!(!chorus_server::visibility::op_visible_to(&w.c, B, &thread_create).unwrap());
}

/// Finding 2: `message_accessible` returned `true` when the parent had no row, so another account
/// could send into a thread under an erased aside (or post into a legacy-purged parent's thread).
#[test]
fn writes_into_a_thread_under_an_erased_aside_are_refused() {
    let mut w = world();
    let shared = format!("space:{SHARED}");
    let aside = "0192f8c2-0000-7000-8000-000000000841";
    let thread = "0192f8c2-0000-7000-8000-000000000842";
    let aside_op = w.push(
        A,
        "message.send",
        &shared,
        aside,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxcaside", "entities": [],
               "visibility": {"mode": "aside"}}),
    );
    w.push(
        A,
        "channel.create",
        &shared,
        thread,
        json!({"space_id": SHARED, "kind": "thread", "name": "zqxcasidethread", "parent_message_id": aside}),
    );
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(aside_op.id.clone()), "test").unwrap();
    let attempt = op(
        99,
        "message.send",
        &shared,
        "0192f8c2-0000-7000-8000-000000000843",
        json!({
            "channel_id": thread, "authors": [JUNE], "text": "zqxcintrude", "entities": []
        }),
    );
    let at = NOW + 9_000_000;
    let (ack, _) = ingest::accept(&w.c, &session(B, at), attempt, at, false).unwrap();
    assert!(ack.error.is_some(), "another account wrote into a thread under an erased aside: {:?}", ack.error);
    // D-271: under an erased parent, the thread is read-only for the author too
    let attempt_author = op(
        100,
        "message.send",
        &shared,
        "0192f8c2-0000-7000-8000-000000000844",
        json!({"channel_id": thread, "authors": [KAI], "text": "zqxcmine", "entities": []}),
    );
    let (ack_author, _) = ingest::accept(&w.c, &session(A, at + 1), attempt_author, at + 1, false).unwrap();
    let err_author = ack_author.error.as_ref().expect("D-271 refuses the author under an erased aside too");
    assert_eq!(
        (err_author.code.as_str(), err_author.message.as_str()),
        (chorus_server::perms::READ_ONLY, "The message this thread belongs to was deleted")
    );
    // and a legacy bare tombstone refuses a write too
    exec(&w.c, "UPDATE op SET payload = '{\"purged\":true}' WHERE id = ?1", [&aside_op.id]);
    let attempt = op(
        101,
        "message.send",
        &shared,
        "0192f8c2-0000-7000-8000-000000000845",
        json!({
            "channel_id": thread, "authors": [JUNE], "text": "zqxcintrude2", "entities": []
        }),
    );
    let (ack, _) = ingest::accept(&w.c, &session(B, at + 2), attempt, at + 2, false).unwrap();
    assert!(ack.error.is_some(), "a legacy bare tombstone let another account write: {:?}", ack.error);
}

/// Purge r5 Finding #1: real purge of a public thread parent must enforce D-271 `chat_read_only`
/// for every account (author included) and still check root channel `view` first so hidden channels
/// never leak parent erasure.
#[test]
fn real_purge_of_public_thread_parent_enforces_d271_for_all_accounts_and_hides_restricted_channels() {
    let mut w = world();
    account_row(&w, C, "zqxchandlef1");
    let shared = format!("space:{SHARED}");
    let mem_c = "0192f8c2-0000-7000-8000-000000000c11";
    let secret = "0192f8c2-0000-7000-8000-000000000861";
    let m_open = "0192f8c2-0000-7000-8000-000000000862";
    let t_open = "0192f8c2-0000-7000-8000-000000000863";
    let r_b = "0192f8c2-0000-7000-8000-000000000864";
    let m_sec = "0192f8c2-0000-7000-8000-000000000865";
    let t_sec = "0192f8c2-0000-7000-8000-000000000866";

    w.push(C, "member.create", &format!("account:{C}"), mem_c, json!({"name": "zqxcmemcf1"}));
    w.push(B, "space.join", &shared, SHARED, json!({"account_id": C}));
    w.push(B, "channel.create", &shared, secret, json!({"space_id": SHARED, "kind": "text", "name": "zqxcsecretf1"}));
    w.push(
        B,
        "channel.set_permission",
        &shared,
        secret,
        json!({"target_type": "account", "target_id": C, "deny": ["view"]}),
    );

    w.push(
        A,
        "message.send",
        &shared,
        m_open,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxcopenparent", "entities": [],
               "visibility": {"mode": "all"}}),
    );
    w.push(
        A,
        "channel.create",
        &shared,
        t_open,
        json!({"space_id": SHARED, "kind": "thread", "name": "zqxcopenthread", "parent_message_id": m_open}),
    );
    w.push(
        B,
        "message.send",
        &shared,
        r_b,
        json!({"channel_id": t_open, "authors": [JUNE], "text": "zqxcreplyb", "entities": []}),
    );

    w.push(
        A,
        "message.send",
        &shared,
        m_sec,
        json!({"channel_id": secret, "authors": [KAI], "text": "zqxcsecparent", "entities": [],
               "visibility": {"mode": "all"}}),
    );
    w.push(
        A,
        "channel.create",
        &shared,
        t_sec,
        json!({"space_id": SHARED, "kind": "thread", "name": "zqxcsecthread", "parent_message_id": m_sec}),
    );

    purge::run(&w.cfg, &mut w.c, &purge::Target::Message(m_open.into()), "test").unwrap();
    purge::run(&w.cfg, &mut w.c, &purge::Target::Message(m_sec.into()), "test").unwrap();

    let mut reject = |who: &str, kind: &str, entity: &str, payload: Value| -> (String, String) {
        w.n += 1;
        let at = NOW + 9_000_000 + i64::from(w.n) * 1000;
        let o = op(w.n, kind, &shared, entity, payload);
        let (ack, _) = ingest::accept(&w.c, &session(who, at), o, at, false).unwrap();
        let err = ack.error.unwrap_or_else(|| panic!("{who} {kind} was unexpectedly accepted"));
        (err.code, err.message)
    };

    const RO_MSG: &str = "The message this thread belongs to was deleted";
    assert_eq!(
        reject(
            B,
            "message.send",
            "0192f8c2-0000-7000-8000-000000000867",
            json!({"channel_id": t_open, "authors": [JUNE], "text": "zqxclateb", "entities": []}),
        ),
        (chorus_server::perms::READ_ONLY.into(), RO_MSG.into()),
    );
    assert_eq!(
        reject(B, "message.edit", r_b, json!({"message_id": r_b, "text": "zqxcbedit", "entities": []})),
        (chorus_server::perms::READ_ONLY.into(), RO_MSG.into()),
    );
    assert_eq!(
        reject(
            B,
            "reaction.add",
            r_b,
            json!({"target_type": "message", "target_id": r_b, "emoji": "💜", "member_id": JUNE}),
        ),
        (chorus_server::perms::READ_ONLY.into(), RO_MSG.into()),
    );
    assert_eq!(
        reject(
            A,
            "message.send",
            "0192f8c2-0000-7000-8000-000000000868",
            json!({"channel_id": t_open, "authors": [KAI], "text": "zqxclatea", "entities": []}),
        ),
        (chorus_server::perms::READ_ONLY.into(), RO_MSG.into()),
    );
    // D-480: C may not see `t_sec`'s restricted channel, so the send is the destination-channel
    // hold carrying the send text (the same answer a never-seen channel gets).
    assert_eq!(
        reject(
            C,
            "message.send",
            "0192f8c2-0000-7000-8000-000000000869",
            json!({"channel_id": t_sec, "authors": [mem_c], "text": "zqxccsec", "entities": []}),
        ),
        ("unknown_parent".into(), "you don't have the send permission in this channel".into()),
    );
}

/// Purge r5 Finding #2: `message_accessible` must route through tombstones and `write_decision`
/// must enforce `view` before `message_erased` and `message_erased` for all `message.*` (including
/// `message.pin`/`message.unpin`) and `reaction.*` ops before the owner bypass.
#[test]
fn purged_message_and_aside_refuse_pin_and_do_not_leak_erasure() {
    let mut w = world();
    account_row(&w, C, "zqxchandlef2");
    let shared = format!("space:{SHARED}");
    let mem_c = "0192f8c2-0000-7000-8000-000000000c21";
    let secret = "0192f8c2-0000-7000-8000-000000000871";
    let m_pub = "0192f8c2-0000-7000-8000-000000000872";
    let m_aside = "0192f8c2-0000-7000-8000-000000000873";
    let m_sec = "0192f8c2-0000-7000-8000-000000000874";

    w.push(C, "member.create", &format!("account:{C}"), mem_c, json!({"name": "zqxcmemcf2"}));
    w.push(B, "space.join", &shared, SHARED, json!({"account_id": C}));
    w.push(B, "channel.create", &shared, secret, json!({"space_id": SHARED, "kind": "text", "name": "zqxcsecretf2"}));
    w.push(
        B,
        "channel.set_permission",
        &shared,
        secret,
        json!({"target_type": "account", "target_id": C, "deny": ["view"]}),
    );

    w.push(
        A,
        "message.send",
        &shared,
        m_pub,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxcf2pub", "entities": [],
               "visibility": {"mode": "all"}}),
    );
    w.push(
        A,
        "message.send",
        &shared,
        m_aside,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxcf2aside", "entities": [],
               "visibility": {"mode": "aside"}}),
    );
    w.push(
        A,
        "message.send",
        &shared,
        m_sec,
        json!({"channel_id": secret, "authors": [KAI], "text": "zqxcf2sec", "entities": [],
               "visibility": {"mode": "all"}}),
    );

    for id in [m_pub, m_aside, m_sec] {
        purge::run(&w.cfg, &mut w.c, &purge::Target::Message(id.into()), "test").unwrap();
    }

    let mut reject = |who: &str, kind: &str, entity: &str, payload: Value| -> (String, String) {
        w.n += 1;
        let at = NOW + 9_000_000 + i64::from(w.n) * 1000;
        let o = op(w.n, kind, &shared, entity, payload);
        let (ack, _) = ingest::accept(&w.c, &session(who, at), o, at, false).unwrap();
        let err = ack.error.unwrap_or_else(|| panic!("{who} {kind} on {entity} was unexpectedly accepted"));
        (err.code, err.message)
    };

    // (a) pin / unpin on a purged public or aside is never accepted for the owner (B) or a member
    // (C): another account's erased target takes the never-seen answer, held for them as an unknown
    // id is (`ACCESS.md` §2.3; review r2 finding 6), whatever its audience was.
    for who in [B, C] {
        assert_eq!(
            reject(who, "message.pin", m_pub, json!({"pinned": true})),
            ("unknown_parent".into(), "that message isn't here yet".into())
        );
        assert_eq!(
            reject(who, "message.pin", m_aside, json!({"pinned": true})),
            ("unknown_parent".into(), "that message isn't here yet".into())
        );
    }

    // (b) purged aside never leaks erasure through channel.create, reply_to, edit, delete, or reaction
    assert_eq!(
        reject(
            B,
            "channel.create",
            "0192f8c2-0000-7000-8000-000000000875",
            json!({"space_id": SHARED, "kind": "thread", "name": "zqxcf2t", "parent_message_id": m_aside}),
        ),
        ("unknown_parent".into(), "the thread's message isn't here yet".into()),
    );
    assert_eq!(
        reject(
            B,
            "message.send",
            "0192f8c2-0000-7000-8000-000000000876",
            json!({"channel_id": GENERAL, "authors": [JUNE], "text": "zqxcr", "entities": [], "reply_to": m_aside}),
        ),
        ("forbidden".into(), "no such message".into()),
    );
    assert_eq!(
        reject(B, "message.delete", m_aside, json!({})),
        ("unknown_parent".into(), "that message isn't here yet".into())
    );

    // (c) a purged hidden-channel message is never seen either, never "that message was erased"
    assert_eq!(
        reject(C, "message.delete", m_sec, json!({})),
        ("unknown_parent".into(), "that message isn't here yet".into())
    );
    assert_eq!(
        reject(C, "message.pin", m_sec, json!({"pinned": true})),
        ("unknown_parent".into(), "that message isn't here yet".into())
    );
}

/// Purge r6 Finding #2: a device's `message.poll_tally` and a repeat `message.send` must not
/// answer "that message was erased" for a hidden-channel or private-aside message: the tally is
/// refused as server-derived before anything about the target is judged, and a repeat send gets
/// the same private-aside refusal a live aside gets.
#[test]
fn poll_tally_and_repeat_send_do_not_leak_erasure_of_hidden_or_aside_messages() {
    let mut w = world();
    account_row(&w, C, "zqxchandlef3");
    let shared = format!("space:{SHARED}");
    let mem_c = "0192f8c2-0000-7000-8000-000000000c31";
    let secret = "0192f8c2-0000-7000-8000-0000000008a1";
    let m_aside = "0192f8c2-0000-7000-8000-0000000008a2";
    let m_sec = "0192f8c2-0000-7000-8000-0000000008a3";

    w.push(C, "member.create", &format!("account:{C}"), mem_c, json!({"name": "zqxcmemcf3"}));
    w.push(B, "space.join", &shared, SHARED, json!({"account_id": C}));
    w.push(B, "channel.create", &shared, secret, json!({"space_id": SHARED, "kind": "text", "name": "zqxcsecretf3"}));
    w.push(
        B,
        "channel.set_permission",
        &shared,
        secret,
        json!({"target_type": "account", "target_id": C, "deny": ["view"]}),
    );
    w.push(
        A,
        "message.send",
        &shared,
        m_aside,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxcf3aside", "entities": [],
               "visibility": {"mode": "aside"}}),
    );
    w.push(
        A,
        "message.send",
        &shared,
        m_sec,
        json!({"channel_id": secret, "authors": [KAI], "text": "zqxcf3sec", "entities": [],
               "visibility": {"mode": "all"}}),
    );
    for id in [m_aside, m_sec] {
        purge::run(&w.cfg, &mut w.c, &purge::Target::Message(id.into()), "test").unwrap();
    }

    let mut reject = |who: &str, kind: &str, entity: &str, payload: Value| -> (String, String) {
        w.n += 1;
        let at = NOW + 9_000_000 + i64::from(w.n) * 1000;
        let o = op(w.n, kind, &shared, entity, payload);
        let (ack, _) = ingest::accept(&w.c, &session(who, at), o, at, false).unwrap();
        let err = ack.error.unwrap_or_else(|| panic!("{who} {kind} on {entity} was unexpectedly accepted"));
        (err.code, err.message)
    };

    // (a) a device's tally is refused as server-derived, before any target check
    assert_eq!(
        reject(C, "message.poll_tally", m_sec, json!({"channel_id": GENERAL, "counts": {"a": 1}, "voters": 1})),
        ("forbidden".into(), "poll totals are computed by the server".into()),
    );
    // (b) a repeat send of a purged aside is the same refusal as for a live aside
    assert_eq!(
        reject(
            B,
            "message.send",
            m_aside,
            json!({"channel_id": GENERAL, "authors": [JUNE], "text": "probe", "entities": []}),
        ),
        ("forbidden".into(), "that item is private".into()),
    );
}

/// Purge r6 Finding #3: `poll.vote`, `poll.nudge` and `message.poll_close` must not report an
/// erased target the caller could not read anyway; only an erased, accessible poll (or the
/// author's own erased post) answers "that poll was erased", and every other id answers exactly
/// as a nonexistent one does.
#[test]
fn poll_vote_cannot_probe_purged_aside_or_foreign_space_message() {
    let mut w = world();
    account_row(&w, C, "zqxchandlef4");
    let shared = format!("space:{SHARED}");
    let sa = format!("account:{A}");
    let sc = format!("account:{C}");
    let mem_c = "0192f8c2-0000-7000-8000-000000000c41";
    let secret = "0192f8c2-0000-7000-8000-0000000008b1";
    let m_sec = "0192f8c2-0000-7000-8000-0000000008b2";
    let m_aside = "0192f8c2-0000-7000-8000-0000000008b3";
    let m_live = "0192f8c2-0000-7000-8000-0000000008b4";
    let m_poll = "0192f8c2-0000-7000-8000-0000000008b5";
    let post = "0192f8c2-0000-7000-8000-0000000008b6";
    let nonexistent = "0192f8c2-0000-7000-8000-0000000008ff";
    let m_sec_live = "0192f8c2-0000-7000-8000-0000000008b7";
    let m_home_live = "0192f8c2-0000-7000-8000-0000000008b8";

    w.push(C, "member.create", &sc, mem_c, json!({"name": "zqxcmemcf4"}));
    w.push(B, "space.join", &shared, SHARED, json!({"account_id": C}));
    w.push(B, "channel.create", &shared, secret, json!({"space_id": SHARED, "kind": "text", "name": "zqxcsecretf4"}));
    w.push(
        B,
        "channel.set_permission",
        &shared,
        secret,
        json!({"target_type": "account", "target_id": C, "deny": ["view"]}),
    );
    w.push(
        A,
        "message.send",
        &shared,
        m_sec,
        json!({"channel_id": secret, "authors": [KAI], "text": "zqxcf4sec", "entities": [],
               "visibility": {"mode": "all"}}),
    );
    w.push(
        A,
        "message.send",
        &shared,
        m_aside,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxcf4aside", "entities": [],
               "visibility": {"mode": "aside"}}),
    );
    w.push(
        A,
        "message.send",
        &shared,
        m_live,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxcf4live", "entities": []}),
    );
    w.push(
        A,
        "message.send",
        &shared,
        m_poll,
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxcf4poll", "entities": [],
               "poll": {"options": [{"id": "a", "text": "Soup"}, {"id": "b", "text": "Rice"}]}}),
    );
    // live, non-poll rows C cannot read: they stay (they are never purged below)
    w.push(
        A,
        "message.send",
        &shared,
        m_sec_live,
        json!({"channel_id": secret, "authors": [KAI], "text": "zqxcf4seclive", "entities": []}),
    );
    w.push(
        A,
        "message.send",
        &format!("space:{HOME_A}"),
        m_home_live,
        json!({"channel_id": NOTES, "authors": [KAI], "text": "zqxcf4homelive", "entities": []}),
    );
    // A's own message in A's other space, which C is not a member of (PRIVATE lives in HOME_A)
    let post_op = w.push(
        A,
        "post.create",
        &sa,
        post,
        json!({"kind": "note", "authors": [KAI], "text": "zqxcf4post", "entities": [],
               "visibility": {"mode": "followers"},
               "poll": {"options": [{"id": "a", "text": "Soup"}, {"id": "b", "text": "Rice"}]}}),
    );

    for id in [m_sec, m_aside, PRIVATE, m_poll] {
        purge::run(&w.cfg, &mut w.c, &purge::Target::Message(id.into()), "test").unwrap();
    }
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(post_op.id), "test").unwrap();

    let mut reject = |who: &str, kind: &str, scope: &str, entity: &str, payload: Value| -> (String, String) {
        w.n += 1;
        let at = NOW + 9_000_000 + i64::from(w.n) * 1000;
        let o = op(w.n, kind, scope, entity, payload);
        let (ack, _) = ingest::accept(&w.c, &session(who, at), o, at, false).unwrap();
        let err = ack.error.unwrap_or_else(|| panic!("{who} {kind} on {entity} was unexpectedly accepted"));
        (err.code, err.message)
    };
    const NOT_HERE: (&str, &str) = ("unknown_parent", "that poll isn't here yet");

    // An erased target the caller cannot read (or never could) is indistinguishable from an
    // unknown id: same code, same message, never "that poll was erased".
    for (id, why) in [
        (m_sec, "a message in a hidden channel"),
        (m_aside, "a purged private aside"),
        (PRIVATE, "a message in a foreign space"),
        (nonexistent, "a nonexistent id"),
    ] {
        let vote = reject(C, "poll.vote", &sc, id, json!({"member_id": mem_c, "choices": ["a"]}));
        assert_eq!((vote.0.as_str(), vote.1.as_str()), NOT_HERE, "poll.vote on {why}: {vote:?}");
        let nudge = reject(C, "poll.nudge", &sc, id, json!({"member_ids": [mem_c], "by_member_id": mem_c}));
        assert_eq!((nudge.0.as_str(), nudge.1.as_str()), NOT_HERE, "poll.nudge on {why}: {nudge:?}");
        // a space-scoped close may be refused earlier for its own (non-erasure) reason, but it
        // must never be told the target was erased
        let close = reject(C, "message.poll_close", &shared, id, json!({"channel_id": GENERAL}));
        assert_ne!(
            (close.0.as_str(), close.1.as_str()),
            ("forbidden", "that poll was erased"),
            "message.poll_close on {why}: {close:?}"
        );
    }

    // Review r2 finding 4: a live message or post that is not a poll, which the caller cannot read,
    // answers exactly as an unknown id: `poll.*` is `account:`-scoped, so anyone can send it, and a
    // permanent "no such poll" would tell a stranger the id is a message or post somewhere.
    for (id, why) in [
        (m_sec_live, "a live message in a hidden channel"),
        (m_home_live, "a live message in a foreign space"),
        (P, "a followers-only post the caller does not follow"),
    ] {
        let vote = reject(C, "poll.vote", &sc, id, json!({"member_id": mem_c, "choices": ["a"]}));
        assert_eq!((vote.0.as_str(), vote.1.as_str()), NOT_HERE, "poll.vote on {why}: {vote:?}");
        let nudge = reject(C, "poll.nudge", &sc, id, json!({"member_ids": [mem_c], "by_member_id": mem_c}));
        assert_eq!((nudge.0.as_str(), nudge.1.as_str()), NOT_HERE, "poll.nudge on {why}: {nudge:?}");
    }

    // A live message the caller can read that is not a poll is a permanent `no such poll`
    // (`ACCESS.md` §2.3 G5, `access/reference/tests.rs`), never a hold and never "erased".
    for (kind, scope, payload) in [
        ("poll.vote", &sc, json!({"member_id": mem_c, "choices": ["a"]})),
        ("poll.nudge", &sc, json!({"member_ids": [mem_c], "by_member_id": mem_c})),
    ] {
        let refused = reject(C, kind, scope, m_live, payload);
        assert_eq!(
            (refused.0.as_str(), refused.1.as_str()),
            ("forbidden", "no such poll"),
            "{kind} on a live non-poll message: {refused:?}"
        );
    }
    // a non-author's close may be refused for its own (non-erasure) reason first, but never as
    // "that poll was erased"
    let close = reject(C, "message.poll_close", &shared, m_live, json!({"channel_id": GENERAL}));
    assert_ne!(
        (close.0.as_str(), close.1.as_str()),
        ("forbidden", "that poll was erased"),
        "message.poll_close on a live non-poll message: {close:?}"
    );

    // Review r2 finding 5 (`ACCESS.md` §2.3): only the account that wrote an erased poll is told it
    // was erased. Another account, even one that could read the poll, gets the never-seen answer,
    // which for the `account:`-scoped kinds is the unknown-poll hold...
    let vote = reject(C, "poll.vote", &sc, m_poll, json!({"member_id": mem_c, "choices": ["a"]}));
    assert_eq!((vote.0.as_str(), vote.1.as_str()), NOT_HERE, "a reader's vote on an erased poll: {vote:?}");
    let nudge = reject(C, "poll.nudge", &sc, m_poll, json!({"member_ids": [mem_c], "by_member_id": mem_c}));
    assert_eq!((nudge.0.as_str(), nudge.1.as_str()), NOT_HERE, "a reader's nudge on an erased poll: {nudge:?}");
    // ...while its author is told, on every poll kind...
    assert_eq!(
        reject(A, "poll.vote", &sa, m_poll, json!({"member_id": KAI, "choices": ["a"]})),
        ("forbidden".into(), "that poll was erased".into()),
    );
    assert_eq!(
        reject(A, "message.poll_close", &shared, m_poll, json!({"channel_id": GENERAL})),
        ("forbidden".into(), "that poll was erased".into()),
    );
    // ...and so is the author of an erased post.
    assert_eq!(
        reject(A, "poll.vote", &sa, post, json!({"member_id": KAI, "choices": ["a"]})),
        ("forbidden".into(), "that poll was erased".into()),
    );
}

/// Purge r5 Finding #4: `ancestry::thread_parent_meta` must route through `message_channel_sql`
/// so an internal-space thread keeps its parent channel's name/icon/color fallback after its
/// parent message is purged.
#[test]
fn an_internal_thread_keeps_parent_channel_meta_after_parent_purge() {
    let mut w = world();
    let home = format!("space:{HOME_A}");
    let journal = "0192f8c2-0000-7000-8000-000000000891";
    let parent = "0192f8c2-0000-7000-8000-000000000892";
    let thread = "0192f8c2-0000-7000-8000-000000000893";
    let reply = "0192f8c2-0000-7000-8000-000000000894";

    w.push(
        A,
        "channel.create",
        &home,
        journal,
        json!({"space_id": HOME_A, "kind": "text", "name": "Journal", "icon": "book", "color": "#abcdef"}),
    );
    w.push(
        A,
        "message.send",
        &home,
        parent,
        json!({"channel_id": journal, "authors": [KAI], "text": "zqxcintparent", "entities": []}),
    );
    w.push(
        A,
        "channel.create",
        &home,
        thread,
        json!({"space_id": HOME_A, "kind": "thread", "name": "Thread", "parent_message_id": parent}),
    );

    purge::run(&w.cfg, &mut w.c, &purge::Target::Message(parent.into()), "test").unwrap();

    let meta = chorus_server::ancestry::thread_parent_meta(&w.c, thread).unwrap();
    assert_eq!(
        meta,
        Some((Some("Journal".into()), Some("book".into()), Some("#abcdef".into()), None)),
        "thread_parent_meta lost parent channel metadata after parent purge"
    );

    // Internal-space threads stay open; a notification there still inherits the parent channel's metadata
    w.push(
        A,
        "message.send",
        &home,
        reply,
        json!({
            "channel_id": thread,
            "authors": [KAI],
            "text": "@zqxomember zqxcintreply",
            "entities": [{"type": "mention", "offset": 0, "length": 11, "target_type": "member", "target_id": KAI2}]
        }),
    );
    let payload: String = w
        .c
        .query_row(
            "SELECT payload FROM notification WHERE recipient_account_id = ?1 AND json_extract(payload, '$.message_id') = ?2",
            params![A, reply],
            |r| r.get(0),
        )
        .unwrap();
    let v: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(v["chat"]["title"], json!("#Journal"), "{v}");
    assert_eq!(v["chat"]["glyph"], json!("book"), "{v}");
    assert_eq!(v["chat"]["color"], json!("#abcdef"), "{v}");
    assert!(v["title"].as_str().is_some_and(|t| t.contains("#Journal")), "{v}");
}

/// Finding 2: the tombstone keeps a visibility's mode, never the member/bucket ids (or any other
/// key) the client sent: those name people who were allowed to see the content.
#[test]
fn a_purged_message_visibility_keeps_only_mode_not_member_ids() {
    let mut w = world();
    let shared = format!("space:{SHARED}");
    let target = w.push(
        A,
        "message.send",
        &shared,
        "0192f8c2-0000-7000-8000-000000000851",
        json!({"channel_id": GENERAL, "authors": [KAI], "text": "zqxcvis", "entities": [],
               "visibility": {"mode": "members", "member_ids": ["zqxmemid"], "bucket_ids": ["zqxbucketid"],
                              "note": "zqxvisnote"}}),
    );
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(target.id.clone()), "test").unwrap();
    let payload: Value = serde_json::from_str(
        &w.c.query_row("SELECT payload FROM op WHERE id = ?1", [&target.id], |r| r.get::<_, String>(0)).unwrap(),
    )
    .unwrap();
    assert_eq!(payload["visibility"], json!({"mode": "members"}), "only the mode is structural: {payload}");
    let text = payload.to_string();
    for leaked in ["zqxmemid", "zqxbucketid", "zqxvisnote", "zqxcvis"] {
        assert!(!text.contains(leaked), "{leaked} survived the tombstone: {text}");
    }
    assert_eq!(payload["channel_id"], json!(GENERAL), "where it was is structure: {payload}");
}

/// Every file the server writes (database, files, bundles, CLI exports, scratch, purge log,
/// backups, a pre-migration snapshot) is under a registered location.
#[test]
fn every_file_the_server_writes_is_registered() {
    let mut w = world();
    backup::create(&w.cfg, None).unwrap();
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(w.post_op.clone()), "walk").unwrap();
    // something for the scratch location to hold again after the purge cleared it
    fs::write(w.data().join("export-work").join("export-00000000000000bb.sqlite"), b"x").unwrap();
    let len = db::MIGRATIONS.len();
    // a database genuinely one entry behind: its version AND the name it says it ended with
    // (round 3 finding 8: a rewound version with the latest name is another build's database)
    db::set_meta(&w.c, "schema_version", &(len - 1).to_string()).unwrap();
    db::set_meta(&w.c, "last_migration", db::MIGRATIONS[len - 2].0).unwrap();
    drop(chorus_server::open_and_migrate(&w.cfg).unwrap());
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() { walk(&p, out) } else { out.push(p) }
        }
    }
    let mut all = Vec::new();
    walk(&w.data(), &mut all);
    for want in ["pre-migrate-", "purge.log", ".zip", "export-work", "blobs", "chorus-"] {
        assert!(all.iter().any(|p| p.to_string_lossy().contains(want)), "the walk saw no {want}: {all:?}");
    }
    let unregistered: Vec<_> =
        all.iter().filter(|p| !data_locations::FILES.iter().any(|l| l.covers(&w.cfg, p))).collect();
    assert!(unregistered.is_empty(), "files in no data_locations::FILES entry: {unregistered:?}");
}

/// Round 6 item 2 (round 5 review finding 3): a large owed-pool backlog must not hold up the start.
/// The queue is one durable row per hash; the start drains one bounded batch under ONE exclusive pool
/// claim and ONE `pool_references()` keep set, leaves every other row in place, and the nightly
/// loop's background pass continues from those rows (never replacing them).
#[test]
fn a_pool_backlog_drains_in_bounded_batches_under_one_claim_and_keep_set() {
    let w = world();
    let pool = w.scratch().join("backlog-pool");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(pool.clone());
    // a kept snapshot: the keep set reads a real manifest, and names none of the backlog
    let snapshot = backup::create(&cfg, Some(&pool)).unwrap();
    let batch = purge::POOL_OWED_BATCH;
    let extra = 40;
    let c = Connection::open(cfg.db_path()).unwrap();
    let mut owed = Vec::new();
    for n in 0..batch + extra {
        let body = format!("zqxbacklog orphan copy {n}");
        let hash = format!("{:x}", Sha256::digest(body.as_bytes()));
        let file = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, body).unwrap();
        owed.push((hash, file));
    }
    // what busy purges leave: one durable row per owed hash
    for (hash, _) in &owed {
        exec(&c, "INSERT INTO server_meta(key, value) VALUES ('purge_pool_owed:' || ?1, '0')", [hash]);
    }
    let still_owed = || purge::pool_owed(&c).unwrap();
    assert_eq!(still_owed().len(), batch + extra);

    // the start's own call
    backup::take_pool_work_counts();
    purge::finish_if_pending(&cfg, &c);
    let (claims, keep_sets) = backup::take_pool_work_counts();
    assert_eq!((claims, keep_sets), (1, 1), "the start paid per owed hash, not per batch");
    let removed = owed.iter().filter(|(_, file)| !file.exists()).count();
    assert_eq!(removed, batch, "the start drained more (or less) than one bounded batch");
    let left = still_owed();
    if cfg!(unix) {
        assert_eq!(left.len(), extra, "the rows the start did not reach must stay durable");
        for (hash, file) in &owed {
            assert_eq!(file.exists(), left.contains(hash), "a row and its pool file disagree");
        }
    } else {
        assert_eq!(left.len(), batch + extra, "unconfirmed unlinks keep all rows durable");
    }

    // the background pass (what the nightly loop runs every minute) continues from those rows
    purge::drain_pool_owed(&cfg);
    let (claims, keep_sets) = backup::take_pool_work_counts();
    assert_eq!((claims, keep_sets), (1, 1), "the rest fits one more batch");
    let hashes: Vec<_> = owed.iter().map(|(hash, _)| hash.as_str()).collect();
    assert_pool_debt_after_cleanup(&c, &hashes);
    assert!(owed.iter().all(|(_, file)| !file.exists()), "an owed pool copy survived the drain");
    assert!(snapshot.join("manifest.json").is_file(), "the kept snapshot is untouched");
    let work = w.scratch().join("backlog-work");
    fs::create_dir(&work).unwrap();
    backup::check_restorable(&snapshot, &work).unwrap();
}

/// Astra D7 final M7: permanently failing pool unlinks at the head of `purge_pool_owed` must not
/// starve later unreferenced hashes; the background drain advances a fair cursor past attempted
/// keys and wraps cleanly while preserving the per-pass batch budget.
#[test]
fn permanently_blocked_head_hashes_do_not_starve_later_owed_pool_files() {
    let w = world();
    let pool = w.scratch().join("fair-cursor-pool");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(pool.clone());
    let _snapshot = backup::create(&cfg, Some(&pool)).unwrap();

    let batch = purge::POOL_OWED_BATCH;
    let c = Connection::open(cfg.db_path()).unwrap();
    let mut blocked = Vec::with_capacity(batch);
    for i in 0..batch {
        let hash = format!("00{:062x}", i);
        let target_as_dir = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
        fs::create_dir_all(&target_as_dir).unwrap();
        exec(&c, "INSERT INTO server_meta(key, value) VALUES ('purge_pool_owed:' || ?1, '0')", [&hash]);
        blocked.push((hash, target_as_dir));
    }

    let tail_hash = format!("ff{:062x}", 0);
    let tail_file = pool.join("blobs").join(&tail_hash[..2]).join(&tail_hash[2..4]).join(&tail_hash);
    fs::create_dir_all(tail_file.parent().unwrap()).unwrap();
    fs::write(&tail_file, b"zqxblockedtail bytes").unwrap();
    exec(&c, "INSERT INTO server_meta(key, value) VALUES ('purge_pool_owed:' || ?1, '0')", [&tail_hash]);

    // Call background drain repeatedly: the tail file must be removed while all 256 failing
    // head entries remain queued.
    purge::drain_pool_owed(&cfg);
    purge::drain_pool_owed(&cfg);

    assert!(!tail_file.exists(), "256 permanently failing head entries starved reachable tail file");
    let owed = purge::pool_owed(&c).unwrap();
    let mut expected: Vec<String> = blocked.iter().map(|(h, _)| h.clone()).collect();
    if !cfg!(unix) {
        expected.push(tail_hash);
    }
    assert_eq!(owed, expected, "blocked hashes and unconfirmed deletions remain queued");
}

/// Round 6 item 2: the round-5 build's queue was one JSON list under `purge_pool_owed`. It was never
/// deployed, but a test install may hold one: the first retry turns it into rows and finishes them.
#[test]
fn a_round5_json_pool_queue_is_carried_into_rows() {
    let w = world();
    let pool = w.scratch().join("legacy-queue-pool");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(pool.clone());
    backup::create(&cfg, Some(&pool)).unwrap();
    let body = b"zqxlegacy orphan copy";
    let hash = format!("{:x}", Sha256::digest(body));
    let file = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, body).unwrap();
    let c = Connection::open(cfg.db_path()).unwrap();
    exec(&c, "INSERT INTO server_meta(key, value) VALUES ('purge_pool_owed', ?1)", [json!([hash]).to_string()]);

    purge::finish_if_pending(&cfg, &c);
    assert!(!file.exists(), "the round-5 queue's owed copy was forgotten");
    assert_pool_debt_after_cleanup(&c, &[&hash]);
    let legacy: Option<String> =
        c.query_row("SELECT value FROM server_meta WHERE key = 'purge_pool_owed'", [], |r| r.get(0)).ok();
    assert!(legacy.is_none(), "the round-5 list stays behind after it was carried over");
}

/// Round 6 item 3 (round 5 review finding 2): round 4's `Pending.pool` never shipped, so no record
/// carries it; the records that can exist are the integration build's (`28188d4a`, which owes no
/// pool rows at all) and none from the live server (its build writes no pending record; it holds no
/// `purge_*` key). A record exactly as the integration build serializes it, with no queue row, must
/// still be completed: the live file, its pool copy, the audit line and the record itself.
#[test]
fn a_pending_purge_the_integration_build_wrote_is_finished_with_its_pool_copy() {
    let mut w = world();
    let body: &[u8] = b"zqxmblob the attached bytes";
    let hash = format!("{:x}", Sha256::digest(body));
    let pool = w.scratch().join("integration-record-pool");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(pool.clone());
    // a snapshot holding the attachment, then rotated away: only the pool copy is left
    let snapshot = backup::create(&cfg, Some(&pool)).unwrap();
    fs::remove_dir_all(&snapshot).unwrap();
    let pooled = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
    assert!(pooled.is_file(), "the fixture has the attachment in the backup pool");

    // the integration build's commit, cut short before its file phase: the database is what that
    // build leaves, and the record is rewritten below as that build serializes it
    purge::crashes_after(1);
    purge::run(&cfg, &mut w.c, &purge::Target::Message(M.into()), "integration build").unwrap_err();
    let raw: String =
        w.c.query_row("SELECT value FROM server_meta WHERE key = 'purge_pending'", [], |r| r.get(0)).unwrap();
    let ours: Value = serde_json::from_str(&raw).unwrap();
    // 28188d4a's `Pending`: these fields, in this order (`deleted` and `exports_done` default)
    let fields = ["run", "at", "asked", "ids", "authors", "account", "blobs", "uploads", "deleted", "exports_done"];
    let mut ours_fields: Vec<&str> = ours.as_object().unwrap().keys().map(String::as_str).collect();
    ours_fields.sort_unstable();
    let mut theirs_fields = fields.to_vec();
    theirs_fields.sort_unstable();
    assert_eq!(ours_fields, theirs_fields, "this build's record no longer has the integration build's shape");
    let theirs = format!(
        "{{\"run\":{},\"at\":{},\"asked\":{},\"ids\":{},\"authors\":{},\"account\":{},\"blobs\":{},\"uploads\":{},\
         \"deleted\":[],\"exports_done\":false}}",
        ours["run"],
        ours["at"],
        ours["asked"],
        ours["ids"],
        ours["authors"],
        ours["account"],
        ours["blobs"],
        ours["uploads"]
    );
    assert!(ours["blobs"].as_array().unwrap().iter().any(|b| b == &json!(hash)), "the record re-checks the file");
    exec(&w.c, "UPDATE server_meta SET value = ?1 WHERE key = 'purge_pending'", [theirs]);
    // ... and the integration build queues no pool work
    exec(&w.c, "DELETE FROM server_meta WHERE key > 'purge_pool_owed:' AND key < 'purge_pool_owed;'", []);
    assert!(purge::pool_owed(&w.c).unwrap().is_empty());
    assert!(!files_with(&w.data(), "zqxmblob").is_empty(), "the cut-short purge left the live file");

    // this build's start finishes it
    purge::finish_if_pending(&cfg, &w.c);
    assert!(!purge::pending(&w.c).unwrap(), "the integration build's record was not finished");
    assert!(files_with(&w.data(), "zqxmblob").is_empty(), "the live file outlived the finished purge");
    assert!(!pooled.exists(), "the integration build's record left its attachment in the backup pool");
    assert_pool_debt_after_cleanup(&w.c, &[&hash]);
    let log = fs::read_to_string(w.data().join("purge.log")).unwrap();
    assert_eq!(log.lines().filter(|line| line.contains("integration build")).count(), 1, "{log}");
}

/// D7 r10 Finding 5: `Config` always configures a backup directory (`backup.dir` or
/// `<data_dir>/backups`). When that configured directory does not exist (for example an unmounted
/// backup drive or missing path), purge must fail closed and leave `purge_pool_owed` queued rather
/// than settling as if backups were disabled; an existing, readable directory without
/// `.chorus-backups` or `blobs/` still settles.
#[test]
fn an_absent_configured_backup_dir_keeps_purge_pool_owed_while_an_empty_existing_dir_settles() {
    let mut w = world();
    let hash = format!("{:x}", Sha256::digest(b"zqxmblob the attached bytes"));
    let missing = w.scratch().join("unmounted-backups").join("nested");
    assert!(!missing.exists());

    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(missing.clone());
    purge::run(&cfg, &mut w.c, &purge::Target::Message(M.into()), "missing backup root").unwrap();
    assert_eq!(
        purge::pool_owed(&w.c).unwrap(),
        vec![hash.clone()],
        "an absent configured backup directory must keep purge_pool_owed queued"
    );

    purge::finish_if_pending(&cfg, &w.c);
    assert_eq!(
        purge::pool_owed(&w.c).unwrap(),
        vec![hash],
        "retries must continue keeping purge_pool_owed queued while the configured dir stays absent"
    );

    // An existing, readable empty backup root with no `.chorus-backups` marker and no `blobs/` dir
    // means no backups were ever written there and settles normally.
    fs::create_dir_all(missing).unwrap();
    purge::finish_if_pending(&cfg, &w.c);
    assert!(
        purge::pool_owed(&w.c).unwrap().is_empty(),
        "an existing empty backup directory without marker or pool settles owed rows"
    );
}

/// Astra D7 final M6 + Opus r11 #2: once a backup pool has been initialized at a configured path,
/// replacing that path with an empty readable directory (such as an unmounted Linux mountpoint)
/// must fail closed and keep `purge_pool_owed` queued until the pool returns.
#[test]
fn an_initialized_pool_temporarily_unmounted_as_an_empty_dir_keeps_purge_pool_owed_queued() {
    let mut w = world();
    let hash = format!("{:x}", Sha256::digest(b"zqxmblob the attached bytes"));
    let mountpoint = w.scratch().join("mountpoint-backups");
    let parked_disk = w.scratch().join("mounted-disk-contents");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(mountpoint.clone());

    // Initialize and populate the backup pool at `mountpoint`, then rotate/drop the snapshot so `hash`
    // exists only as an unreferenced file on the removable volume.
    let snap = backup::create(&cfg, None).unwrap();
    fs::remove_dir_all(&snap).unwrap();
    let pooled = mountpoint.join("blobs").join(&hash[..2]).join(&hash[2..4]).join(&hash);
    assert!(pooled.is_file());

    // Simulate unmounting the disk: the configured path still exists as an empty, readable dir.
    fs::rename(&mountpoint, &parked_disk).unwrap();
    fs::create_dir(&mountpoint).unwrap();

    purge::run(&cfg, &mut w.c, &purge::Target::Message(M.into()), "unmounted mountpoint").unwrap();
    assert_eq!(
        purge::pool_owed(&w.c).unwrap(),
        vec![hash.clone()],
        "an empty readable dir at an initialized pool path (unmounted mountpoint) must keep purge_pool_owed queued"
    );

    assert!(backup::create(&cfg, None).is_err(), "a configured backup must refuse a bare replacement");
    assert!(backup::create(&cfg, Some(&mountpoint)).is_err(), "--to cannot re-enroll the configured destination");
    assert_eq!(fs::read_dir(&mountpoint).unwrap().count(), 0, "a rejected backup must not mark the mountpoint");
    purge::drain_pool_owed(&cfg);
    assert_eq!(
        purge::pool_owed(&w.c).unwrap(),
        vec![hash.clone()],
        "drain_pool_owed must not settle owed work while initialized pool is unmounted"
    );

    // Remount the original volume at the same configured path and drain again: plaintext leaves and
    // the queue settles cleanly.
    fs::remove_dir(&mountpoint).unwrap();
    fs::rename(&parked_disk, &mountpoint).unwrap();
    purge::drain_pool_owed(&cfg);
    assert!(!pooled.exists(), "remounted pool blob must be deleted once mountpoint returns");
    assert_pool_debt_after_cleanup(&w.c, &[&hash]);
}

/// D7 r10 Finding 6: even when an existing snapshot still names `<hash>`, purge must remove any
/// `{hash}.part-*` or `{hash}.bad-*` siblings (or keep the hash queued while the pool claim is
/// held by another run so retry cleans them once the claim drops) without deleting `<hash>`.
#[test]
fn a_purge_removes_bad_and_part_pool_siblings_even_when_a_snapshot_names_the_hash() {
    let mut w = world();
    let hash = format!("{:x}", Sha256::digest(b"zqxmblob the attached bytes"));
    let pool = w.scratch().join("referenced-siblings-pool");
    let mut cfg = w.cfg.clone();
    cfg.backup.dir = Some(pool.clone());

    let snapshot = backup::create(&cfg, Some(&pool)).unwrap();
    assert!(backup::snapshots(&pool).unwrap().contains(&snapshot));
    let shard = pool.join("blobs").join(&hash[..2]).join(&hash[2..4]);
    let pooled = shard.join(&hash);
    assert!(pooled.is_file());

    let part_sibling = shard.join(format!("{hash}.part-leftover"));
    let bad_sibling = shard.join(format!("{hash}.bad-1"));
    fs::write(&part_sibling, b"part bytes").unwrap();
    fs::write(&bad_sibling, b"bad bytes").unwrap();

    // While another writer holds a shared claim, siblings stay untouched AND the hash stays queued
    // so retry sweeps the siblings once the claim releases.
    let claim = backup::hold_pool_share(&cfg).unwrap();
    purge::run(&cfg, &mut w.c, &purge::Target::Message(M.into()), "referenced siblings").unwrap();
    assert!(pooled.is_file(), "canonical pool file referenced by snapshot must remain");
    assert!(part_sibling.is_file(), "shared pool claim must prevent unlinking .part- siblings");
    assert!(bad_sibling.is_file(), "shared pool claim must prevent unlinking .bad- siblings");
    assert_eq!(
        purge::pool_owed(&w.c).unwrap(),
        vec![hash.clone()],
        "hash must stay queued while siblings exist and claim could not be taken"
    );

    drop(claim);
    purge::finish_if_pending(&cfg, &w.c);
    assert!(pooled.is_file(), "canonical pool file referenced by snapshot must still remain after sibling sweep");
    assert!(!part_sibling.exists(), ".part- sibling must be removed even when snapshot names the hash");
    assert!(!bad_sibling.exists(), ".bad- sibling must be removed even when snapshot names the hash");
    assert_pool_debt_after_cleanup(&w.c, &[&hash]);
}

/// E2a: a device invite's Link goes with its account — by `account_id`, and by the account's own
/// invites' code hash, even when the row names another account — and an op purge leaves it.
#[test]
fn a_device_link_goes_with_its_account_only() {
    let mut w = world();
    exec(
        &w.c,
        "INSERT INTO invite(code_hash,kind,account_id,created_by,created_at,expires_at,max_uses,uses)
         VALUES ('ic2','device',?1,'dev-a',0,9999999999999,1,0)",
        [A],
    );
    exec(
        &w.c,
        "INSERT INTO device_link(code_hash,account_id,link,link_kid,state,created_at)
         VALUES ('ic2',?1,'zqxalinktwo','AAAAAAAAAAAAAAAAAAAAAA','pending',0)",
        [B],
    );
    let links = |c: &Connection| -> i64 { c.query_row("SELECT count(*) FROM device_link", [], |r| r.get(0)).unwrap() };
    let t = target(Kind::Post, &w);
    purge::run(&w.cfg, &mut w.c, &t, "matrix").unwrap();
    assert_eq!(links(&w.c), 2, "an op purge leaves the account's Links");
    purge::run(&w.cfg, &mut w.c, &purge::Target::Account(A.into()), "matrix").unwrap();
    assert_eq!(links(&w.c), 0, "an account purge takes them, by account and by its invites' code hash");
}

/// E2a (ENCRYPTION §9.1): the account's sealed state is replayed from the roots the log still holds,
/// so purging its only root op leaves it plain (`sealed_at` NULL, `needs` empty) with no key rows.
#[test]
fn a_purged_root_leaves_the_account_unsealed() {
    let mut w = world();
    let alg: Value = serde_json::from_str(include_str!("../../../fixtures/keys/alg.json")).unwrap();
    exec(
        &w.c,
        "UPDATE device SET seal_key = ?2, seal_alg = 'p256', seal_sig = 'sig' WHERE id = 'dev-a'",
        params!["dev-a", alg["registered"]["seal_key"].as_str().unwrap()],
    );
    let mut root = alg["bases"]["key.root"].clone();
    root["self"]["by"] = json!(A);
    root["wraps"][0][0] = json!("device:dev-a");
    root["roster"][0][0] = json!("device:dev-a");
    let entity = new_id(NOW as u64, [222; 10]);
    let root_op = w.push(A, "key.root", &format!("account:{A}"), &entity, root);
    let sealed = |c: &Connection| -> (Option<i64>, String, i64) {
        c.query_row(
            "SELECT sealed_at, needs, (SELECT count(*) FROM key_root) + (SELECT count(*) FROM key_recovery)
             FROM account WHERE id = ?1",
            [A],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    };
    // a Link made after the root survives an unrelated purge, whose rebuild replays that root
    exec(&w.c, "UPDATE device_link SET state = 'pending' WHERE code_hash = 'ic'", []);
    let unrelated = target(Kind::Post, &w);
    purge::run(&w.cfg, &mut w.c, &unrelated, "matrix").unwrap();
    let state: String =
        w.c.query_row("SELECT state FROM device_link WHERE code_hash = 'ic'", [], |r| r.get(0)).unwrap();
    assert_eq!(state, "pending", "a purge's rebuild is no rotation");
    let before = sealed(&w.c);
    assert!(before.0.is_some() && before.1 == "[\"seal1\"]" && before.2 == 2, "sealed: {before:?}");
    purge::run(&w.cfg, &mut w.c, &purge::Target::Op(root_op.id), "matrix").unwrap();
    assert_eq!(sealed(&w.c), (None, "[]".to_string(), 0), "the purged root's account is plain again");
}
