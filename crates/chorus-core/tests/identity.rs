//! The identity resolver's conformance fixtures (`docs/IDENTITY.md` §11.5, SYNC §9):
//! `fixtures/identity/<area>/<file>.json`, each file a `description` and a list of `cases`.
//!
//! A case is an input — the account's configuration, a moment (`at`, the presence, the reader) and
//! the chats — and the expected resolution, written by hand from the document's rules. See
//! `fixtures/identity/README.md` for the schema and how to read an answer.
//!
//! The same files are the cross-language contract: a Kotlin or TypeScript reimplementation must
//! pass them too, so they name no Rust type.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/identity")
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "json") {
            out.push(path);
        }
    }
}

fn files() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    collect(&root(), &mut paths);
    paths.sort();
    assert!(!paths.is_empty(), "no identity fixtures found under {}", root().display());
    paths
}

#[derive(Deserialize)]
struct File {
    description: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    /// Which rule of `docs/IDENTITY.md` this case pins, in one line.
    why: String,
    /// `identity::Config`; opaque until the module lands.
    config: Value,
    #[serde(default)]
    #[allow(dead_code)]
    at: i64,
    presence: Value,
    #[serde(default)]
    #[allow(dead_code)]
    chats: serde_json::Map<String, Value>,
    #[serde(default)]
    #[allow(dead_code)]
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
    #[allow(dead_code)]
    expect: Value,
}

/// The cases are data, so this passes with or without the resolver: it keeps the files honest
/// while stage 3 is still being built.
#[test]
fn identity_fixtures_are_well_formed() {
    let mut seen = 0;
    for path in files() {
        let text = std::fs::read_to_string(&path).expect("read");
        let file: File = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(!file.description.is_empty(), "{}: no description", path.display());
        for case in &file.cases {
            let where_ = format!("{}: {}", path.display(), case.name);
            assert!(!case.name.is_empty(), "{where_}: no name");
            assert!(!case.why.is_empty(), "{where_}: no why");
            assert!(case.config.is_object(), "{where_}: config must be an object");
            assert!(case.presence.is_object(), "{where_}: presence must be an object");
            if let Some(reader) = &case.reader {
                assert!(!reader.is_empty(), "{where_}: empty reader");
            }
            assert!(case.expect.counted.is_object(), "{where_}: expect.counted must be an object");
            for closed in &case.expect.closed {
                assert!(closed.len() > 1, "{where_}: a closed cycle has at least two members");
                let mut sorted = closed.clone();
                sorted.sort();
                assert_eq!(sorted, *closed, "{where_}: a closed cycle is sorted");
            }
            for query in &case.expect.queries {
                match query.call.as_str() {
                    "chat" | "may_speak" | "side" | "profile_posts" => {}
                    other => panic!("{where_}: unknown query call {other:?}"),
                }
            }
            seen += 1;
        }
    }
    assert!(seen > 0, "no identity cases found");
}

/// §11.5: the resolver must reproduce every case exactly. I1 step 2 builds `identity::resolve`;
/// until it exists this test is ignored rather than deleted, so the contract stays visible.
#[test]
#[ignore = "chorus_core::identity does not exist yet: I1 step 2 builds the resolver, then this test compares every fixture against it"]
fn identity_fixtures_pass() {
    panic!("the identity resolver is not built yet; see docs/IDENTITY.md §1 and §13's I1 row");
}
