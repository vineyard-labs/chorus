//! D-443 guard for I2a2b (D-548, IDENTITY §3.2): a remap's plan becomes ops in one module,
//! `src/remap/plan.rs`, and that module is asked in two places only: the end of every live store
//! (`ingest::store_and_project`), and the activation that writes an account's first checkpoint
//! (`held::activate_checkpoints`, I2a2c step 10: allowed here, not there yet). Start-up asks it once
//! more, through `catch_up`. The caller matrix is `identity::remap_unpack`.

use crate::common;

use common::source_scan::{blank, collect_prod_rs_files, is_ident, lex, test_module_ranges};
use std::path::Path;

const HOME: &str = "chorus-server/src/remap/plan.rs";
/// The shape of a plan is core's.
const SHAPE: &str = "chorus-core/src/identity/plan.rs";

/// Who may call what the module offers: (name, file, function).
const CALLERS: &[(&str, &str, &str)] = &[
    ("after_ledger", "chorus-server/src/ingest.rs", "store_and_project"),
    ("after_ledger", "chorus-server/src/held.rs", "activate_checkpoints"),
    ("catch_up", "chorus-server/src/lib.rs", "open_for_server"),
];

struct Source {
    /// Comments, string contents and inline test modules blanked.
    code: String,
    strings: Vec<String>,
}

fn source(text: &str) -> Source {
    let lexed = lex(text);
    let tests = test_module_ranges(&lexed.code);
    let mut code = lexed.code.clone();
    for (from, to) in &tests {
        blank(&mut code, *from, *to);
    }
    let shipped = |at: usize| !tests.iter().any(|(from, to)| (*from..*to).contains(&at));
    let strings = lexed.strings.iter().filter(|(s, _)| shipped(*s));
    let strings = strings.map(|(s, e)| lexed.chars[*s..*e].iter().collect()).collect();
    Source { code: code.into_iter().collect(), strings }
}

fn words<'a>(code: &'a str, w: &'a str) -> impl Iterator<Item = usize> + 'a {
    code.match_indices(w).map(|(at, _)| at).filter(move |at| {
        !code[..*at].chars().next_back().is_some_and(is_ident)
            && !code[at + w.len()..].chars().next().is_some_and(is_ident)
    })
}

/// The function whose body, or signature, `at` is in: the last one named before it.
fn function(code: &str, at: usize) -> &str {
    let Some(f) = words(&code[..at], "fn").last() else { return "" };
    let name = code[f + 2..].trim_start();
    &name[..name.find(|c| !is_ident(c)).unwrap_or(name.len())]
}

fn violations(rel: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    if rel == HOME {
        return out;
    }
    let Source { code, strings } = source(text);
    let server = rel.starts_with("chorus-server/");
    // an entry's kind that is no op kind: whoever names it reads entries
    if rel != SHAPE && strings.iter().any(|s| s == "handle.move") {
        out.push(format!("{rel} reads a plan's handle moves outside {HOME}"));
    }
    if !server {
        return out;
    }
    if strings.iter().any(|s| s == "plan" || s.starts_with("/plan") || s.starts_with("$.plan")) {
        out.push(format!("{rel} reads a remap's plan outside {HOME}"));
    }
    for w in ["plan_problem", "EDIT_KINDS", "MAX_EDITS", "new_v5"] {
        if words(&code, w).next().is_some() {
            out.push(format!("{rel} names `{w}` outside {HOME}"));
        }
    }
    for name in ["store_unpacked", "close_unpacked"] {
        for at in words(&code, name) {
            if !(rel == "chorus-server/src/ingest.rs" && function(&code, at) == name) {
                out.push(format!("{rel} stores an unpacked op (`{name}`) outside {HOME}"));
            }
        }
    }
    for name in ["after_ledger", "catch_up"] {
        for at in words(&code, name) {
            let called = code[at + name.len()..].trim_start().starts_with('(');
            let statement = code[..at].rfind([';', '}']).map_or(0, |i| i + 1);
            let imported = code[statement..at].split_whitespace().any(|w| w == "use") || code[..at].ends_with("plan::");
            let inside = function(&code, at);
            if (called || imported) && !CALLERS.contains(&(name, rel, inside)) {
                out.push(format!("{rel} asks for an unpack (`{name}`) in `{inside}`"));
            }
        }
    }
    out
}

