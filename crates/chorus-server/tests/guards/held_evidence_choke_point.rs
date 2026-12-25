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
            || code.contains("evidence::snapshot(")
            || code.contains("evidence::package(")
            || code.contains("evidence::welcome(");
        if calls && !CALLERS.contains(&rel) {
            out.push(format!("{rel} sends held evidence outside the three delivery points"));
        }
        // a cached snapshot is sent only to a device the module says reads it
        if (code.contains("evidence::chunks(") || code.contains("evidence::package("))
            && !code.contains("evidence::wanted(")
        {
            out.push(format!("{rel} sends held chunks without asking `evidence::wanted`"));
        }
    }
    out
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

/// The shipped sources of the crate at `root`, what is wrong in them, and which reach the module.
fn scan(root: &Path) -> [Vec<String>; 3] {
    let mut files = Vec::new();
    collect_prod_rs_files(&root.join("src"), &mut files);
    let rel = |path: &Path| path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
    let mut found = Vec::new();
    let mut reached = Vec::new();
    for path in &files {
        let rel = rel(path);
        let text = std::fs::read_to_string(path).unwrap();
        found.extend(violations(&rel, &text));
        if code(&text).contains("held::evidence::") {
            reached.push(rel);
        }
    }
    [files.iter().map(|p| rel(p)).collect(), found, reached]
}

#[test]
fn held_evidence_is_answered_in_one_module() {
    let [files, found, reached] = scan(&root());
    assert!(files.iter().any(|p| p == HOME), "the module is where the guard says");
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
    let unasked = "fn f() { q.held(crate::held::evidence::package(&s, 1)); }";
    assert!(!violations("src/app/sync.rs", unasked).is_empty());
    let elsewhere = "fn f() { crate::held::evidence::welcome(c, a, e, k, 1)?; }";
    assert!(!violations("src/app/routes.rs", elsewhere).is_empty());
    // the same words in a comment, a string or a test module are not code
    let quiet = "// Frame::HeldEvidence\nfn f() { let s = \"held_wire CAP_IDENT3\"; }\n#[cfg(test)]\nmod tests { fn g() { to_frames(); } }\n";
    assert_eq!(violations("src/app/routes.rs", quiet), Vec::<String>::new());
    assert_eq!(violations(HOME, "fn f() { held_wire::to_frames(&s, 1); CAP_IDENT3; }"), Vec::<String>::new());
}

/// The device side: a device folds its held evidence in one place (`replica/held.rs`, through
/// core's shared `held::restore_evidence`), puts chunks together there, and the hosts read its
/// answer through one function (`api`'s `held_answer`, as `heldView` and `canEraseHeld`).
fn device_violations(rel: &str, text: &str) -> Vec<String> {
    let code = code(text);
    let mut out = Vec::new();
    let device = rel.starts_with("chorus-core/src/replica") || rel.starts_with("chorus-core/src/api");
    let host = rel.starts_with("chorus-wasm/") || rel.starts_with("chorus-ffi/");
    if rel != "chorus-core/src/replica/held.rs" {
        if word(&code, "assemble") && rel != "chorus-core/src/identity/held_wire.rs" {
            out.push(format!("{rel} puts held chunks together outside replica/held.rs"));
        }
        if device || host {
            for w in ["restore_evidence", "restore_evidence_to_erase", "fold_with_unproven", "fold_frontier"] {
                if word(&code, w) {
                    out.push(format!("{rel} folds held evidence outside replica/held.rs"));
                }
            }
        }
    }
    if host && code.contains("held::") {
        out.push(format!("{rel} reads the held view past `held_answer`"));
    }
    if rel == "chorus-core/src/api.rs" {
        let reads = code.matches("replica::held::").count();
        let inside = code
            .split("fn held_answer(")
            .nth(1)
            .map_or(0, |rest| rest.split("\n    }\n").next().unwrap_or_default().matches("replica::held::").count());
        if reads != inside {
            out.push(format!("{rel} reads the held view outside `held_answer`"));
        }
    }
    out
}

/// What is wrong in the shipped device sources below `crates`, and how many hosts answer.
fn device_scan(crates: &Path) -> (Vec<String>, usize) {
    let mut found = Vec::new();
    let mut hosts = 0;
    for krate in ["chorus-core", "chorus-wasm", "chorus-ffi"] {
        let mut files = Vec::new();
        collect_prod_rs_files(&crates.join(krate).join("src"), &mut files);
        for path in files {
            let rel = format!(
                "{krate}/{}",
                path.strip_prefix(crates.join(krate)).unwrap().to_string_lossy().replace('\\', "/")
            );
            let text = std::fs::read_to_string(&path).unwrap();
            found.extend(device_violations(&rel, &text));
            if krate != "chorus-core" {
                hosts += usize::from(text.contains("held_answer(r#\"{\"view\":true}\"#)"));
                hosts += usize::from(text.contains("held_answer(&question)"));
            }
        }
    }
    (found, hosts)
}

#[test]
fn a_device_folds_and_answers_held_evidence_in_one_place() {
    let (found, hosts) = device_scan(&root().join(".."));
    assert_eq!(found, Vec::<String>::new());
    assert_eq!(hosts, 4, "wasm and FFI each export heldView and canEraseHeld through `held_answer`");
}

