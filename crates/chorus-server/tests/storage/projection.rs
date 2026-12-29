//! SQL projections equal the reference model (`chorus_core::model`), whatever order ops arrive in,
//! and `rebuild` reproduces them exactly.

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::model;
use chorus_core::op::Op;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::{db, ingest, oplog, project};
use rusqlite::Connection;
use serde_json::{Value, json};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn b10(&mut self) -> [u8; 10] {
        let a = self.next().to_le_bytes();
        let b = self.next().to_le_bytes();
        [a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], b[0], b[1]]
    }
}

const T: i64 = 1_790_000_000_000;

fn gen_ops(seed: u64, n: usize, acct_scope: &str, space_scope: &str) -> Vec<Op> {
    let mut r = Rng((seed * 2654435761) | 1);
    let members: Vec<String> = (0..4).map(|i| new_id(1, [i as u8 + 1; 10])).collect();
    let groups: Vec<String> = (0..2).map(|i| new_id(1, [i as u8 + 50; 10])).collect();
    let msgs: Vec<String> = (0..4).map(|i| new_id(1, [i as u8 + 90; 10])).collect();
    let mut front_ids: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for i in 0..n {
        let at = T + (r.below(100_000) as i64);
        let m = members[r.below(4)].clone();
        let id = new_id(at as u64, r.b10());
        let (kind, scope, entity, payload): (&str, &str, Option<String>, Value) = match r.below(16) {
            0 => ("member.create", acct_scope, Some(m), json!({"name": format!("n{i}"), "sigils": ["🌌"]})),
            1 | 2 => ("member.set", acct_scope, Some(m), json!({"name": format!("s{i}"), "color": "#aabbcc"})),
            3 => (["member.delete", "member.restore", "member.archive"][r.below(3)], acct_scope, Some(m), json!({})),
            4 => (
                "group.create",
                acct_scope,
                Some(groups[r.below(2)].clone()),
                json!({"name": "g", "kind": "subsystem", "parent_id": groups[r.below(2)]}),
            ),
            5 => (
                if r.below(2) == 0 { "group.add_member" } else { "group.remove_member" },
                acct_scope,
                Some(groups[r.below(2)].clone()),
                json!({"member_id": m}),
            ),
            6..=8 => {
                front_ids.push(id.clone());
                let p = match r.below(4) {
                    0 => json!({"entries": [{"subject_type": "member", "subject_id": m, "is_primary": true}]}),
                    1 => json!({"entry": {"subject_type": "member", "subject_id": m, "level": "cocon"}}),
                    2 => json!({"subject_type": "member", "subject_id": m}),
                    _ => json!({"target_op_id": front_ids[r.below(front_ids.len())]}),
                };
                let k = if p.get("entries").is_some() {
                    "front.switch"
                } else if p.get("entry").is_some() {
                    "front.add"
                } else if p.get("target_op_id").is_some() {
                    "front.retract"
                } else {
                    "front.remove"
                };
                (k, acct_scope, Some(id.clone()), p)
            }
            9 => (
                "message.send",
                space_scope,
                Some(msgs[r.below(4)].clone()),
                json!({"channel_id": "c", "authors": [m], "text": format!("hello {i}"), "entities": []}),
            ),
            // a message of its own (a rebuild writes runs of these together), with the rows beside
            // it: a mention, two speakers' segments, an attachment, a reply
            10 => {
                let other = members[r.below(4)].clone();
                let mut p = json!({"channel_id": "c", "authors": [m], "text": format!("hello {i}"), "entities": []});
                match r.below(5) {
                    0 => {
                        p["entities"] = json!([{"type": "mention", "offset": 0, "length": 5, "target_type": "member", "target_id": other}]);
                    }
                    1 if other != m => {
                        p["authors"] = json!([m, other]);
                        p["text"] = json!("A\nB");
                        p["segments"] = json!([
                            {"offset": 0, "length": 1, "authors": [m]},
                            {"offset": 2, "length": 1, "authors": [other]}
                        ]);
                    }
                    2 => p["attachments"] = json!([new_id(1, [i as u8; 10])]),
                    3 => p["reply_to"] = json!(msgs[r.below(4)]),
                    _ => {}
                }
                ("message.send", space_scope, Some(id.clone()), p)
            }
            11 => {
                let mid = msgs[r.below(4)].clone();
                (
                    "message.edit",
                    space_scope,
                    Some(mid.clone()),
                    json!({"message_id": mid, "text": format!("edit {i}"), "entities": []}),
                )
            }
            12 => (
                ["message.delete", "message.restore", "message.pin", "message.unpin"][r.below(4)],
                space_scope,
                Some(msgs[r.below(4)].clone()),
                json!({}),
            ),
            13 => {
                let mid = msgs[r.below(4)].clone();
                (
                    if r.below(2) == 0 { "reaction.add" } else { "reaction.remove" },
                    space_scope,
                    Some(mid.clone()),
                    json!({"target_type": "message", "target_id": mid, "emoji": "💜", "member_id": m}),
                )
            }
            14 => (
                "read.mark",
                space_scope,
                None,
                json!({"channel_id": "c", "message_id": msgs[r.below(4)], "message_at": r.below(1000), "reader_member_id": ""}),
            ),
            _ => ("field.set_value", acct_scope, None, json!({"member_id": m, "field_id": "f", "value": r.below(9)})),
        };
        out.push(Op {
            id,
            kind: kind.into(),
            v: 1,
            scope: scope.into(),
            entity_id: entity,
            hlc: Hlc::new(at as u64, (i % 60000) as u16, 1 + r.below(3) as u32),
            device_at: at,
            tz_offset_min: 60,
            mono: None,
            boot_id: None,
            time_source: TimeSource::User, // keep times exact so the model sees what SQL sees
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        });
    }
    out
}

fn setup() -> (Connection, String, String, String) {
    let mut c = db::open_memory().unwrap();
    db::migrate(&mut c).unwrap();
    let a = new_id(1, [200; 10]);
    c.execute("INSERT INTO account(id, kind, created_at) VALUES (?1, 'system', 0)", [&a]).unwrap();
    let acct = format!("account:{a}");
    let space = format!("space:{}", new_id(1, [201; 10]));
    chorus_server::access::scope::grant(&c, &a, &acct).unwrap();
    chorus_server::access::scope::grant(&c, &a, &space).unwrap();
    (c, a, acct, space)
}

#[test]
fn post_reply_link_survives_projection_rebuild() {
    let (mut c, account, scope, _) = setup();
    let member = new_id(1, [241; 10]);
    let parent = new_id(1, [242; 10]);
    let reply = new_id(1, [243; 10]);
    ingest::server_op(&c, &account, "post.create", &scope, Some(&parent),
        json!({"kind":"entry","authors":[member],"title":"Day","text":"Body","entities":[],"visibility":{"mode":"private"}}), T).unwrap();
    ingest::server_op(&c, &account, "post.create", &scope, Some(&reply),
        json!({"kind":"note","authors":[member],"text":"Reply","entities":[],"reply_to":parent,"visibility":{"mode":"private"}}), T + 1).unwrap();
    let target = |db: &Connection| -> Option<String> {
        db.query_row("SELECT reply_to_id FROM post WHERE id = ?1", [&reply], |r| r.get(0)).unwrap()
    };
    assert_eq!(target(&c), Some(parent.clone()));
    project::rebuild(&mut c).unwrap();
    assert_eq!(target(&c), Some(parent));
}