fn crate_sources() -> Vec<(String, String)> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut out = Vec::new();
    for krate in ["chorus-server", "chorus-core", "chorus-wasm", "chorus-ffi"] {
        let mut files = Vec::new();
        collect_prod_rs_files(&crates.join(krate).join("src"), &mut files);
        for path in files {
            let rel = path.strip_prefix(&crates).unwrap().to_string_lossy().replace('\\', "/");
            // a test file below a module's `tests/` folder is not shipped
            if !rel.split('/').any(|part| part == "tests") {
                out.push((rel, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    out
}

#[test]
fn a_plan_becomes_ops_in_one_module() {
    let sources = crate_sources();
    let found: Vec<String> = sources.iter().flat_map(|(rel, text)| violations(rel, text)).collect();
    assert_eq!(found, Vec::<String>::new());
    let text = |want: &str| &sources.iter().find(|(rel, _)| rel == want).unwrap_or_else(|| panic!("no {want}")).1;
    let home = source(text(HOME));
    assert!(home.strings.iter().any(|s| s == "handle.move"), "the module is where the guard says");
    assert!(source(text(SHAPE)).strings.iter().any(|s| s == "handle.move"));
    // and both sites that exist today do ask it
    for (name, rel, inside) in [CALLERS[0], CALLERS[2]] {
        let code = source(text(rel)).code;
        assert_eq!(words(&code, name).filter(|at| function(&code, *at) == inside).count(), 1, "{rel} {name}");
    }
}

#[test]
fn planted_bypass() {
    let server = "chorus-server/src/reconcile.rs";
    for planted in [
        "fn f() { if e[\"kind\"] == \"handle.move\" { g(); } }",
        "fn f() { for e in o.payload[\"plan\"][\"edits\"].as_array() { g(e); } }",
        "fn f() { o.payload.pointer(\"/plan/edits\"); }",
        "const Q: &str = \"$.plan.edits\";",
        "use chorus_core::identity::plan::{MAX_EDITS, plan_problem};",
        "fn f() { Uuid::new_v5(&id, b\"edits:0\"); }",
        "fn f() { crate::ingest::store_unpacked(conn, o, now)?; }",
        "fn f() { crate::ingest::close_unpacked(conn, &ops, &mut record, now)?; }",
        "fn f() { crate::remap::plan::after_ledger(conn, a, &l, now)?; }",
        "use crate::remap::plan::after_ledger as quiet;",
        "use crate::{db, remap::plan::{after_ledger}};",
        "fn f() { let g = plan::after_ledger; }",
        "fn f() { remap::plan::catch_up(&conn, now, b)?; }",
    ] {
        assert!(!violations(server, planted).is_empty(), "accepted {planted}");
    }
    let ask = |f: &str| format!("fn {f}() {{ crate::remap::plan::after_ledger(conn, a, &l, now)?; }}");
    // the right file, another function: a second hook on the way of an op
    assert!(!violations("chorus-server/src/ingest.rs", &ask("store")).is_empty());
    assert!(!violations("chorus-server/src/held.rs", &ask("repair_account")).is_empty());
    assert!(!violations("chorus-core/src/replica.rs", "fn f() { k == \"handle.move\"; }").is_empty());
    assert!(!violations("chorus-ffi/src/lib.rs", "fn f() { k == \"handle.move\"; }").is_empty());

    assert_eq!(violations("chorus-server/src/ingest.rs", &ask("store_and_project")), Vec::<String>::new());
    // I2a2c step 10's site
    assert_eq!(violations("chorus-server/src/held.rs", &ask("activate_checkpoints")), Vec::<String>::new());
    // a comment, a test module and a variable of the name are none of it
    let quiet = "// \"handle.move\"\nfn f() { let after_ledger = 1; g(after_ledger); }\n#[cfg(test)]\nmod tests { fn g() { x(\"plan\"); } }\n";
    assert_eq!(violations(server, quiet), Vec::<String>::new());
    assert_eq!(violations(HOME, "fn f() { x(\"handle.move\"); }"), Vec::<String>::new());
}
