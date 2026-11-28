//! `chorus-core` is pure (AGENTS.md): no IO, no clocks, and no randomness except through a
//! parameter the caller passes in. A `HashMap` or `HashSet` built with `std`'s default
//! `RandomState` takes automatically seeded hash keys — ambient randomness, even when iteration
//! order never reaches a byte — and the seal and key modules added several (laneB E1 fix-r3 R9).
//! This scan makes the choice a rule: the sealed and key paths use ordered collections, or the
//! seeded state is never asked for.
//!
//! The scan is per module rather than crate-wide because parts of core that predate this rule
//! (`front.rs`, `sync.rs`, `projector.rs`) still hold hashed collections; widening it later is a
//! change to those files, not to this test.

use std::path::{Path, PathBuf};

/// The names that bring ambient randomness in: a hashed collection, its seeded hasher, or the
/// re-export of either.
const FORBIDDEN: &[&str] = &["HashMap", "HashSet", "RandomState"];

/// Every forbidden name a source text uses, as `line: name`, so a failure names the site.
fn hashed_uses(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (number, line) in source.lines().enumerate() {
        // a doc comment explaining the rule may name what it forbids
        let code = line.split("//").next().unwrap_or_default();
        for name in FORBIDDEN {
            if code
                .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .any(|word| word == *name)
            {
                found.push(format!("{}: {name}", number + 1));
            }
        }
    }
    found
}

fn sources(at: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(at).expect("module dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn the_seal_and_key_modules_hold_no_randomly_seeded_collections() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    for module in ["seal", "keys"] {
        sources(&src.join(module), &mut files);
    }
    files.sort();
    assert!(files.len() >= 10, "the scan found almost nothing: {} files", files.len());
    let mut offenders = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path).expect("read");
        for use_site in hashed_uses(&text) {
            offenders.push(format!("{}: {use_site}", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "these use an automatically seeded hashed collection; use BTreeMap/BTreeSet instead:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_scan_catches_each_way_the_rule_is_broken() {
    for source in [
        "let mut seen = std::collections::HashMap::new();",
        "let ids: HashSet<&str> = items.iter().collect();",
        "use std::collections::hash_map::RandomState;",
        "fn f() { let m = HashMap::new(); }",
        "let by_id = std::collections::HashMap::with_capacity(items.len());",
    ] {
        assert!(!hashed_uses(source).is_empty(), "{source} was not caught");
    }
    for source in [
        "let mut seen = std::collections::BTreeMap::new();",
        "let ids: BTreeSet<&str> = items.iter().collect();",
        "// a HashMap or a HashSet would bring RandomState in",
        "let hash_map_like = 1;",
    ] {
        assert!(hashed_uses(source).is_empty(), "{source} was wrongly flagged");
    }
}