/// What a host's binding `name` does, without its spaces; empty when there is none.
fn binding(text: &str, name: &str) -> String {
    let lexed = lex(text);
    let code: String = lexed.code.iter().collect();
    let Some(at) = code.find(&format!("fn {name}(")) else { return String::new() };
    // (offsets of the code are those of the text: only strings and comments are blanked)
    let text: String = text.chars().skip(code[..at].chars().count()).collect();
    text.split("\n    }\n")
        .next()
        .unwrap_or_default()
        .split('{')
        .skip(1)
        .collect::<Vec<_>>()
        .join("{")
        .split_whitespace()
        .collect()
}

/// What is wrong with a host's held bindings, where `core` is its replica: each is core's answer and nothing beside
/// it, the same on both, so that core's tests of it (`replica::held::tests::answer`) hold for the web and Android.
fn host_problems(text: &str, core: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (name, want) in [
        ("held_view", format!(r##"wrap({core}.held_answer(r#"{{"view":true}}"#))"##)),
        (
            "can_erase_held",
            format!(
                "letquestion=serde_json::json!({{\"can_erase\":item_id}}).to_string();\
                 Ok(wrap({core}.held_answer(&question))?==\"true\")"
            ),
        ),
        ("deferred_count", format!("{core}.deferred_count()")),
    ] {
        let body = binding(text, name);
        // (JavaScript has no u64)
        if body.strip_suffix("asu32").unwrap_or(&body) != want {
            out.push(format!("{name}: {body}"));
        }
    }
    if text.contains("held_items") || text.contains("heldItems") {
        out.push("the old list of items is still there".into());
    }
    out
}

#[test]
fn wasm_and_ffi_held_view_conformance() {
    let mut texts = Vec::new();
    for (krate, core) in [("chorus-wasm", "self.0"), ("chorus-ffi", "self.lock()")] {
        let text = std::fs::read_to_string(root().join("..").join(krate).join("src/lib.rs")).unwrap();
        assert_eq!(host_problems(&text, core), Vec::<String>::new(), "{krate}");
        texts.push((text, core));
    }
    // each rule, broken once
    for (text, core) in &texts {
        for (good, bad) in [
            (r##"held_answer(r#"{"view":true}"#)"##, r##"held_answer(r#"{"items":true}"#)"##),
            (r##".held_answer(r#"{"view":true}"#))"##, r##".held_answer(r#"{"view":true}"#).or(Ok("{}".into())))"##),
            (".deferred_count()", ".pending_count()"),
            (r#"== "true")"#, r#"!= "false")"#),
            ("fn held_view(", "fn held_items("),
        ] {
            assert!(text.contains(good), "{good}");
            assert!(!host_problems(&text.replacen(good, bad, 1), core).is_empty(), "accepted {bad}");
        }
    }
}

/// A shipped module is scanned wherever it lies: that a folder is called `tests` makes it no test.
#[test]
fn planted_bypass_in_a_folder_called_tests() {
    let dir = common::TestDir::new("held-evidence-scan");
    for krate in ["chorus-server", "chorus-core", "chorus-wasm", "chorus-ffi"] {
        std::fs::create_dir_all(dir.join(krate).join("src/replica/tests")).unwrap();
    }
    for (krate, planted) in [
        ("chorus-server", "fn f() { let f = to_frames(&s, 512); }"),
        ("chorus-core", "fn f() { held::restore_evidence(a, &ops, &e, &s); }"),
    ] {
        let src = dir.join(krate).join("src");
        std::fs::write(src.join("replica/tests/x.rs"), planted).unwrap();
        std::fs::write(src.join("replica/tests.rs"), "mod x;").unwrap();
        for (declared, want) in [("mod tests;", 1), ("#[cfg(test)]\nmod tests;", 0)] {
            std::fs::write(src.join("replica.rs"), declared).unwrap();
            let found =
                if krate == "chorus-server" { scan(&dir.join(krate))[1].clone() } else { device_scan(dir.path()).0 };
            assert_eq!(found.len(), want, "{krate}, {declared}: {found:?}");
        }
    }
}

#[test]
fn planted_device_bypass() {
    let fold = "fn f() { held::restore_evidence(a, &ops, &e, &s); }";
    assert!(!device_violations("chorus-core/src/replica.rs", fold).is_empty());
    let one = "fn f() { held::restore_evidence_to_erase(a, &ops, &e, &s, op); }";
    assert!(!device_violations("chorus-core/src/replica.rs", one).is_empty());
    assert!(!device_violations("chorus-wasm/src/lib.rs", "fn f() { replica::held::items(None); }").is_empty());
    assert!(!device_violations("chorus-core/src/sync.rs", "fn f() { held_wire::assemble(&mut s, f); }").is_empty());
    let api = "impl X {\n    fn held_answer(&mut self) {\n        replica::held::items(v);\n    }\n    fn other(&self) {\n        replica::held::can_erase(v, i);\n    }\n}\n";
    assert!(!device_violations("chorus-core/src/api.rs", api).is_empty());
    let good = "impl X {\n    fn held_answer(&mut self) {\n        replica::held::items(v);\n    }\n}\n";
    assert_eq!(device_violations("chorus-core/src/api.rs", good), Vec::<String>::new());
    assert_eq!(device_violations("chorus-core/src/replica/held.rs", fold), Vec::<String>::new());
}