fn dump(c: &Connection, sql: &str) -> Vec<String> {
    let mut st = c.prepare(sql).unwrap();
    let n = st.column_count();
    let mut rows: Vec<String> = st
        .query_map([], |r| {
            let v: Vec<String> =
                (0..n).map(|i| format!("{:?}", r.get::<_, rusqlite::types::Value>(i).unwrap())).collect();
            Ok(v.join("|"))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    rows.sort();
    rows
}

const TABLES: &[&str] = &[
    "SELECT id, name, color, sigils, archived_at, deleted_at, clocks FROM member",
    "SELECT id, name, parent_id, effective_parent_id FROM member_group",
    "SELECT group_id, member_id, is_present FROM group_membership",
    "SELECT id, kind, occurred_at, resulting_front, retracted FROM switch",
    "SELECT id, subject_id, level, is_primary, start_at, end_at FROM front_interval",
    "SELECT id, text, deleted_at, pinned_at, revision_count FROM message",
    "SELECT message_id, member_id, position FROM message_author",
    "SELECT message_id, idx, offset_u16, length_u16, text FROM message_segment",
    "SELECT message_id, idx, member_id, position FROM message_segment_author",
    "SELECT source_type, source_id, target_type, target_id FROM mention",
    "SELECT owner_type, owner_id, attachment_id, position FROM item_attachment",
    "SELECT id, reply_to_id FROM message",
    "SELECT target_id, member_id, is_present FROM reaction",
    "SELECT channel_id, last_read_message_id, last_read_message_at FROM read_state",
    "SELECT member_id, field_id, value FROM field_value",
    // rowids follow insertion order, so compare the index by message id
    "SELECT m.id, f.text FROM message_fts f JOIN message m ON m.rowid = f.rowid",
];

#[test]
fn message_attachment_links_survive_out_of_order_delivery_and_rebuild() {
    let (mut c, account, _, scope) = setup();
    let attachment = new_id(1, [71; 10]);
    let message = new_id(1, [72; 10]);
    let session = ingest::Session {
        caps: Vec::new(),
        account_id: account,
        device_id: "d".into(),
        sample: ClockSample { server_time: T, mono: None, boot_id: None, offset_ms: 0 },
    };
    for (i, (kind, entity, payload)) in [
        (
            "message.send",
            message.as_str(),
            json!({"channel_id":"c", "authors":[], "text":"", "entities":[], "attachments":[attachment]}),
        ),
        (
            "attachment.create",
            attachment.as_str(),
            json!({"blob_hash":"0".repeat(64), "filename":"a.png", "mime":"image/png", "size":1}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let op = Op {
            id: new_id((T + i as i64) as u64, [i as u8 + 41; 10]),
            kind: kind.into(),
            v: 1,
            scope: scope.clone(),
            entity_id: Some(entity.into()),
            hlc: Hlc::new((T + i as i64) as u64, 0, 1),
            device_at: T + i as i64,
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
            unit: Vec::new(),
        };
        let (ack, _) = ingest::accept(&c, &session, op, T + i as i64, false).unwrap();
        assert!(ack.error.is_none(), "{:?}", ack.error);
    }
    let sql = "SELECT owner_type, owner_id, attachment_id, position FROM item_attachment";
    let before = dump(&c, sql);
    assert_eq!(before.len(), 1);
    assert!(before[0].contains(&attachment));
    project::rebuild(&mut c).unwrap();
    assert_eq!(dump(&c, sql), before);
}

#[test]
fn sql_matches_model_and_rebuild_is_identical() {
    for seed in 1..=40u64 {
        let (mut c, a, acct, space) = setup();
        let mut ops = gen_ops(seed, 150, &acct, &space);
        // arrive in a scrambled order
        let mut r = Rng(seed | 7);
        for i in (1..ops.len()).rev() {
            ops.swap(i, r.below(i + 1));
        }
        let s = ingest::Session {
            caps: Vec::new(),
            account_id: a.clone(),
            device_id: "d".into(),
            sample: ClockSample { server_time: T, mono: None, boot_id: None, offset_ms: 0 },
        };
        for o in ops {
            let tx = c.transaction().unwrap();
            let (res, _) = ingest::accept(&tx, &s, o, T + 200_000, false).unwrap();
            assert!(res.error.is_none(), "seed {seed}: {:?}", res.error);
            tx.commit().unwrap();
        }
        // model over the stamped log
        let log = oplog::scope_after(&c, &acct, 0, 100_000).unwrap();
        let log_space = oplog::scope_after(&c, &space, 0, 100_000).unwrap();
        let all: Vec<Op> = log.iter().chain(log_space.iter()).cloned().collect();
        let m = model::project(all.iter());
        // members: every existing model row is in SQL with the same fields
        for (id, row) in m.rows.get("member").into_iter().flatten().filter(|(_, r)| r.exists) {
            let (name, deleted, color, clocks): (Option<String>, Option<i64>, Option<String>, String) = c
                .query_row("SELECT name, deleted_at, color, clocks FROM member WHERE id = ?1", [id], |x| {
                    Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?))
                })
                .unwrap();
            // `.set` is applied in place (project.rs set_in_place): same fields and clocks as the model
            assert_eq!(
                color.as_deref(),
                row.fields.get("color").and_then(Value::as_str),
                "seed {seed} member {id} color"
            );
            assert_eq!(
                serde_json::from_str::<Value>(&clocks).unwrap(),
                row.clocks.to_json(),
                "seed {seed} member {id} clocks"
            );
            assert_eq!(name.as_deref(), row.fields.get("name").and_then(Value::as_str), "seed {seed} member {id}");
            assert_eq!(
                deleted,
                row.fields.get("deleted_at").and_then(Value::as_i64),
                "seed {seed} member {id} deleted_at"
            );
        }
        let sql_members: i64 = c.query_row("SELECT count(*) FROM member", [], |x| x.get(0)).unwrap();
        let model_members = m.rows.get("member").map(|t| t.values().filter(|r| r.exists).count()).unwrap_or(0);
        assert_eq!(sql_members as usize, model_members, "seed {seed}");
        // messages
        for (id, row) in m.rows.get("message").into_iter().flatten().filter(|(_, r)| r.exists) {
            let (text, pinned, revs): (String, Option<i64>, i64) = c
                .query_row("SELECT text, pinned_at, revision_count FROM message WHERE id = ?1", [id], |x| {
                    Ok((x.get(0)?, x.get(1)?, x.get(2)?))
                })
                .unwrap();
            assert_eq!(Some(text.as_str()), row.fields.get("text").and_then(Value::as_str), "seed {seed}");
            assert_eq!(pinned, row.fields.get("pinned_at").and_then(Value::as_i64), "seed {seed}");
            assert_eq!(revs, i64::from(row.edits) + 1, "seed {seed}");
        }
        // front intervals equal the fold
        let fold = m.fronts.get(&a).cloned().unwrap_or_default();
        let mut want: Vec<String> =
            fold.intervals.iter().map(|i| format!("{}|{}|{:?}", i.id, i.start_at, i.end_at)).collect();
        want.sort();
        let mut got: Vec<String> = dump(&c, "SELECT id, start_at, end_at FROM front_interval")
            .into_iter()
            .map(|r| {
                let p: Vec<&str> = r.split('|').collect();
                let text = |s: &str| s.trim_start_matches("Text(\"").trim_end_matches("\")").to_string();
                let int = |s: &str| s.trim_start_matches("Integer(").trim_end_matches(')').to_string();
                let end = if p[2] == "Null" { "None".to_string() } else { format!("Some({})", int(p[2])) };
                format!("{}|{}|{}", text(p[0]), int(p[1]), end)
            })
            .collect();
        got.sort();
        assert_eq!(got, want, "seed {seed}: front intervals");

        // rebuild reproduces every table exactly
        let before: Vec<Vec<String>> = TABLES.iter().map(|q| dump(&c, q)).collect();
        project::rebuild(&mut c).unwrap();
        let after: Vec<Vec<String>> = TABLES.iter().map(|q| dump(&c, q)).collect();
        for (i, q) in TABLES.iter().enumerate() {
            assert_eq!(before[i], after[i], "seed {seed}: rebuild differs for {q}");
        }
    }
}

/// A rebuild of a database file reads the log on a second thread, drops the message indexes and
/// the search index while it replays, and makes them again: same rows, same schema, search works.
#[test]
fn a_file_rebuild_is_identical_and_keeps_its_indexes() {
    let path = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "projection-file-{}-{:x}.db",
        std::process::id(),
        T
    ));
    let (mut c, a, acct, space) = {
        let mut c = db::open(&path).unwrap();
        db::migrate(&mut c).unwrap();
        let a = new_id(1, [200; 10]);
        c.execute("INSERT INTO account(id, kind, created_at) VALUES (?1, 'system', 0)", [&a]).unwrap();
        let acct = format!("account:{a}");
        let space = format!("space:{}", new_id(1, [201; 10]));
        chorus_server::access::scope::grant(&c, &a, &acct).unwrap();
        chorus_server::access::scope::grant(&c, &a, &space).unwrap();
        (c, a, acct, space)
    };
    let s = ingest::Session {
        caps: Vec::new(),
        account_id: a,
        device_id: "d".into(),
        sample: ClockSample { server_time: T, mono: None, boot_id: None, offset_ms: 0 },
    };
    for seed in 1..=3u64 {
        let tx = c.transaction().unwrap();
        for o in gen_ops(seed, 400, &acct, &space) {
            let (res, _) = ingest::accept(&tx, &s, o, T + 200_000, false).unwrap();
            assert!(res.error.is_none(), "seed {seed}: {:?}", res.error);
        }
        tx.commit().unwrap();
    }
    let schema = |c: &Connection| dump(c, "SELECT type, name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'");
    let before: Vec<Vec<String>> = TABLES.iter().map(|q| dump(&c, q)).collect();
    let before_schema = schema(&c);
    assert!(!before[5].is_empty() && !before[TABLES.len() - 1].is_empty(), "messages and their search index");
    for (i, what) in [(7, "segments"), (8, "segment authors"), (9, "mentions"), (10, "attachments")] {
        assert!(!before[i].is_empty(), "the rebuild has {what} to write");
    }
    project::rebuild(&mut c).unwrap();
    for (i, q) in TABLES.iter().enumerate() {
        assert_eq!(before[i], dump(&c, q), "rebuild differs for {q}");
    }
    assert_eq!(before_schema, schema(&c), "the same tables and indexes afterwards");
    let word: String = c
        .query_row("SELECT text FROM message WHERE deleted_at IS NULL AND text <> '' LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let word = word.split_whitespace().next().unwrap().trim_matches(|ch: char| !ch.is_alphanumeric()).to_string();
    let hits: i64 = c
        .query_row("SELECT count(*) FROM message_fts WHERE message_fts MATCH ?1", [format!("\"{word}\"")], |r| r.get(0))
        .unwrap();
    assert!(hits > 0, "search finds {word:?} after the rebuild");
    drop(c);
    for ext in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
    }
}

