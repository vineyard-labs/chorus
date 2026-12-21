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

/// What the server's own source decides about a unit instead of asking core: any use of a
/// decision constant but the one hold code its held chain carries, and any answer `accept_unit`
/// builds itself (its answers come only from `unit_refusal`, `unit_answers` and each op's own
/// judgement).
fn server_decides_locally(server: &str) -> Vec<String> {
    let mut out = Vec::new();
    for name in ["UNIT_REFUSED", "BAD_UNIT", "INCOMPLETE_UNIT"] {
        if server.contains(name) {
            out.push(format!("uses {name}"));
        }
    }
    let waiting: Vec<&str> = server.lines().filter(|l| l.contains("UNIT_WAITING")).collect();
    if waiting.len() != 1 || !waiting[0].contains("held.push(") {
        out.push(format!("UNIT_WAITING outside the held chain: {waiting:?}"));
    }
    let body = server
        .find("fn accept_unit(")
        .map(|at| {
            let rest = &server[at..];
            &rest[..rest[1..].find("\nfn ").map_or(rest.len(), |n| n + 1)]
        })
        .unwrap_or_default();
    if body.is_empty() {
        out.push("no accept_unit".into());
    }
    if body.contains("AckResult::") || body.contains("AckResult {") {
        out.push("accept_unit builds an answer of its own".into());
    }
    out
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
    // both servers ask the one place, and the server decides nothing of a unit by itself
    let server = std::fs::read_to_string(root.join("crates/chorus-server/src/app/sync.rs")).unwrap();
    let core = std::fs::read_to_string(root.join(HOME)).unwrap();
    let local = server_decides_locally(shipped(&server));
    assert!(local.is_empty(), "the server decides a unit outside core sync (D-443): {local:#?}");
    // the mutation Astra d547 r2 describes: an early completeness answer of the server's own
    let mutated = shipped(&server).replacen(
        "    if let Some(refused) = chorus_core::sync::unit_refusal(",
        "    if run.len() < run[0].unit.len() {\n        return Ok((run.iter().map(|o| chorus_core::sync::AckResult::err(o.id.clone(), chorus_core::sync::INCOMPLETE_UNIT, String::new(), false)).collect(), Vec::new(), Vec::new()));\n    }\n    if let Some(refused) = chorus_core::sync::unit_refusal(",
        1,
    );
    assert_ne!(mutated, shipped(&server), "the mutation applies");
    assert!(!server_decides_locally(&mutated).is_empty(), "the guard catches a local completeness answer");
    // the accepted counter only goes up (Astra d547 r2: a unit is counted once, by its final answers)
    let mut downs = Vec::new();
    let mut server_files = Vec::new();
    walk(&root.join("crates/chorus-server/src"), &mut server_files);
    for f in &server_files {
        let text = std::fs::read_to_string(f).unwrap_or_default();
        if text.contains("ops_accepted.fetch_sub") {
            downs.push(f.display().to_string());
        }
    }
    assert!(downs.is_empty(), "ops_accepted goes down in {downs:?}");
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
