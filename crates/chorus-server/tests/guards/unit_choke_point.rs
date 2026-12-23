//! D-443 guard for D-547 units (SYNC §6.5): how a unit is answered is decided in one place, core's
//! `sync::unit_refusal` (its shape, whether it arrived whole) and `sync::unit_answers` (one answer
//! for all its ops), which the server and the reference server both call. No other source spells
//! a unit's answer codes, and both servers reach the two functions.

use crate::common;

use common::source_scan::is_external_test_module;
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
            // a module's own test file, declared under `#[cfg(test)]`, is not shipped
            && !is_external_test_module(&p)
        {
            out.push(p);
        }
    }
}

/// The source as shipped: a Rust file's test module is left out.
fn shipped(text: &str) -> &str {
    text.find("\n#[cfg(test)]\nmod ").map_or(text, |at| &text[..at])
}

/// The function `head` opens (`"fn name("`), signature and body: up to the closing brace at its own
/// indentation. Empty when it is not there.
fn body<'a>(text: &'a str, head: &str) -> &'a str {
    let Some(at) = text.find(head) else { return "" };
    let line = text[..at].rfind('\n').map_or(0, |n| n + 1);
    let indent: String = text[line..].chars().take_while(|c| *c == ' ').collect();
    let rest = &text[at..];
    let close = format!("\n{indent}}}\n");
    rest.find(&close).map_or(rest, |n| &rest[..n + close.len()])
}

/// Both of core's decisions are called once each, inside `head` and nowhere else in `text` (their
/// definitions aside).
fn asked_elsewhere(text: &str, head: &str) -> Vec<String> {
    let mut out = Vec::new();
    for call in ["unit_refusal(", "unit_answers("] {
        let calls = text.matches(call).count();
        let inside = body(text, head).matches(call).count();
        if (calls, inside) != (1, 1) {
            out.push(format!("{call}) called {calls} times, {inside} of them in `{head}`"));
        }
    }
    out
}

const PUSH: &str = "crates/chorus-server/src/app/sync.rs";

/// What the server's shipped sources (path, text) decide about a unit instead of asking core: any
/// use of a decision constant, in any of them, but the one hold code `accept_unit`'s held chain
/// carries; any answer `accept_unit` builds itself (its answers come only from `unit_refusal`,
/// `unit_answers` and each op's own judgement); and either call missing from `accept_unit`.
fn server_decides_locally(sources: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (rel, text) in sources {
        for line in text.lines().filter(|l| !l.trim_start().starts_with("//")) {
            let decides = ["UNIT_REFUSED", "BAD_UNIT", "INCOMPLETE_UNIT"].iter().any(|c| line.contains(c));
            let holds = line.contains("UNIT_WAITING") && !(rel == PUSH && line.contains("held.push("));
            if decides || holds {
                out.push(format!("{rel}: {}", line.trim()));
            }
        }
        if rel != PUSH && ["unit_refusal(", "unit_answers("].iter().any(|c| text.contains(c)) {
            out.push(format!("{rel}: asks core about a unit outside accept_unit"));
        }
    }
    let push = sources.iter().find(|(rel, _)| rel == PUSH).map(|(_, text)| text.as_str()).unwrap_or_default();
    let accept = body(push, "fn accept_unit(");
    if push.matches("UNIT_WAITING").count() != 1 || !accept.contains("UNIT_WAITING") {
        out.push("UNIT_WAITING belongs once, in accept_unit's held chain".into());
    }
    if accept.contains("AckResult::") || accept.contains("AckResult {") {
        out.push("accept_unit builds an answer of its own".into());
    }
    out.extend(asked_elsewhere(push, "fn accept_unit("));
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
    // the server decides nothing of a unit by itself, in any shipped source
    let mut server_files = Vec::new();
    walk(&root.join("crates/chorus-server/src"), &mut server_files);
    let sources: Vec<(String, String)> = server_files
        .iter()
        .map(|f| {
            let rel = f.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            (rel, shipped(&std::fs::read_to_string(f).unwrap()).to_string())
        })
        .collect();
    let local = server_decides_locally(&sources);
    assert!(local.is_empty(), "the server decides a unit outside core sync (D-443): {local:#?}");
    // the guard catches each way around it: `edit` rewrites the one file `rel`
    let caught = |rel: &str, edit: &dyn Fn(&str) -> String| {
        let mut mutated = sources.clone();
        let file = mutated.iter_mut().find(|(r, _)| r == rel).unwrap();
        let text = edit(&file.1);
        assert_ne!(text, file.1, "the mutation applies");
        file.1 = text;
        !server_decides_locally(&mutated).is_empty()
    };
    let ask = "    if let Some(refused) = chorus_core::sync::unit_refusal(";
    // Astra d547 r2: an early completeness answer of accept_unit's own
    let early = "    if run.len() < run[0].unit.len() {\n        return Ok((run.iter().map(|o| chorus_core::sync::AckResult::err(o.id.clone(), chorus_core::sync::INCOMPLETE_UNIT, String::new(), false)).collect(), Vec::new(), Vec::new()));\n    }\n";
    assert!(caught(PUSH, &|t| t.replacen(ask, &format!("{early}{ask}"), 1)), "a local completeness answer");
    // Astra d547 r3: the same answer built by a helper in another module, which accept_unit calls
    // early; the helper alone is what the guard has to see
    let helper = "\npub fn whole(run: &[Op]) -> Option<Vec<AckResult>> {\n    (run.len() < run[0].unit.len()).then(|| run.iter().map(|o| AckResult::err(o.id.clone(), chorus_core::sync::INCOMPLETE_UNIT, String::new(), false)).collect())\n}\n";
    assert!(caught("crates/chorus-server/src/ingest.rs", &|t| format!("{t}{helper}")), "an external helper");
    // a call moved out of accept_unit, though the file still makes it
    let moved = |t: &str| {
        let gone = t.replacen("chorus_core::sync::unit_refusal(&run, stored)?", "None::<Vec<_>>", 1);
        format!("{gone}\nfn elsewhere() {{\n    chorus_core::sync::unit_refusal(&run, stored);\n}}\n")
    };
    assert!(caught(PUSH, &moved), "a call outside accept_unit");
    // the accepted counter only goes up (Astra d547 r2: a unit is counted once, by its final answers)
    let downs: Vec<&String> =
        sources.iter().filter(|(_, t)| t.contains("ops_accepted.fetch_sub")).map(|(rel, _)| rel).collect();
    assert!(downs.is_empty(), "ops_accepted goes down in {downs:?}");
    // the reference server asks the same two, in its push
    let core = std::fs::read_to_string(root.join(HOME)).unwrap();
    let reference = shipped(&core);
    let on_frame = body(reference, "pub fn on_frame(&mut self, device: &str, frame: Frame, now: i64)");
    for call in ["= unit_refusal(", "match unit_answers("] {
        assert_eq!(on_frame.matches(call).count(), 1, "the reference server's push asks {call}) once");
    }
    let defined = shipped(&core);
    assert_eq!(defined.matches("pub fn unit_refusal").count(), 1);
    assert_eq!(defined.matches("pub fn unit_answers").count(), 1);
}