/// R19: `rebuild` builds into a fresh file and swaps it in; the result must equal an in-place
/// rebuild table for table (the same exceptions as restore's check: daily totals and review
/// stamps depend on when they ran), keep the schema, and refuse while the database is open
/// elsewhere (a running server).
#[test]
fn a_swapped_rebuild_equals_an_in_place_one() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "rebuild-swap-{}-{:x}",
        std::process::id(),
        T
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (a_path, b_path) = (dir.join("a.db"), dir.join("b.db"));
    {
        let mut c = db::open(&a_path).unwrap();
        db::migrate(&mut c).unwrap();
        let a = new_id(1, [200; 10]);
        c.execute("INSERT INTO account(id, kind, created_at) VALUES (?1, 'system', 0)", [&a]).unwrap();
        let acct = format!("account:{a}");
        let space = format!("space:{}", new_id(1, [201; 10]));
        chorus_server::access::scope::grant(&c, &a, &acct).unwrap();
        chorus_server::access::scope::grant(&c, &a, &space).unwrap();
        let s = ingest::Session {
            caps: Vec::new(),
            account_id: a,
            device_id: "d".into(),
            sample: ClockSample { server_time: T, mono: None, boot_id: None, offset_ms: 0 },
        };
        for seed in 1..=3u64 {
            let tx = c.transaction().unwrap();
            for o in gen_ops(seed, 400, &acct, &space) {
                let (res, _) = ingest::accept(&tx, &s, o, T + 200_000, false).unwrap();
                assert!(res.error.is_none(), "seed {seed}: {:?}", res.error);
            }
            tx.commit().unwrap();
        }
        db::backup_to(&c, &b_path).unwrap();
    }
    // refused while something else has it open
    let other = db::open(&b_path).unwrap();
    let _: i64 = other.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
    let err = project::rebuild_swap(&b_path).unwrap_err().to_string();
    assert!(err.contains("in use"), "{err}");
    drop(other);

    let mut a = db::open(&a_path).unwrap();
    let n_in_place = project::rebuild(&mut a).unwrap();
    let n_swapped = project::rebuild_swap(&b_path).unwrap();
    assert_eq!(n_in_place, n_swapped);
    let leftovers: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("b.db") && n != "b.db")
        .collect();
    assert!(leftovers.is_empty(), "nothing left beside it: {leftovers:?}");
    let b = db::open(&b_path).unwrap();
    let mode: String = b.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
    assert_eq!(mode, "wal");
    let check: String = b.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
    assert_eq!(check, "ok");
    let schema = |c: &Connection| dump(c, "SELECT type, name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'");
    assert_eq!(schema(&a), schema(&b), "the same tables and indexes");
    let tables: Vec<String> = a
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND sql NOT LIKE 'CREATE VIRTUAL%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(tables.len() > 40, "{tables:?}");
    for table in &tables {
        let cols = match table.as_str() {
            "front_daily" => continue,
            "front_review" => "id, account_id, switch_a, switch_b, resolution, resolved_at",
            // ACCESS-0 (D-448): a rebuild rotates the identity-cache generation token, so the two
            // copies legitimately hold different random tokens; every other meta row is a counter.
            "server_meta" => "key, CASE WHEN key = 'generation' THEN '' ELSE value END",
            _ => "*",
        };
        let q = format!("SELECT {cols} FROM \"{table}\"");
        assert_eq!(dump(&a, &q), dump(&b, &q), "{table} differs");
    }
    let q = "SELECT m.id, f.text FROM message_fts f JOIN message m ON m.rowid = f.rowid";
    assert_eq!(dump(&a, q), dump(&b, q), "the search index too");
    drop((a, b));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Neon r2 finding 5: a v35 database can lack `server_meta.generation` (before this fix the token was
/// written after the migration's commit). `rebuild_swap` migrates its fresh file — which writes the
/// token — and copies the source's `server_meta` rows as they are, so the rebuilt file legitimately
/// has one more row than the source. That must not trip the "lost rows in the rebuild" check, and
/// the swapped-in database must carry a token.
#[test]
fn a_swapped_rebuild_tolerates_a_database_without_a_generation_token() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "rebuild-swap-no-generation-{}-{:x}",
        std::process::id(),
        T
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("g.db");
    {
        let mut c = db::open(&path).unwrap();
        db::migrate(&mut c).unwrap();
        c.execute("DELETE FROM server_meta WHERE key = 'generation'", []).unwrap();
        assert!(db::generation(&c).unwrap().is_empty(), "the source has no token");
    }
    project::rebuild_swap(&path).unwrap();
    let c = db::open(&path).unwrap();
    assert_eq!(db::generation(&c).unwrap().len(), 32, "the swapped-in database carries a token");
    drop(c);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn thread_reverse_link_survives_arrival_order_and_rebuild() {
    let (mut c, account, _, scope) = setup();
    let space_id = scope.strip_prefix("space:").unwrap();
    let channel = new_id(1, [211; 10]);
    let parent = new_id(1, [212; 10]);
    let later_parent = new_id(1, [213; 10]);
    let author = new_id(1, [214; 10]);
    let link = |db: &Connection, id: &str| -> Option<String> {
        db.query_row("SELECT thread_channel_id FROM message WHERE id = ?1", [id], |r| r.get(0)).unwrap()
    };

    ingest::server_op(
        &c,
        &account,
        "space.create",
        &scope,
        Some(space_id),
        json!({"kind":"internal","name":"Home"}),
        T,
    )
    .unwrap();
    ingest::server_op(
        &c,
        &account,
        "channel.create",
        &scope,
        Some(&channel),
        json!({"space_id":space_id,"kind":"text","name":"general"}),
        T + 1,
    )
    .unwrap();
    // The thread can arrive before its parent message. Reusing the parent's UUID makes a
    // concurrent Start thread action converge on one channel across devices. Live, a thread on a
    // parent the server has not seen is held (ACCESS.md §2.3), so this one reaches the log ahead
    // of its parent the way already-accepted history does: in a restore replay.
    chorus_server::reconcile::start(&c, T + 2).unwrap();
    let early = Op {
        id: new_id(1, [215; 10]),
        kind: "channel.create".into(),
        v: 1,
        scope: scope.clone(),
        entity_id: Some(parent.clone()),
        hlc: Hlc::new((T + 2) as u64, 0, 1),
        device_at: T + 2,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"space_id":space_id,"kind":"thread","name":"Thread","parent_message_id":parent}),
        seq: None,
        account_id: Some(account.clone()),
        device_id: None,
        occurred_at: Some(T + 2),
        received_at: None,
        unit: Vec::new(),
    };
    let s = ingest::Session {
        caps: Vec::new(),
        account_id: account.clone(),
        device_id: "phone".into(),
        sample: ClockSample { server_time: T + 2, mono: None, boot_id: None, offset_ms: 0 },
    };
    let (ack, stored) = ingest::accept(&c, &s, early, T + 2, true).unwrap();
    assert!(stored.is_some(), "a restore replays the early thread: {ack:?}");
    ingest::server_op(
        &c,
        &account,
        "message.send",
        &scope,
        Some(&parent),
        json!({"channel_id":channel,"authors":[author],"text":"parent","entities":[]}),
        T + 3,
    )
    .unwrap();
    assert_eq!(link(&c, &parent), Some(parent.clone()));

    ingest::server_op(
        &c,
        &account,
        "message.send",
        &scope,
        Some(&later_parent),
        json!({"channel_id":channel,"authors":[author],"text":"later","entities":[]}),
        T + 4,
    )
    .unwrap();
    assert_eq!(link(&c, &later_parent), None);
    ingest::server_op(
        &c,
        &account,
        "channel.create",
        &scope,
        Some(&later_parent),
        json!({"space_id":space_id,"kind":"thread","name":"Thread","parent_message_id":later_parent}),
        T + 5,
    )
    .unwrap();
    assert_eq!(link(&c, &later_parent), Some(later_parent.clone()));

    ingest::server_op(&c, &account, "channel.archive", &scope, Some(&parent), json!({}), T + 6).unwrap();
    assert_eq!(link(&c, &parent), None);
    ingest::server_op(&c, &account, "channel.unarchive", &scope, Some(&parent), json!({}), T + 7).unwrap();
    assert_eq!(link(&c, &parent), Some(parent.clone()));

    project::rebuild(&mut c).unwrap();
    assert_eq!(link(&c, &parent), Some(parent));
    assert_eq!(link(&c, &later_parent), Some(later_parent));
}

