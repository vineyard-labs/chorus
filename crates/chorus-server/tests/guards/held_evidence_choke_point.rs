//! D-443 guard for I2a2a step 4 (IDENTITY §8.3): which held evidence a device is sent, and whether
//! it is sent any, is answered in one module, `src/held/evidence.rs`. No other shipped server source
//! builds a `HeldEvidence` frame, cuts a snapshot with core's `held_wire`, or reads `CAP_IDENT3` to
//! decide it (the release switch itself, `held::is_enabled`, is the one other reader). The three
//! delivery points (the Welcome in `app/sync.rs`, the live fan-out there, the paged hand-off in
//! `app/paged.rs`) reach the module; nothing else does. The caller matrix is the server's
//! `sync::tests::held` and `held::evidence::tests`.

use crate::common;

use common::source_scan::{collect_prod_rs_files, lex, test_module_ranges};
use std::path::{Path, PathBuf};

const HOME: &str = "src/held/evidence.rs";
/// The release switch reads the cap list once, for every held path.
const SWITCH: &str = "src/held.rs";
const CALLERS: &[&str] = &["src/app/paged.rs", "src/app/sync.rs"];

/// The code of a shipped source: comments, string contents and inline test modules blanked.
fn code(text: &str) -> String {
    let lexed = lex(text);
    let mut code = lexed.code.clone();
    for (from, to) in test_module_ranges(&lexed.code) {
        common::source_scan::blank(&mut code, from, to);
    }
    code.into_iter().collect()
}

fn word(code: &str, w: &str) -> bool {
    code.match_indices(w).any(|(at, _)| {
        let before = code[..at].chars().next_back();
        let after = code[at + w.len()..].chars().next();
        !before.is_some_and(common::source_scan::is_ident) && !after.is_some_and(common::source_scan::is_ident)
    })
}

/// What `rel` (a path under the crate, `/`-separated) may not do; empty when it is clean.
fn violations(rel: &str, text: &str) -> Vec<String> {
    let code = code(text);
    let mut out = Vec::new();
    if rel != HOME {
        for w in ["HeldEvidence", "held_wire", "to_frames", "assemble"] {
            if word(&code, w) {
                out.push(format!("{rel} names `{w}` outside {HOME}"));
            }
        }
        if rel != SWITCH && word(&code, "CAP_IDENT3") {
            out.push(format!("{rel} reads CAP_IDENT3 outside {HOME} and the release switch"));
        }
        let calls = code.contains("evidence::frames(")
            || code.contains("evidence::chunks(")
            || code.contains("evidence::snapshot(");
        if calls && !CALLERS.contains(&rel) {
            out.push(format!("{rel} sends held evidence outside the three delivery points"));
        }
        // a cached snapshot is sent only to a device the module says reads it
        if code.contains("evidence::chunks(") && !code.contains("evidence::wanted(") {
            out.push(format!("{rel} sends held chunks without asking `evidence::wanted`"));
        }
    }
    out
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn rel(path: &Path) -> String {
    path.strip_prefix(root()).unwrap().to_string_lossy().replace('\\', "/")
}

#[test]
fn held_evidence_is_answered_in_one_module() {
    let mut files = Vec::new();
    collect_prod_rs_files(&root().join("src"), &mut files);
    let mut found = Vec::new();
    let mut reached = Vec::new();
    for path in &files {
        let rel = rel(path);
        // a test helper file below a module's `tests/` folder is not shipped
        if rel.split('/').any(|part| part == "tests") {
            continue;
        }
        let text = std::fs::read_to_string(path).unwrap();
        found.extend(violations(&rel, &text));
        if code(&text).contains("held::evidence::") {
            reached.push(rel);
        }
    }
    assert!(files.iter().any(|p| rel(p) == HOME), "the module is where the guard says");
    assert_eq!(found, Vec::<String>::new());
    assert_eq!(reached, CALLERS, "every delivery point reaches the module, and nothing else does");
}

#[test]
fn planted_bypass() {
    for planted in [
        "fn f() { q.frame(Frame::HeldEvidence { snapshot: s, chunk: 0 }); }",
        "use chorus_core::identity::held_wire;",
        "fn f() { let f = to_frames(&s, 512); }",
        "fn f() -> bool { caps.iter().any(|c| c == CAP_IDENT3) }",
    ] {
        assert!(!violations("src/app/routes.rs", planted).is_empty(), "accepted {planted}");
    }
    assert!(!violations("src/notifier.rs", "fn f() { crate::held::evidence::frames(c, a, e, k, 1)?; }").is_empty());
    let unasked = "fn f() { crate::held::evidence::chunks(c, a, e, 1)?; }";
    assert!(!violations("src/app/sync.rs", unasked).is_empty());
    // the same words in a comment, a string or a test module are not code
    let quiet = "// Frame::HeldEvidence\nfn f() { let s = \"held_wire CAP_IDENT3\"; }\n#[cfg(test)]\nmod tests { fn g() { to_frames(); } }\n";
    assert_eq!(violations("src/app/routes.rs", quiet), Vec::<String>::new());
    assert_eq!(violations(HOME, "fn f() { held_wire::to_frames(&s, 1); CAP_IDENT3; }"), Vec::<String>::new());
}
