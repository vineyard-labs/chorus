//! The identity resolver's conformance fixtures (`docs/IDENTITY.md` §11.5, SYNC §9):
//! `fixtures/identity/<area>/<file>.json`, each file a `description` and a list of `cases`.
//!
//! A case is an input — the account's configuration (`identity::Config`), a moment (`at`, the
//! presence as a `front_system::System`, the reader) and the chats — and the expected resolution,
//! written by hand from the document's rules. `expect.counted` is the whole stage-3 value, so a
//! change in any pool, edge or order fails the case; `expect.queries` pins stage 4's answers one
//! call at a time. `expect.closed` pins §1.6's closed cycles.
//!
//! The same files are the cross-language contract: a Kotlin or TypeScript reimplementation must
//! pass them too, so they name no Rust type.
//!
//! A case with a `call` (`lineage_resolve`, `lineage_resolve_many`, `remap_preview`) is a JSON-in /
//! JSON-out case instead: its `input` goes through the `chorus_core::api` function the wasm and
//! UniFFI bindings wrap, and the answer must equal `expect`. The web (`web/src/lib/core/identity.test.ts`)
//! and Android (`IdentityConformanceTest`) runners run exactly these cases through their bridges.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chorus_core::front_projection::Current;
use chorus_core::front_system::System;
use chorus_core::identity::access::{self, Chat, ChatAccess};
use chorus_core::identity::{self, Config, Moment, Settle};
use serde::Deserialize;
use serde_json::{Value, json};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/identity")
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("entry").path();
        // `lineage/records/` holds op-level record fixtures with their own runner (`remap_records.rs`)
        if path.is_dir() && path.file_name().is_some_and(|n| n == "records") {
            continue;
        }
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "json") {
            out.push(path);
        }
    }
}

#[derive(Deserialize)]
struct File {
    #[allow(dead_code)]
    description: String,
    cases: Vec<Value>,
}

/// A JSON-in / JSON-out case (IDENTITY §11.5): one `chorus_core::api` call.
#[derive(Deserialize)]
struct Call {
    name: String,
    why: String,
    call: String,
    input: Value,
    expect: Value,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    /// Which rule of `docs/IDENTITY.md` this case pins, in one line.
    #[allow(dead_code)]
    why: String,
    config: Config,
    #[serde(default)]
    at: i64,
    #[serde(default)]
    presence: System,
    #[serde(default)]
    chats: BTreeMap<String, Chat>,
    #[serde(default)]
    reader: Option<String>,
    expect: Expect,
}

#[derive(Deserialize)]
struct Expect {
    counted: Value,
    #[serde(default)]
    closed: Vec<Vec<String>>,
    #[serde(default)]
    queries: Vec<Query>,
}

