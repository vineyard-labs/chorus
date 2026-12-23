//! IDENTITY §3.2/§3.3 (I3a): `fixtures/identity/lineage/records/*.json`, the remap records as ops.
//!
//! Each case's ops are projected (`model::project`) in the order given and reversed, read back
//! through `lineage::from_projection` (which hands the rows to `lineage::from_rows`, the one reader of
//! the remap tables) and compared whole with `expect.lineage`; `expect.queries` then resolve ids
//! through it. `refused` lists `remap.create` payloads `op::validate_new` refuses, each at its `v`.
//! The files name no Rust type, so the web and Android conformance runs can carry them once the
//! bridges export lineage.

use std::path::{Path, PathBuf};

use chorus_core::identity::lineage::{self, Reading};
use chorus_core::op::{self, Op, OpError};
use serde::Deserialize;
use serde_json::{Value, json};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/identity/lineage/records")
}

#[derive(Deserialize)]
struct File {
    #[allow(dead_code)]
    description: String,
    cases: Vec<Case>,
    #[serde(default)]
    refused: Vec<Refused>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    #[allow(dead_code)]
    why: String,
    account: String,
    ops: Vec<Op>,
    expect: Expect,
}

#[derive(Deserialize)]
struct Expect {
    lineage: Value,
    #[serde(default)]
    queries: Vec<Query>,
}

#[derive(Deserialize)]
struct Query {
    id: String,
    written_at: i64,
    at: i64,
    reading: Reading,
    expect: Value,
}

#[derive(Deserialize)]
struct Refused {
    name: String,
    /// The op's version: 1 when absent, 2 for a payload carrying a plan (D-548).
    #[serde(default = "one")]
    v: u32,
    payload: Value,
    contains: String,
}

fn one() -> u32 {
    1
}

#[test]
fn remap_record_fixtures_pass() {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir())
        .expect("the records fixtures")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "no record fixtures under {}", dir().display());
    let mut failures = Vec::new();
    for path in &paths {
        let text = std::fs::read_to_string(path).expect("read");
        let file: File = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        for case in &file.cases {
            for o in &case.ops {
                if let Err(e) = op::validate_new(o) {
                    failures.push(format!("{}: {}: op {} is refused: {e}", path.display(), case.name, o.id));
                }
            }
            let mut orders = vec![case.ops.iter().collect::<Vec<&Op>>()];
            orders.push(case.ops.iter().rev().collect());
            for ops in orders {
                let p = chorus_core::model::project(ops.iter().copied());
                let l = lineage::from_projection(&p, &case.account);
                let got = serde_json::to_value(&l).expect("json");
                if got != case.expect.lineage {
                    failures.push(format!(
                        "{}: {}: lineage\n expected {}\n got      {}",
                        path.display(),
                        case.name,
                        case.expect.lineage,
                        got
                    ));
                    continue;
                }
                for q in &case.expect.queries {
                    let h = lineage::resolve(&l, &q.id, q.written_at, q.at, q.reading);
                    let got = json!({"ids": h.ids, "recorded_as": h.recorded_as, "ended": h.ended});
                    if got != q.expect {
                        failures.push(format!(
                            "{}: {}: {} written {} at {} {:?}: expected {} got {got}",
                            path.display(),
                            case.name,
                            q.id,
                            q.written_at,
                            q.at,
                            q.reading,
                            q.expect
                        ));
                    }
                }
            }
        }
        for r in &file.refused {
            let o: Op = serde_json::from_value(json!({
                "id": "0190a000-0000-7000-8000-0000000fffff",
                "kind": "remap.create",
                "v": r.v,
                "scope": "account:0190a000-0000-7000-8000-00000000acc1",
                "entity_id": "0190a000-0000-7000-8000-0000000ffffe",
                "hlc": "000000000001-0000-00000001",
                "device_at": 1,
                "payload": r.payload,
            }))
            .expect("an op");
            match op::validate_new(&o) {
                Err(OpError::BadPayload(m)) if m.contains(&r.contains) => {}
                other => failures.push(format!(
                    "{}: refused {}: expected a refusal containing {:?}, got {other:?}",
                    path.display(),
                    r.name,
                    r.contains
                )),
            }
        }
    }
    assert!(failures.is_empty(), "{} record case(s) failed:\n\n{}", failures.len(), failures.join("\n\n"));
}
