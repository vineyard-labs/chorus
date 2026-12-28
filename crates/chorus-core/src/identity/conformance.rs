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

use crate::map::Map as BTreeMap;
use std::path::{Path, PathBuf};

use crate::front_projection::Current;
use crate::front_system::System;
use crate::identity::access::{self, Chat, ChatAccess};
use crate::identity::{self, Config, Moment, Settle};
use serde::Deserialize;
use serde_json::{Value, json};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/identity")
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("entry").path();
        // `lineage/records/` holds op-level record fixtures with their own runner (`remap_records.rs`)
        // and `held/` the I2 ledger's op-level cases (`tests/suite/identity_held.rs`)
        if path.is_dir() && path.file_name().is_some_and(|n| n == "records" || n == "held") {
            continue;
        }
        if path.ends_with("dual_groups.json")
            || path.ends_with("release_plan.json")
            || path.ends_with("one_shown_external.json")
        {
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
    let cfg = &case.config;
    let fronts = identity::presence::resolve(
        &moment.presence.system,
        &cfg.layer_follow,
        &cfg.locks,
        cfg.limit,
        &cfg.prefs.fronting_layers(),
    );
    let resolution = identity::Resolution {
        counted: identity::expand::counted_for::<true>(cfg, fronts.value(), moment.at),
        presence: fronts,
    };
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
    // R2b caller matrix: the public cold and warm resolvers must use the same
    // condition decision as stage 3, including pre-release full-engine fixtures.
    let mut cfg = case.config.clone();
    cfg.release_caps = Some(&[crate::sync::CAP_IDENT4]);
    let mut cache = identity::GraphCache::default();
    let cold = identity::resolve(&cfg, &moment);
    for result in [
        identity::resolve_reusing(&cfg, &moment, "fixture", &mut cache),
        identity::resolve_reusing(&cfg, &moment, "fixture", &mut cache),
    ] {
        if result.counted != cold.counted || result.counted != resolution.counted {
            return Err("cold, warm and conformance resolver condition decisions disagree".into());
        }
    }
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

/// R2r: the same resolver cases through the JSON bridge every device wraps
/// (`chorus_core::api::identity_resolve`). The wire input is the fixture's `config` or device
/// projection plus the moment (`at`, `presence`, `reader`, `chats`, optional `query`); every DTO
/// key is present, unrequested query results are null, and the convenience fields equal the
/// expectation's own pieces. The web (`identity.test.ts`) and Android (`IdentityConformanceTest`)
/// runners mirror this mapping.
#[test]
fn wasm_and_ffi_resolver_conformance() {
    const KEYS: [&str; 13] = [
        "counted",
        "chatAccess",
        "maySpeak",
        "side",
        "profilePosts",
        "audience",
        "listed",
        "shown",
        "hiddenLists",
        "hiddenFronts",
        "dualGroups",
        "closedCycles",
        "nextExpiryMs",
    ];
    let mut paths = Vec::new();
    collect(&root(), &mut paths);
    paths.sort();
    let mut failures = Vec::new();
    let mut count = 0usize;
    for path in &paths {
        let text = std::fs::read_to_string(path).expect("read");
        let file: File = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        for raw in &file.cases {
            if raw.get("call").is_some() {
                continue;
            }
            let case: Case = serde_json::from_value(raw.clone()).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            count += 1;
            if let Err(why) = run_resolver_wire(&case, raw, &KEYS) {
                failures.push(format!("{}: {}\n  pins: {}\n{why}", path.display(), case.name, case.why));
            }
        }
    }
    assert!(count > 0, "no resolver cases found");
    assert!(failures.is_empty(), "{} resolver wire case(s) failed:\n\n{}", failures.len(), failures.join("\n\n"));
}

fn run_resolver_wire(case: &Case, raw: &Value, keys: &[&str; 13]) -> Result<(), String> {
    // Keep the fixture's own JSON for config/presence/chats: a malformed `listed` (`null`) has no
    // JSON form once deserialized into `Chats`, and the bridge must fail closed on the same input.
    let cfg = json!({"config": raw.get("config").cloned().ok_or("resolver case has no config")?});
    let base = json!({
        "at": raw.get("at").cloned().unwrap_or_else(|| json!(0)),
        "presence": raw.get("presence").cloned().unwrap_or_else(|| json!({"layers": {}, "fronts": {}})),
        "reader": raw.get("reader").cloned().unwrap_or(Value::Null),
        "chats": raw.get("chats").cloned().unwrap_or_else(|| json!({})),
    });
    let ask = |moment: &Value| -> Result<Value, String> {
        let out = crate::api::identity_resolve(&cfg.to_string(), &moment.to_string())?;
        serde_json::from_str(&out).map_err(|e| format!("bad identityResolve JSON: {e}"))
    };
    let dto = ask(&base)?;
    let obj = dto.as_object().ok_or("identityResolve answer is not an object")?;
    let mut got_keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    got_keys.sort_unstable();
    let mut want_keys: Vec<&str> = keys.to_vec();
    want_keys.sort_unstable();
    if got_keys != want_keys {
        return Err(format!("DTO keys: expected {want_keys:?}\n got {got_keys:?}"));
    }
    let counted = &case.expect.counted;
    if dto["counted"] != *counted {
        return Err(format!("counted: expected\n{}\n got\n{}", pretty(counted), pretty(&dto["counted"])));
    }
    let expect_eq = |name: &str, got: &Value, want: Value| -> Result<(), String> {
        if *got != want {
            return Err(format!("{name}: expected\n{}\n got\n{}", pretty(&want), pretty(got)));
        }
        Ok(())
    };
    expect_eq("closedCycles", &dto["closedCycles"], json!(case.expect.closed))?;
    expect_eq("shown", &dto["shown"], counted.get("shown").cloned().unwrap_or_else(|| json!([])))?;
    expect_eq("hiddenLists", &dto["hiddenLists"], counted.get("hidden_lists").cloned().unwrap_or_else(|| json!([])))?;
    expect_eq(
        "hiddenFronts",
        &dto["hiddenFronts"],
        counted.get("hidden_fronts").cloned().unwrap_or_else(|| json!({})),
    )?;
    let listed = counted.get("edges").and_then(|e| e.get("listed")).cloned().unwrap_or_else(|| json!([]));
    expect_eq("listed", &dto["listed"], listed)?;
    if !dto["dualGroups"].is_array() {
        return Err(format!("dualGroups is not an array: {}", pretty(&dto["dualGroups"])));
    }
    if !(dto["nextExpiryMs"].is_null() || dto["nextExpiryMs"].is_i64()) {
        return Err(format!("nextExpiryMs is not integer/null: {}", pretty(&dto["nextExpiryMs"])));
    }
    let query_keys = ["chatAccess", "maySpeak", "side", "profilePosts", "audience"];
    for key in query_keys {
        expect_eq(&format!("{key} without query"), &dto[key], Value::Null)?;
    }
    for query in &case.expect.queries {
        let mut moment = base.as_object().expect("moment object").clone();
        let mut q = serde_json::Map::new();
        moment.remove("query");
        let (output_key, null_keys): (&str, &[&str]) = match query.call.as_str() {
            "chat" => {
                q.insert("channel".into(), json!(query.channel));
                if query.reader.is_some() {
                    moment.insert("reader".into(), json!(query.reader));
                }
                ("chatAccess", &["maySpeak", "side", "profilePosts", "audience"])
            }
            "may_speak" => {
                q.insert("channel".into(), json!(query.channel));
                q.insert("member".into(), json!(query.member));
                // channel + member also request chatAccess and profilePosts; side/audience are absent.
                ("maySpeak", &["side", "audience"])
            }
            "side" => {
                q.insert("speakers".into(), json!(query.speakers));
                ("side", &["chatAccess", "maySpeak", "profilePosts", "audience"])
            }
            "profile_posts" => {
                q.insert("member".into(), json!(query.member));
                ("profilePosts", &["chatAccess", "maySpeak", "side", "audience"])
            }
            "audience" => {
                q.insert("listed".into(), json!(query.listed));
                ("audience", &["chatAccess", "maySpeak", "side", "profilePosts"])
            }
            other => return Err(format!("unknown query call {other:?}")),
        };
        moment.insert("query".into(), Value::Object(q));
        let got = ask(&Value::Object(moment))?;
        if got[output_key] != query.expect {
            return Err(format!(
                "query {}: expected\n{}\n got\n{}",
                query.call,
                pretty(&query.expect),
                pretty(&got[output_key])
            ));
        }
        for key in null_keys {
            if got[*key] != Value::Null {
                return Err(format!("query {}: unrequested {key} is {}", query.call, pretty(&got[*key])));
            }
        }
    }
    Ok(())
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn run_call(c: &Call) -> Result<(), String> {
    use crate::api;
    let i = &c.input;
    let int = |k: &str| i.get(k).and_then(Value::as_i64).unwrap_or(0);
    let s = |k: &str| i.get(k).map(text).unwrap_or_default();
    let got = match c.call.as_str() {
        "lineage_resolve" => api::lineage_resolve(&s("rows"), &s("id"), int("written_at"), int("at"), &s("reading")),
        "lineage_resolve_many" => api::lineage_resolve_many(&s("rows"), &s("items"), int("at"), &s("reading")),
        "count_groups" => api::count_groups(&s("rows"), &s("chips"), int("at")),
        "remap_preview" => api::remap_preview(&i.to_string()),
        other => return Err(format!("unknown call {other:?}")),
    }?;
    let got: Value = serde_json::from_str(&got).map_err(|e| e.to_string())?;
    if got != c.expect {
        return Err(format!("{}: expected\n{}\n got\n{}", c.call, pretty(&c.expect), pretty(&got)));
    }
    Ok(())
}