#[derive(Deserialize)]
struct Query {
    call: String,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    member: Option<String>,
    #[serde(default)]
    speakers: Vec<String>,
    #[serde(default)]
    reader: Option<String>,
    #[serde(default)]
    listed: Option<Vec<String>>,
    expect: Value,
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

#[test]
fn identity_fixtures_pass() {
    let mut paths = Vec::new();
    collect(&root(), &mut paths);
    paths.sort();
    assert!(!paths.is_empty(), "no identity fixtures found under {}", root().display());
    let mut failures = Vec::new();
    for path in &paths {
        let text = std::fs::read_to_string(path).expect("read");
        let file: File = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        for case in &file.cases {
            if case.get("call").is_some() {
                let c: Call =
                    serde_json::from_value(case.clone()).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                if let Err(why) = run_call(&c) {
                    failures.push(format!("{}: {}\n  pins: {}\n{why}", path.display(), c.name, c.why));
                }
                continue;
            }
            let case: Case = serde_json::from_value(case.clone()).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            if let Err(why) = run(&case) {
                failures.push(format!("{}: {}\n  pins: {}\n{why}", path.display(), case.name, case.why));
            }
        }
    }
    assert!(failures.is_empty(), "{} identity case(s) failed:\n\n{}", failures.len(), failures.join("\n\n"));
}

fn run(case: &Case) -> Result<(), String> {
    let presence = Current { system: case.presence.clone(), resolved: case.presence.resolve() };
    let moment = Moment { at: case.at, presence: &presence, reader: case.reader.as_deref() };
    let resolution = identity::resolve(&case.config, &moment);
    match &resolution.counted {
        Settle::Settled { rounds: 0, closed, .. } => {
            if *closed != case.expect.closed {
                return Err(format!(
                    "closed cycles: expected {}\n got {}",
                    pretty(&json!(case.expect.closed)),
                    pretty(&json!(closed))
                ));
            }
        }
        Settle::Settled { rounds, .. } => return Err(format!("stage 3 iterated {rounds} rounds; I1 never iterates")),
        Settle::Unsettled { .. } => {
            return Err("stage 3 is unsettled; containment closures always settle (§1.6)".into());
        }
    }
    let counted = resolution.counted.value();
    let got = serde_json::to_value(counted).map_err(|e| e.to_string())?;
    if got != case.expect.counted {
        return Err(format!("counted: expected\n{}\n got\n{}", pretty(&case.expect.counted), pretty(&got)));
    }
    for query in &case.expect.queries {
        let channel = query.channel.as_deref().unwrap_or_default();
        let member = query.member.as_deref().unwrap_or_default();
        let got: Value = match query.call.as_str() {
            "chat" => {
                let reader = query.reader.as_deref().or(case.reader.as_deref());
                let answer: ChatAccess = access::chat(&case.config, counted, &case.chats, channel, reader);
                serde_json::to_value(answer).map_err(|e| e.to_string())?
            }
            "may_speak" => json!(access::may_speak(&case.config, counted, &case.chats, channel, member)),
            "side" => json!(access::side(&case.config, counted, &query.speakers)),
            "profile_posts" => json!(access::profile_posts(&case.config, counted, member)),
            "audience" => json!(access::audience(&case.config, counted, query.listed.as_deref())),
            other => return Err(format!("unknown query call {other:?}")),
        };
        if got != query.expect {
            return Err(format!(
                "query {} {}: expected\n{}\n got\n{}",
                query.call,
                channel,
                pretty(&query.expect),
                pretty(&got)
            ));
        }
    }
    Ok(())
}

/// D-521, §3.2/§5.1: `exclusive` is `false`, `true` (every end) or one role. The wire accepts the
/// bool and the role string (and `"all"`/null, the I1 column's spellings); a role belongs on a
/// directional type only.
#[test]
fn exclusive_reads_a_bool_or_a_role_d521() {
    use identity::{EndRole, Exclusive, RelType};
    let read = |v: Value| serde_json::from_value::<Exclusive>(v);
    assert_eq!(read(json!(false)).unwrap(), Exclusive::Off);
    assert_eq!(read(json!(null)).unwrap(), Exclusive::Off);
    assert_eq!(read(json!(true)).unwrap(), Exclusive::All);
    assert_eq!(read(json!("all")).unwrap(), Exclusive::All);
    assert_eq!(read(json!("from")).unwrap(), Exclusive::Role(EndRole::From));
    assert_eq!(read(json!("to")).unwrap(), Exclusive::Role(EndRole::To));
    for bad in [json!("peer"), json!("both"), json!(1), json!(["from"])] {
        assert!(read(bad.clone()).is_err(), "{bad} is not an exclusive value");
    }
    for value in [Exclusive::Off, Exclusive::All, Exclusive::Role(EndRole::From), Exclusive::Role(EndRole::To)] {
        assert_eq!(read(serde_json::to_value(value).unwrap()).unwrap(), value, "round trip");
    }
    assert_eq!(serde_json::to_value(Exclusive::All).unwrap(), json!(true), "today's types still write a bool");
    // A type with no `exclusive` field is not exclusive.
    let ty: RelType = serde_json::from_value(json!({"id": "t"})).unwrap();
    assert_eq!(ty.exclusive, Exclusive::Off);

    // The shipped Contains template claims its `from` only: one group per subsystem member, any
    // number of members per group.
    let contains = RelType::contains();
    assert_eq!(contains.exclusive, Exclusive::Role(EndRole::From));
    assert!(contains.exclusive.claims(EndRole::From) && !contains.exclusive.claims(EndRole::To));
    assert!(contains.exclusive_valid());
    let peer = RelType { directional: false, is_symmetric: true, ..contains.clone() };
    assert!(!peer.exclusive_valid(), "a role on a symmetric type names no end");
    assert!(RelType { exclusive: Exclusive::All, ..peer }.exclusive_valid());
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn run_call(c: &Call) -> Result<(), String> {
    use chorus_core::api;
    let i = &c.input;
    let int = |k: &str| i.get(k).and_then(Value::as_i64).unwrap_or(0);
    let s = |k: &str| i.get(k).map(text).unwrap_or_default();
    let got = match c.call.as_str() {
        "lineage_resolve" => api::lineage_resolve(&s("rows"), &s("id"), int("written_at"), int("at"), &s("reading")),
        "lineage_resolve_many" => api::lineage_resolve_many(&s("rows"), &s("items"), int("at"), &s("reading")),
        "remap_preview" => api::remap_preview(&i.to_string()),
        other => return Err(format!("unknown call {other:?}")),
    }?;
    let got: Value = serde_json::from_str(&got).map_err(|e| e.to_string())?;
    if got != c.expect {
        return Err(format!("{}: expected\n{}\n got\n{}", c.call, pretty(&c.expect), pretty(&got)));
    }
    Ok(())
}