#[test]
fn editing_segmented_message_updates_text_and_attribution() {
    let (mut c, account, _, scope) = setup();
    let message = new_id(1, [221; 10]);
    let first = new_id(1, [222; 10]);
    let second = new_id(1, [223; 10]);
    ingest::server_op(
        &c,
        &account,
        "message.send",
        &scope,
        Some(&message),
        json!({"channel_id":"c","authors":[first,second],"text":"A\nB","entities":[],"segments":[
            {"offset":0,"length":1,"authors":[first]},
            {"offset":2,"length":1,"authors":[second]}
        ]}),
        T,
    )
    .unwrap();
    ingest::server_op(
        &c,
        &account,
        "message.edit",
        &scope,
        Some(&message),
        json!({"message_id":message,"text":"A😀!\nB?","entities":[],"segments":[
            {"offset":0,"length":4,"authors":[first]},
            {"offset":5,"length":2,"authors":[second]}
        ]}),
        T + 1,
    )
    .unwrap();
    let query = "SELECT s.idx, s.offset_u16, s.length_u16, s.text, a.member_id FROM message_segment s \
                 JOIN message_segment_author a ON a.message_id = s.message_id AND a.idx = s.idx \
                 WHERE s.message_id = ?1 ORDER BY s.idx";
    let rows = |db: &Connection| {
        db.prepare(query)
            .unwrap()
            .query_map([&message], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let expected = vec![(0, 0, 4, "A😀!".to_string(), first), (1, 5, 2, "B?".to_string(), second)];
    assert_eq!(rows(&c), expected);
    project::rebuild(&mut c).unwrap();
    assert_eq!(rows(&c), expected);
}

#[test]
fn selection_snapshots_survive_projection_rebuild() {
    let (mut c, account, _, scope) = setup();
    let source = new_id(1, [231; 10]);
    let quote_id = new_id(1, [232; 10]);
    let forward_id = new_id(1, [233; 10]);
    let author = new_id(1, [234; 10]);
    let item = json!({
        "message_id": source, "channel_name": "general", "authors": [author],
        "text": "part", "entities": [], "offset": 2, "length": 4, "occurred_at": T
    });
    ingest::server_op(
        &c,
        &account,
        "message.send",
        &scope,
        Some(&quote_id),
        json!({"channel_id":"c","authors":[author],"text":"see this","entities":[],"quote":{"items":[item]}}),
        T,
    )
    .unwrap();
    ingest::server_op(
        &c,
        &account,
        "message.forward",
        &scope,
        Some(&forward_id),
        json!({"channel_id":"c","authors":[author],"text":"","entities":[],
            "forward_of_id":source,"forward_snapshot":[item]}),
        T + 1,
    )
    .unwrap();
    let read = |db: &Connection, id: &str, col: &str| -> serde_json::Value {
        let raw: String =
            db.query_row(&format!("SELECT {col} FROM message WHERE id = ?1"), [id], |r| r.get(0)).unwrap();
        serde_json::from_str(&raw).unwrap()
    };
    assert_eq!(read(&c, &quote_id, "quote"), json!({"items":[item]}));
    assert_eq!(read(&c, &forward_id, "forward_snapshot"), json!([item]));
    project::rebuild(&mut c).unwrap();
    assert_eq!(read(&c, &quote_id, "quote"), json!({"items":[item]}));
    assert_eq!(read(&c, &forward_id, "forward_snapshot"), json!([item]));
}

/// Live switches in time order take the one-step path (project.rs `append_front`). Whatever mix of
/// devices, offsets, retracts and amends comes along, the tables equal what refolding on every
/// op gives, and switches, intervals and daily totals equal one final refold.
#[test]
fn in_order_switches_match_refolding() {
    const FRONT_TABLES: &[&str] = &[
        "SELECT id, kind, occurred_at, tz_offset_min, device_id, entries, resulting_front, note, retracted, amended FROM switch",
        "SELECT id, subject_type, subject_id, level, is_primary, position, start_at, end_at, start_switch_id, end_switch_id, start_tz_offset_min FROM front_interval",
        "SELECT day, subject_type, subject_id, level, seconds, as_primary_seconds FROM front_daily",
        // cards are never withdrawn, so these compare against refolding on every op only
        "SELECT id, switch_a, switch_b FROM front_review",
    ];
    for seed in 1..=30u64 {
        let mut r = Rng((seed * 0x9E37_79B9) | 1);
        let members: Vec<String> = (0..5).map(|i| new_id(1, [i as u8 + 1; 10])).collect();
        let mut at = T - 40 * 86_400_000;
        let mut switches: Vec<String> = Vec::new();
        let mut tz = 60;
        let steps = 60 + r.below(60);
        let mut ops: Vec<(Op, &str)> = Vec::new();
        for i in 0..steps {
            // minutes to a couple of days apart; sometimes the same instant
            at += [0, 60_000, 3_600_000, 20 * 3_600_000, 50 * 3_600_000][r.below(5)] as i64;
            if r.below(15) == 0 {
                tz = [60, 120, -300][r.below(3)];
            }
            let m = |r: &mut Rng| members[r.below(5)].clone();
            let level = |r: &mut Rng| ["front", "cocon", "present"][r.below(3)];
            let id = new_id(at as u64, r.b10());
            // the last op empties the front, so daily totals don't depend on the clock
            let pick = if i + 1 == steps { 99 } else { r.below(12) };
            let (kind, payload) = match pick {
                99 => ("front.switch", json!({"entries": []})),
                0..=3 => {
                    let n = r.below(3);
                    let entries: Vec<Value> = (0..n)
                        .map(|k| json!({"subject_type": "member", "subject_id": m(&mut r), "level": level(&mut r), "is_primary": k == 0}))
                        .collect();
                    ("front.switch", json!({"entries": entries}))
                }
                4 | 5 => (
                    "front.add",
                    json!({"entry": {"subject_type": "member", "subject_id": m(&mut r), "level": level(&mut r)}}),
                ),
                6 => ("front.remove", json!({"subject_type": "member", "subject_id": m(&mut r)})),
                7 => {
                    ("front.update", json!({"subject_type": "member", "subject_id": m(&mut r), "level": level(&mut r)}))
                }
                8 if !switches.is_empty() => {
                    ("front.retract", json!({"target_op_id": switches[r.below(switches.len())]}))
                }
                9 if !switches.is_empty() => {
                    ("front.unretract", json!({"target_op_id": switches[r.below(switches.len())]}))
                }
                10 if !switches.is_empty() => (
                    "front.amend",
                    json!({"target_op_id": switches[r.below(switches.len())], "occurred_at": at - r.below(90_000_000) as i64}),
                ),
                _ => (
                    "front.switch",
                    json!({"entries": [{"subject_type": "member", "subject_id": m(&mut r), "is_primary": true}]}),
                ),
            };
            if matches!(kind, "front.switch" | "front.add" | "front.remove" | "front.update") {
                switches.push(id.clone());
            }
            let o = Op {
                id,
                kind: kind.into(),
                v: 1,
                scope: String::new(),
                entity_id: Some(new_id(at as u64, r.b10())),
                hlc: Hlc::new(at as u64, i as u16, 1 + r.below(2) as u32),
                device_at: at,
                tz_offset_min: tz,
                mono: None,
                boot_id: None,
                time_source: TimeSource::User,
                seen_seq: r.below(i + 1) as i64,
                member_id: None,
                payload,
                seq: None,
                account_id: None,
                device_id: None,
                occurred_at: None,
                received_at: None,
                unit: Vec::new(),
            };
            // two devices, so concurrent switches make review cards
            ops.push((o, if r.below(2) == 0 { "d1" } else { "d2" }));
        }

        let run = |fast: bool| -> (Connection, String) {
            project::set_front_fast_path(fast);
            let (c, a, acct, _) = setup();
            let mut c = c;
            for (o, dev) in &ops {
                let mut o = o.clone();
                o.scope = acct.clone();
                let s = ingest::Session {
                    caps: Vec::new(),
                    account_id: a.clone(),
                    device_id: (*dev).into(),
                    sample: ClockSample { server_time: o.device_at, mono: None, boot_id: None, offset_ms: 0 },
                };
                let now = o.device_at + 1000;
                let tx = c.transaction().unwrap();
                let (res, _) = ingest::accept(&tx, &s, o, now, false).unwrap();
                assert!(res.error.is_none(), "seed {seed}: {:?}", res.error);
                tx.commit().unwrap();
            }
            project::set_front_fast_path(true);
            (c, acct)
        };
        let (fast, acct) = run(true);
        let (slow, _) = run(false);
        for q in FRONT_TABLES {
            assert_eq!(dump(&fast, q), dump(&slow, q), "seed {seed}: {q}");
        }
        let live: Vec<Vec<String>> = FRONT_TABLES.iter().map(|q| dump(&fast, q)).collect();
        // a rebuild replays the same order, writing daily totals once at the end
        let mut fast = fast;
        project::rebuild(&mut fast).unwrap();
        for (i, q) in FRONT_TABLES.iter().enumerate() {
            assert_eq!(live[i], dump(&fast, q), "seed {seed}: rebuild, {q}");
        }
        project::account_front(&fast, &acct).unwrap();
        for (i, q) in FRONT_TABLES[..3].iter().enumerate() {
            assert_eq!(live[i], dump(&fast, q), "seed {seed}: final refold, {q}");
        }
        let days: i64 = fast.query_row("SELECT count(*) FROM front_daily", [], |x| x.get(0)).unwrap();
        assert!(days > 0, "seed {seed}: daily totals were written");
    }
}

/// Read states are kept one op at a time (a running best mark, rescans on a newer manual set);
/// in any arrival order they equal the model's, and a rebuild reproduces them.
#[test]
fn read_states_match_the_model_in_any_order() {
    for seed in 1..=40u64 {
        let (mut c, a, acct, space) = setup();
        let mut r = Rng((seed * 0x2545_F491) | 1);
        let mut ops: Vec<Op> = Vec::new();
        for i in 0..80 {
            let at = T + r.below(1_000_000) as i64;
            let kind = if r.below(6) == 0 { "read.set" } else { "read.mark" };
            let channel = ["c1", "c2"][r.below(2)];
            let reader = ["", "kai"][r.below(2)];
            let message = format!("m{}", r.below(6));
            let message_at = r.below(6) as i64 * 1000;
            ops.push(Op {
                id: new_id(at as u64, r.b10()),
                kind: kind.into(),
                v: 1,
                scope: space.clone(),
                entity_id: None,
                hlc: Hlc::new(at as u64, i as u16, 1 + r.below(3) as u32),
                device_at: at,
                tz_offset_min: 0,
                mono: None,
                boot_id: None,
                time_source: TimeSource::User,
                seen_seq: 0,
                member_id: None,
                payload: json!({
                    "channel_id": channel,
                    "message_id": message,
                    "message_at": message_at,
                    "reader_member_id": reader,
                }),
                seq: None,
                account_id: None,
                device_id: None,
                occurred_at: None,
                received_at: None,
                unit: Vec::new(),
            });
        }
        let s = ingest::Session {
            caps: Vec::new(),
            account_id: a.clone(),
            device_id: "d".into(),
            sample: ClockSample { server_time: T, mono: None, boot_id: None, offset_ms: 0 },
        };
        for (i, o) in ops.into_iter().enumerate() {
            if i == 40 {
                // halfway, the rows look like ones written before migration 0004
                c.execute(
                    "UPDATE read_state SET state_ok = 0, mark_at = NULL, mark_id = NULL, mark_hlc = NULL,
                       set_at = NULL, set_id = NULL, set_hlc = NULL",
                    [],
                )
                .unwrap();
            }
            let tx = c.transaction().unwrap();
            let (res, _) = ingest::accept(&tx, &s, o, T + 2_000_000, false).unwrap();
            assert!(res.error.is_none(), "seed {seed}: {:?}", res.error);
            tx.commit().unwrap();
        }
        let log = oplog::scope_after(&c, &space, 0, 100_000).unwrap();
        let m = model::project(log.iter());
        let mut want: Vec<String> = m
            .rows
            .get("read_state")
            .into_iter()
            .flatten()
            .map(|(k, row)| {
                format!(
                    "{k}|{}|{}",
                    row.fields["last_read_message_id"].as_str().unwrap(),
                    row.fields["last_read_message_at"]
                )
            })
            .collect();
        want.sort();
        let q = "SELECT channel_id || '|' || account_id || '|' || reader_member_id || '|' || last_read_message_id || '|' || last_read_message_at FROM read_state";
        let got: Vec<String> = dump(&c, q)
            .into_iter()
            .map(|s| s.trim_start_matches("Text(\"").trim_end_matches("\")").to_string())
            .collect();
        assert_eq!(got, want, "seed {seed}");
        let _ = acct;
        project::rebuild(&mut c).unwrap();
        let rebuilt: Vec<String> = dump(&c, q)
            .into_iter()
            .map(|s| s.trim_start_matches("Text(\"").trim_end_matches("\")").to_string())
            .collect();
        assert_eq!(rebuilt, want, "seed {seed}: rebuild");
    }
}

#[test]
fn read_state_rescan_fails_if_an_existing_op_cannot_be_read() {
    let (mut c, account, _, space) = setup();
    let first = ingest::server_op(
        &c,
        &account,
        "read.mark",
        &space,
        None,
        json!({"channel_id":"c", "message_id":"m1", "message_at":100, "reader_member_id":""}),
        T,
    )
    .unwrap();
    let position = |c: &Connection| -> (String, i64) {
        c.query_row(
            "SELECT last_read_message_id, last_read_message_at FROM read_state WHERE channel_id = 'c'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    };
    let before = position(&c);
    c.execute("UPDATE op SET device_at = 'invalid' WHERE id = ?1", [&first.id]).unwrap();

    let tx = c.transaction().unwrap();
    let result = ingest::server_op(
        &tx,
        &account,
        "read.set",
        &space,
        None,
        json!({"channel_id":"c", "message_id":"m2", "message_at":200, "reader_member_id":""}),
        T + 1,
    );
    let error = result.unwrap_err();
    assert!(format!("{error:#}").contains("device_at"), "unexpected rescan error: {error:#}");
    drop(tx);
    assert_eq!(position(&c), before);
}

/// A member whose role was changed stays in the space after a rebuild (found by
/// `ingest_fuzz.rs`: the membership set counted `space.set_role` as a leave, so a rebuild or a
/// restore removed everyone whose role had ever been changed, and their access with it).
#[test]
fn a_role_change_survives_a_rebuild() {
    let (mut c, owner, _, scope) = setup();
    let space = scope.strip_prefix("space:").unwrap().to_string();
    let friend = new_id(1, [202; 10]);
    c.execute("INSERT INTO account(id, kind, created_at) VALUES (?1, 'person', 0)", [&friend]).unwrap();
    ingest::server_op(
        &c,
        &owner,
        "space.create",
        &scope,
        Some(&space),
        json!({"kind": "shared", "name": "Book club"}),
        T,
    )
    .unwrap();
    ingest::server_op(&c, &owner, "space.join", &scope, Some(&space), json!({"account_id": owner}), T + 1).unwrap();
    ingest::server_op(&c, &owner, "space.join", &scope, Some(&space), json!({"account_id": friend}), T + 2).unwrap();
    ingest::server_op(
        &c,
        &owner,
        "space.set_role",
        &scope,
        Some(&space),
        json!({"account_id": friend, "role": "read_only"}),
        T + 3,
    )
    .unwrap();
    let state = |db: &Connection| -> (bool, String, bool) {
        let (present, role) = db
            .query_row(
                "SELECT is_present, role FROM space_member WHERE space_id = ?1 AND account_id = ?2",
                [&space, &friend],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, String>(1)?)),
            )
            .unwrap();
        (present, role, chorus_server::access::scope::can_access(db, &friend, &scope).unwrap())
    };
    assert_eq!(state(&c), (true, "read_only".into(), true));
    project::rebuild(&mut c).unwrap();
    assert_eq!(state(&c), (true, "read_only".into(), true), "the rebuild kept the member, the role and the access");
}

/// The live projector's write path for one op with a clock of our choosing (an offline device's
/// old write arriving late is the shape that used to depend on arrival order).
#[allow(clippy::too_many_arguments)]
fn accept_at(
    c: &Connection,
    account: &str,
    id: &str,
    kind: &str,
    scope: &str,
    entity: Option<&str>,
    payload: Value,
    hlc: Hlc,
    at: i64,
) -> Op {
    let o = Op {
        id: id.into(),
        kind: kind.into(),
        v: 1,
        scope: scope.into(),
        entity_id: entity.map(str::to_string),
        hlc,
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
        unit: Vec::new(),
    };
    let s = ingest::Session {
        caps: Vec::new(),
        account_id: account.into(),
        device_id: "phone".into(),
        sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
    };
    let (ack, new) = ingest::accept(c, &s, o, at, false).unwrap();
    assert!(ack.error.is_none(), "{kind}: {:?}", ack.error);
    new.expect("accepted").op
}

/// The live row and the winner pair it keeps for the three special fields.
fn live_winner(
    c: &Connection,
    kind: &str,
    space: &str,
    friend: &str,
    pm: &str,
    post: &str,
) -> (Value, Option<String>, Option<String>) {
    let read = |r: &rusqlite::Row| -> rusqlite::Result<(String, Option<String>, Option<String>)> {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    };
    let (value, hlc, id) = match kind {
        "space.set_roles" => {
            c.query_row("SELECT roles, roles_hlc, roles_op FROM space WHERE id = ?1", [space], read).unwrap()
        }
        "space.set_role" => c
            .query_row(
                "SELECT role, role_hlc, role_op FROM space_member WHERE space_id = ?1 AND account_id = ?2",
                [space, friend],
                read,
            )
            .unwrap(),
        _ => c
            .query_row(
                "SELECT sort_key, sort_hlc, sort_op FROM highlight WHERE profile_member_id = ?1 AND post_id = ?2",
                [pm, post],
                read,
            )
            .unwrap(),
    };
    (
        match kind {
            // `roles` is stored as JSON; the other two are plain strings.
            "space.set_roles" => serde_json::from_str::<Value>(&value).unwrap(),
            _ => Value::String(value),
        },
        hlc,
        id,
    )
}

/// The same field as the core fold (`chorus_core::model`) writes it; this is what a rebuild and
/// every client's refold compute.
fn folded(p: &model::Projection, kind: &str, space: &str, friend: &str, pm: &str, post: &str) -> Value {
    match kind {
        "space.set_roles" => p.row("space", space).unwrap().fields["roles"].clone(),
        "space.set_role" => p.row("space_member", &format!("{space}|{friend}")).unwrap().fields["role"].clone(),
        _ => p.row("highlight_order", &format!("{pm}|{post}")).unwrap().fields["sort_key"].clone(),
    }
}

fn equal_clock_case(kind: &str, flip: bool, low_first: bool) {
    let (mut c, account, acct_scope, space_scope) = setup();
    let space = space_scope.strip_prefix("space:").unwrap().to_string();
    let friend = new_id(1, [210; 10]);
    let pm = new_id(1, [211; 10]);
    let post = new_id(1, [212; 10]);
    c.execute("INSERT INTO account(id, kind, created_at) VALUES (?1, 'person', 0)", [&friend]).unwrap();
    let hlc = Hlc::new((T + 9_000) as u64, 3, 2);
    let ids = [new_id(T as u64 + 1, [1; 10]), new_id(T as u64 + 2, [2; 10])];
    let (low, high) = if ids[0] < ids[1] { (ids[0].clone(), ids[1].clone()) } else { (ids[1].clone(), ids[0].clone()) };
    // The two competing writes, with payloads "a" and "b"; `flip` decides which id carries which,
    // so both id orders are covered, and `low_first` covers both arrival orders.
    let (a, b) = match kind {
        "space.set_roles" => (
            json!({"roles": [{"id": "alpha", "name": "Alpha", "perms": ["view"]}]}),
            json!({"roles": [{"id": "beta", "name": "Beta", "perms": ["view", "manage"]}]}),
        ),
        "space.set_role" => {
            (json!({"account_id": friend, "role": "read_only"}), json!({"account_id": friend, "role": "admin"}))
        }
        _ => (
            json!({"profile_member_id": pm, "post_id": post, "sort_key": "b"}),
            json!({"profile_member_id": pm, "post_id": post, "sort_key": "a"}),
        ),
    };
    let (low_payload, high_payload) = if flip { (b, a) } else { (a, b) };
    let (scope, entity) = if kind == "highlight.reorder" {
        (acct_scope.as_str(), Some(post.as_str()))
    } else {
        (space_scope.as_str(), Some(space.as_str()))
    };
    // What a rebuild folds: the key's whole history, prerequisite ops included.
    let mut seen: Vec<Op> = Vec::new();
    match kind {
        "space.set_roles" => {
            seen.push(
                ingest::server_op(
                    &c,
                    &account,
                    "space.create",
                    &space_scope,
                    Some(&space),
                    json!({"kind": "shared", "name": "Book club"}),
                    T,
                )
                .unwrap()
                .op,
            );
        }
        "space.set_role" => {
            seen.push(
                ingest::server_op(
                    &c,
                    &account,
                    "space.create",
                    &space_scope,
                    Some(&space),
                    json!({"kind": "shared", "name": "Book club"}),
                    T,
                )
                .unwrap()
                .op,
            );
            for (i, member) in [&account, &friend].into_iter().enumerate() {
                seen.push(
                    ingest::server_op(
                        &c,
                        &account,
                        "space.join",
                        &space_scope,
                        Some(&space),
                        json!({"account_id": member}),
                        T + 1 + i as i64,
                    )
                    .unwrap()
                    .op,
                );
            }
        }
        _ => {
            // The post exists: since round 7 a highlight naming a post the server has not seen is
            // held (`unknown_parent`) instead of passing, exactly like a hidden one.
            seen.push(
                ingest::server_op(
                    &c,
                    &account,
                    "post.create",
                    &acct_scope,
                    Some(&post),
                    json!({"kind": "note", "authors": [pm], "text": "x", "entities": [],
                           "visibility": {"mode": "private"}}),
                    T,
                )
                .unwrap()
                .op,
            );
            seen.push(
                ingest::server_op(
                    &c,
                    &account,
                    "highlight.add",
                    &acct_scope,
                    Some(&post),
                    json!({"profile_member_id": pm, "post_id": post}),
                    T,
                )
                .unwrap()
                .op,
            );
        }
    }
    let mut writes = vec![(low.clone(), low_payload), (high.clone(), high_payload)];
    if !low_first {
        writes.reverse();
    }
    for (id, payload) in writes {
        seen.push(accept_at(&c, &account, &id, kind, scope, entity, payload, hlc, T + 2_000));
    }

    // The fold keeps the greatest clock and, on a tie, the smallest op id (whatever arrived first).
    let fold = model::project(seen.iter());
    let want = folded(&fold, kind, &space, &friend, &pm, &post);
    let (live, stored_hlc, stored_op) = live_winner(&c, kind, &space, &friend, &pm, &post);
    let case = format!("{kind}: flip={flip}, low_first={low_first}");
    assert_eq!(live, want, "{case}: the live write must be the one the fold keeps");
    assert_eq!(stored_hlc.as_deref(), Some(hlc.to_string().as_str()), "{case}: the winner's clock is stored");
    assert_eq!(stored_op.as_deref(), Some(low.as_str()), "{case}: the smallest op id won the equal clock");

    project::rebuild(&mut c).unwrap();
    let (rebuilt, rebuilt_hlc, rebuilt_op) = live_winner(&c, kind, &space, &friend, &pm, &post);
    assert_eq!(rebuilt, want, "{case}: a rebuild agrees with the fold");
    assert_eq!(
        (rebuilt_hlc.as_deref(), rebuilt_op.as_deref()),
        (Some(hlc.to_string().as_str()), Some(low.as_str())),
        "{case}: a rebuild keeps the winner's pair"
    );
}

/// Hydrogen's second finding in the 76f5518a review: a `space.set_role` that arrives BEFORE the
/// `space.join` it applies to updated no row (the member row did not exist yet), so the role was
/// lost until some later op rewrote it; a `highlight.reorder` before its `highlight.add` had the
/// same hole. The core fold keeps both fields whichever arrives first. The projector writes either
/// through `INSERT .. ON CONFLICT` as an invisible placeholder (`is_present` 0, no
/// `scope_access`), which the later add fills in, so both orders give one row, the same in each,
/// and a rebuild agrees.
#[test]
fn a_role_and_a_reorder_before_their_add_give_the_same_row_in_both_orders() {
    for kind in ["space.set_role", "highlight.reorder"] {
        let write_first = out_of_order_add(kind, true);
        let add_first = out_of_order_add(kind, false);
        assert_eq!(write_first, add_first, "{kind}: the arrival order changed the row");
    }
}

/// One database holding the add and the write in the given order; returns the row (with its clocks
/// and presence) after checking it against the core fold and a rebuild.
fn out_of_order_add(kind: &str, write_first: bool) -> String {
    let (mut c, account, acct_scope, space_scope) = setup();
    let space = space_scope.strip_prefix("space:").unwrap().to_string();
    let friend = new_id(1, [220; 10]);
    let pm = new_id(1, [221; 10]);
    let post = new_id(1, [222; 10]);
    c.execute("INSERT INTO account(id, kind, created_at) VALUES (?1, 'person', 0)", [&friend]).unwrap();
    let mut ops = vec![
        ingest::server_op(
            &c,
            &account,
            "space.create",
            &space_scope,
            Some(&space),
            json!({"kind": "shared", "name": "Book club"}),
            T,
        )
        .unwrap()
        .op,
    ];
    // A highlight needs its post to exist: since round 7 one naming a post the server has not seen
    // is the same `unknown_parent` hold as a hidden one, so the projection tests create it first.
    ops.push(
        ingest::server_op(
            &c,
            &account,
            "post.create",
            &acct_scope,
            Some(&post),
            json!({"kind": "note", "authors": [pm], "text": "x", "entities": [],
                   "visibility": {"mode": "private"}}),
            T,
        )
        .unwrap()
        .op,
    );
    // One id and one clock for the add, one for the write: the same in both orders and both runs.
    let (add_id, write_id) = (new_id(T as u64 + 91, [3; 10]), new_id(T as u64 + 92, [4; 10]));
    let (add_hlc, write_hlc) = (Hlc::new((T + 100) as u64, 0, 1), Hlc::new((T + 200) as u64, 0, 1));
    let (add_kind, add_entity, add_payload) = if kind == "space.set_role" {
        ("space.join", space.clone(), json!({"account_id": friend}))
    } else {
        ("highlight.add", post.clone(), json!({"profile_member_id": pm, "post_id": post}))
    };
    let (write_kind, write_entity, write_payload) = if kind == "space.set_role" {
        ("space.set_role", space.clone(), json!({"account_id": friend, "role": "read_only"}))
    } else {
        ("highlight.reorder", post.clone(), json!({"profile_member_id": pm, "post_id": post, "sort_key": "a"}))
    };
    let scope = if kind == "highlight.reorder" { acct_scope.as_str() } else { space_scope.as_str() };
    let order: [(&str, &str, &str, &serde_json::Value, Hlc, i64); 2] = if write_first {
        [
            (&write_id, write_kind, &write_entity, &write_payload, write_hlc, T + 1),
            (&add_id, add_kind, &add_entity, &add_payload, add_hlc, T + 2),
        ]
    } else {
        [
            (&add_id, add_kind, &add_entity, &add_payload, add_hlc, T + 1),
            (&write_id, write_kind, &write_entity, &write_payload, write_hlc, T + 2),
        ]
    };
    for (id, k, entity, payload, hlc, at) in order {
        ops.push(accept_at(&c, &account, id, k, scope, Some(entity), payload.clone(), hlc, at));
    }
    let row = |c: &Connection| -> String {
        if kind == "space.set_role" {
            // Everything the core fold owns. `joined_at` is deliberately not in it: D-133 makes it
            // the server clock at which the current stretch began, so it is a receipt time and
            // moves with arrival order by definition.
            c.query_row(
                "SELECT role || '|' || coalesce(role_hlc,'') || '|' || coalesce(role_op,'') || '|' ||
                        coalesce(joined_hlc,'') || '|' || coalesce(left_hlc,'') || '|' || is_present
                   FROM space_member WHERE space_id = ?1 AND account_id = ?2",
                [&space, &friend],
                |r| r.get::<_, String>(0),
            )
            .unwrap()
        } else {
            c.query_row(
                "SELECT coalesce(sort_key,'') || '|' || coalesce(sort_hlc,'') || '|' || coalesce(sort_op,'') || '|' ||
                        coalesce(added_hlc,'') || '|' || coalesce(removed_hlc,'') || '|' || is_present || '|' ||
                        coalesce(added_by_member,'')
                   FROM highlight WHERE profile_member_id = ?1 AND post_id = ?2",
                [&pm, &post],
                |r| r.get::<_, String>(0),
            )
            .unwrap()
        }
    };
    let live = row(&c);
    // The fold keeps the field whichever arrived first, and the row must carry what it keeps.
    let fold = model::project(ops.iter());
    let want = if kind == "space.set_role" {
        fold.row("space_member", &format!("{space}|{friend}")).unwrap().fields["role"].clone()
    } else {
        fold.row("highlight_order", &format!("{pm}|{post}")).unwrap().fields["sort_key"].clone()
    };
    let kept = if kind == "space.set_role" { "read_only" } else { "a" };
    assert_eq!(want, Value::String(kept.into()), "{kind}: the fold keeps the field");
    let case = format!("{kind}: write_first={write_first}");
    assert!(live.starts_with(&format!("{kept}|")), "{case}: the field is on the row ({live})");
    if kind == "space.set_role" {
        let present: bool = c
            .query_row(
                "SELECT is_present FROM space_member WHERE space_id = ?1 AND account_id = ?2",
                [&space, &friend],
                |r| r.get(0),
            )
            .unwrap();
        assert!(present, "{case}: the join is present");
        let joined_at: Option<i64> = c
            .query_row(
                "SELECT joined_at FROM space_member WHERE space_id = ?1 AND account_id = ?2",
                [&space, &friend],
                |r| r.get(0),
            )
            .unwrap();
        assert!(joined_at.is_some(), "{case}: the join records when this stretch began");
        assert!(
            chorus_server::access::scope::can_access(&c, &friend, &space_scope).unwrap(),
            "{case}: the join granted access"
        );
    }
    project::rebuild(&mut c).unwrap();
    assert_eq!(row(&c), live, "{case}: a rebuild gives the same row");
    live
}

/// Hydrogen's third finding in the 76f5518a review: an account override that arrives BEFORE its
/// channel granted nothing (`refresh_guest` joins `channel_permission` to `channel`), and nothing
/// asked again when the channel was created - so a guest never got the space, and never a stream
/// of it. The create now refreshes the channel's account targets.
#[test]
fn a_guest_override_before_its_channel_grants_the_scope_when_the_channel_arrives() {
    let (c, owner, _, space_scope) = setup();
    let space = space_scope.strip_prefix("space:").unwrap().to_string();
    let guest = new_id(1, [230; 10]);
    let chat = new_id(1, [231; 10]);
    c.execute("INSERT INTO account(id, kind, created_at) VALUES (?1, 'person', 0)", [&guest]).unwrap();
    ingest::server_op(
        &c,
        &owner,
        "space.create",
        &space_scope,
        Some(&space),
        json!({"kind": "shared", "name": "Club"}),
        T,
    )
    .unwrap();
    accept_at(
        &c,
        &owner,
        &new_id(T as u64 + 1, [5; 10]),
        "channel.set_permission",
        &space_scope,
        Some(&chat),
        json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
        Hlc::new((T + 1) as u64, 0, 1),
        T + 1,
    );
    let granted = |c: &Connection| -> bool {
        c.query_row(
            "SELECT EXISTS(SELECT 1 FROM scope_access WHERE account_id = ?1 AND scope = ?2)",
            [&guest, &space_scope],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(!granted(&c), "nothing is granted while the channel is unknown");
    accept_at(
        &c,
        &owner,
        &chat,
        "channel.create",
        &space_scope,
        Some(&chat),
        json!({"space_id": space, "kind": "text", "name": "shared"}),
        Hlc::new((T + 2) as u64, 0, 1),
        T + 2,
    );
    assert!(granted(&c), "the created channel grants the override that named it");
    assert!(
        chorus_server::access::scope::can_access(&c, &guest, &space_scope).unwrap(),
        "and the guest can reach the space"
    );
}

/// Hydrogen's follow-up on the early override: `special_denied` refuses an override on a special
/// channel, but a `channel.set_permission` that arrives before the channel exists cannot see what
/// it will be. The create now asks `refresh_guest` again, and that check counts only normal, live
/// text channels — so an override that named a future Notes (or thread) channel grants nothing.
#[test]
fn an_early_override_does_not_share_a_special_or_thread_channel() {
    let (c, owner, _, _) = setup();
    // A special channel only exists in a system's own internal space, and only its owner may make
    // one (`access::write::rules::special_denied`).
    let mine = new_id(1, [15; 10]);
    let mine_scope = format!("space:{mine}");
    // Space access before the create, as the API and enrolment do theirs.
    chorus_server::access::scope::grant(&c, &owner, &mine_scope).unwrap();
    ingest::server_op(
        &c,
        &owner,
        "space.create",
        &mine_scope,
        Some(&mine),
        json!({"kind": "internal", "name": "Mine"}),
        T,
    )
    .unwrap();
    let guest = new_id(1, [234; 10]);
    c.execute("INSERT INTO account(id, kind, created_at) VALUES (?1, 'person', 0)", [&guest]).unwrap();
    let granted = |c: &Connection, at: &str| -> bool {
        c.query_row(
            "SELECT EXISTS(SELECT 1 FROM scope_access WHERE account_id = ?1 AND scope = ?2)",
            [&guest, at],
            |r| r.get(0),
        )
        .unwrap()
    };
    // The Notes channel: the override arrives first, on an id nobody has seen yet.
    let notes = new_id(1, [235; 10]);
    accept_at(
        &c,
        &owner,
        &new_id(T as u64 + 20, [7; 10]),
        "channel.set_permission",
        &mine_scope,
        Some(&notes),
        json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
        Hlc::new((T + 20) as u64, 0, 1),
        T + 20,
    );
    accept_at(
        &c,
        &owner,
        &notes,
        "channel.create",
        &mine_scope,
        Some(&notes),
        json!({"space_id": mine, "kind": "text", "name": "notes", "special": "notes"}),
        Hlc::new((T + 21) as u64, 0, 1),
        T + 21,
    );
    assert!(!granted(&c, &mine_scope), "an early override must not share a special channel");
    // A thread channel: the same shape, the same answer (a thread's visibility is its parent's).
    // Its parent message must exist (the judge holds a thread whose message is not here yet),
    // so this case gets its own internal space with a normal channel and one message, and no
    // override on that channel.
    let room = new_id(1, [16; 10]);
    let room_scope = format!("space:{room}");
    chorus_server::access::scope::grant(&c, &owner, &room_scope).unwrap();
    let base = new_id(1, [238; 10]);
    ingest::server_op(
        &c,
        &owner,
        "space.create",
        &room_scope,
        Some(&room),
        json!({"kind": "internal", "name": "Room"}),
        T,
    )
    .unwrap();
    accept_at(
        &c,
        &owner,
        &base,
        "channel.create",
        &room_scope,
        Some(&base),
        json!({"space_id": room, "kind": "text", "name": "base"}),
        Hlc::new((T + 30) as u64, 0, 1),
        T + 30,
    );
    let parent = new_id(1, [239; 10]);
    accept_at(
        &c,
        &owner,
        &parent,
        "message.send",
        &room_scope,
        Some(&parent),
        json!({"channel_id": base, "text": "parent", "entities": []}),
        Hlc::new((T + 31) as u64, 0, 1),
        T + 31,
    );
    let thread = new_id(1, [240; 10]);
    accept_at(
        &c,
        &owner,
        &new_id(T as u64 + 32, [10; 10]),
        "channel.set_permission",
        &room_scope,
        Some(&thread),
        json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
        Hlc::new((T + 32) as u64, 0, 1),
        T + 32,
    );
    accept_at(
        &c,
        &owner,
        &thread,
        "channel.create",
        &room_scope,
        Some(&thread),
        json!({"space_id": room, "kind": "thread", "parent_message_id": parent, "name": "thread"}),
        Hlc::new((T + 33) as u64, 0, 1),
        T + 33,
    );
    assert!(!granted(&c, &room_scope), "nor a thread channel");
    // And a normal one still does, in the same space and for the same account.
    let chat = new_id(1, [237; 10]);
    accept_at(
        &c,
        &owner,
        &new_id(T as u64 + 24, [9; 10]),
        "channel.set_permission",
        &mine_scope,
        Some(&chat),
        json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
        Hlc::new((T + 24) as u64, 0, 1),
        T + 24,
    );
    accept_at(
        &c,
        &owner,
        &chat,
        "channel.create",
        &mine_scope,
        Some(&chat),
        json!({"space_id": mine, "kind": "text", "name": "shared"}),
        Hlc::new((T + 25) as u64, 0, 1),
        T + 25,
    );
    assert!(granted(&c, &mine_scope), "a normal channel still grants the guest the space");
}

/// Astra's finding (HIGH): two writes with the SAME clock were decided by arrival order while the
/// core fold - and so a rename's refold or a rebuild - keeps the smaller op id. A role change is a
/// visibility input, so the wrong winner can widen access; the highlight one is the same rule.
#[test]
fn an_equal_clock_write_keeps_the_smallest_op_id_whatever_the_arrival_order() {
    for kind in ["space.set_roles", "space.set_role", "highlight.reorder"] {
        for flip in [false, true] {
            for low_first in [false, true] {
                equal_clock_case(kind, flip, low_first);
            }
        }
    }
}

/// Migration 0028's backfill (provisional number): a database projected by the arrival-order rule
/// keeps the first arrival's `roles` with no winner recorded. Applying the migration again after
/// an upgrade takes the winner from the log - the fold's (greatest HLC, smallest id) - and stores
/// the pair beside it, so the first write after the upgrade is judged against the right winner.
#[test]
fn the_migration_backfill_restores_the_fold_winner_from_the_log() {
    let (mut c, account, _, space_scope) = setup();
    let space = space_scope.strip_prefix("space:").unwrap().to_string();
    let hlc = Hlc::new((T + 12_000) as u64, 5, 1);
    let ids = [new_id(T as u64 + 3, [5; 10]), new_id(T as u64 + 4, [6; 10])];
    let (low, high) = if ids[0] < ids[1] { (ids[0].clone(), ids[1].clone()) } else { (ids[1].clone(), ids[0].clone()) };
    let grant = json!({"roles": [{"id": "alpha", "name": "Alpha", "perms": ["view"]}]});
    let deny = json!({"roles": [{"id": "beta", "name": "Beta", "perms": ["view", "manage"]}]});
    ingest::server_op(
        &c,
        &account,
        "space.create",
        &space_scope,
        Some(&space),
        json!({"kind": "shared", "name": "Book club"}),
        T,
    )
    .unwrap();
    // The larger id arrives first. The old projector kept it (the smaller id's write was rejected
    // as "an earlier op already has this clock"), while the fold keeps the smaller id.
    accept_at(&c, &account, &high, "space.set_roles", &space_scope, Some(&space), deny.clone(), hlc, T + 1_000);
    accept_at(&c, &account, &low, "space.set_roles", &space_scope, Some(&space), grant.clone(), hlc, T + 1_001);
    // What that projector left behind: the first arrival's value and no winner pair.
    c.execute(
        "UPDATE space SET roles = ?2, roles_hlc = NULL, roles_op = NULL WHERE id = ?1",
        rusqlite::params![space, deny.to_string()],
    )
    .unwrap();
    // A database at schema 27 has none of these columns; re-running 0028 is the upgrade path.
    c.execute_batch(
        "ALTER TABLE space DROP COLUMN roles_hlc; ALTER TABLE space DROP COLUMN roles_op;
         ALTER TABLE space_member DROP COLUMN role_hlc; ALTER TABLE space_member DROP COLUMN role_op;
         ALTER TABLE highlight DROP COLUMN sort_hlc; ALTER TABLE highlight DROP COLUMN sort_op;",
    )
    .unwrap();
    db::set_meta(&c, "schema_version", "27").unwrap();
    // its record must be the entry at 27 (round 3 finding 8 refuses a version with a later name)
    db::set_meta(&c, "last_migration", db::MIGRATIONS[26].0).unwrap();
    db::migrate(&mut c).unwrap();

    let (roles, stored_hlc, stored_op) = live_winner(&c, "space.set_roles", &space, "", "", "");
    assert_eq!(roles, grant["roles"], "the backfill wrote the fold's winner");
    assert_eq!((stored_hlc.as_deref(), stored_op.as_deref()), (Some(hlc.to_string().as_str()), Some(low.as_str())));
    // And the live projector now compares against that pair: at the same clock, a larger id
    // (arriving later, as the old rule would have let it) cannot take the roles back.
    let late = new_id(T as u64 + 9, [9; 10]);
    assert!(late > high, "the newest id is the largest");
    accept_at(&c, &account, &late, "space.set_roles", &space_scope, Some(&space), deny.clone(), hlc, T + 1_002);
    let (roles, stored_hlc, stored_op) = live_winner(&c, "space.set_roles", &space, "", "", "");
    assert_eq!(roles, grant["roles"], "the larger id still loses after the backfill");
    assert_eq!((stored_hlc.as_deref(), stored_op.as_deref()), (Some(hlc.to_string().as_str()), Some(low.as_str())));
}

#[test]
fn channel_images_are_independent_lww_fields_and_survive_rebuild() {
    let (mut c, account, _, scope) = setup();
    let session = ingest::Session {
        caps: Vec::new(),
        account_id: account.clone(),
        device_id: "d".into(),
        sample: ClockSample { server_time: T, mono: None, boot_id: None, offset_ms: 0 },
    };
    let space = scope.strip_prefix("space:").unwrap();
    ingest::server_op(&c, &account, "space.create", &scope, Some(space), json!({"kind":"internal","name":"Home"}), T)
        .unwrap();
    ingest::server_op(
        &c,
        &account,
        "channel.create",
        &scope,
        Some("00000000-0001-7000-8000-000000000001"),
        json!({"space_id":space,"kind":"text","name":"General"}),
        T,
    )
    .unwrap();
    let image = "a".repeat(64);
    let mut ops = Vec::new();
    // Deliberately arrive out of clock order; changing the title must not erase the image.
    for (clock, payload) in [
        (2, json!({"avatar_blob": image})),
        (1, json!({"name":"Garden"})),
        (4, json!({"avatar_blob":null})),
        (3, json!({"topic":"Quiet"})),
    ] {
        let op = Op {
            id: new_id((T + clock) as u64, [clock as u8 + 90; 10]),
            kind: "channel.set".into(),
            v: 1,
            scope: scope.clone(),
            entity_id: Some("00000000-0001-7000-8000-000000000001".into()),
            hlc: Hlc::new((T + clock) as u64, 0, 1),
            device_at: T + clock,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::User,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        };
        assert!(chorus_core::op::validate_new(&op).is_ok());
        if clock == 2 {
            assert_eq!(chorus_core::restore::blob_hashes(&op), vec![image.clone()]);
        }
        let (ack, _) = ingest::accept(&c, &session, op.clone(), T + clock, false).unwrap();
        assert!(ack.error.is_none(), "{:?}", ack.error);
        ops.push(op);
        if clock == 1 {
            assert_eq!(
                c.query_row(
                    "SELECT avatar_blob FROM channel WHERE id='00000000-0001-7000-8000-000000000001'",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
                image
            );
        }
    }
    let sql = "SELECT name, topic, avatar_blob FROM channel WHERE id='00000000-0001-7000-8000-000000000001'";
    let before = dump(&c, sql);
    assert!(
        c.query_row(
            "SELECT avatar_blob IS NULL FROM channel WHERE id='00000000-0001-7000-8000-000000000001'",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
    project::rebuild(&mut c).unwrap();
    assert_eq!(dump(&c, sql), before);
    // Images do not bypass channel management or leak through a name-only update.
    let mut attempt = ops[0].clone();
    attempt.payload = json!({"avatar_blob":"not-a-hash"});
    assert!(chorus_core::op::validate_new(&attempt).is_err());
    assert!(
        chorus_server::access::write::for_tests::write_decision(&c, "stranger", &ops[0], chorus_server::now_ms())
            .unwrap()
            .is_some()
    );
    assert!(
        chorus_server::access::write::for_tests::write_decision(&c, &account, &ops[0], chorus_server::now_ms())
            .unwrap()
            .is_none()
    );
}
