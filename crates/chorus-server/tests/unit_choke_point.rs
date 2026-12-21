//! D-443 guard for D-547 units (SYNC §6.5): how a unit is answered is decided in one place, core's
//! `sync::unit_refusal` (its shape, whether it arrived whole) and `sync::unit_answers` (one answer
//! for all its ops), which the server and the reference server both call. No other source spells
//! a unit's answer codes, and both servers reach the two functions.

use std::path::{Path, PathBuf};

const CODES: &[&str] = &["\"unit_waiting\"", "\"unit_refused\"", "\"bad_unit\"", "\"incomplete_unit\""];
const HOME: &str = "crates/chorus-core/src/sync.rs";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if p.is_dir() {
            if !matches!(name, "target" | "node_modules" | "pkg" | "build" | ".svelte-kit" | "tests" | "testing") {
                walk(&p, out);
            }
        } else if (name.ends_with(".rs") || name.ends_with(".ts") || name.ends_with(".svelte") || name.ends_with(".kt"))
            && !name.contains(".test.")
            && !name.ends_with("Test.kt")
        {
            out.push(p);
        }
    }
}

/// The source as shipped: a Rust file's test module is left out.
fn shipped(text: &str) -> &str {
    text.find("\n#[cfg(test)]\nmod ").map_or(text, |at| &text[..at])
}

#[test]
fn a_units_answer_is_decided_only_in_core_sync() {
    let root = root();
    let mut files = Vec::new();
    for dir in ["crates", "web/src", "android/app/src/main", "android/core-bridge/src/main"] {
        walk(&root.join(dir), &mut files);
    }
    assert!(files.len() > 50, "the scan found the sources ({} files)", files.len());
    let mut leaks = Vec::new();
    for f in &files {
        let rel = f.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
        if rel == HOME || rel.starts_with("android/core-bridge/src/main/kotlin/uniffi") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(f) else { continue };
        for code in CODES {
            if shipped(&text).contains(code) {
                leaks.push(format!("{rel}: {code}"));
            }
        }
    }
    assert!(leaks.is_empty(), "a unit's answer is spelled outside core sync (D-443): {leaks:#?}");
    // both servers ask the one place
    let server = std::fs::read_to_string(root.join("crates/chorus-server/src/app/sync.rs")).unwrap();
    let core = std::fs::read_to_string(root.join(HOME)).unwrap();
    for (name, text) in [("server", shipped(&server)), ("reference server", shipped(&core))] {
        for call in ["unit_refusal(", "unit_answers("] {
            // a call, not the definition
            let calls = text.matches(call).count() - text.matches(&format!("fn {call}")).count();
            assert!(calls >= 1, "the {name} does not call {call}");
        }
    }
    let defined = shipped(&core);
    assert_eq!(defined.matches("pub fn unit_refusal").count(), 1);
    assert_eq!(defined.matches("pub fn unit_answers").count(), 1);
}
