//! D-443 guard for I2a2c E1 and E2 (IDENTITY §8.7): whether a tombstone is a change the person deleted
//! for good is answered in one place, `chorus_core::op` (`is_held_erased`, and `held_erased_payload`,
//! which writes it), and a device's rows enter its store in one, `MemStore::put_row`, which is where
//! such a change stays deleted. The scan fails when
//! 1. any other shipped source (Rust, web, Android) spells the marker's key, in code or in a string;
//! 2. core puts a row into a store's `ops` anywhere else, or writes a stored row's payload in place;
//! 3. `put_row` stops asking the marker, or the adopted evidence.
//!
//! The matrix over every way a copy can arrive is core's `device_never_untombstones_held_erase`.

use crate::common;

use common::source_scan::{collect_prod_rs_files, is_ident, lex, test_module_ranges};
use std::path::{Path, PathBuf};

const HOME: &str = "crates/chorus-core/src/op.rs";
const STORE: &str = "crates/chorus-core/src/sync.rs";
/// The device's store and what holds one.
const DEVICE: &[&str] = &[STORE, "crates/chorus-core/src/replica", "crates/chorus-core/src/api"];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// A shipped Rust source without its comments and inline test modules; its strings too, unless `strings`.
fn code(text: &str, strings: bool) -> String {
    let lexed = lex(text);
    let mut out = lexed.code.clone();
    if strings {
        for &(from, to) in &lexed.strings {
            out[from..to].copy_from_slice(&lexed.chars[from..to]);
        }
    }
    for (from, to) in test_module_ranges(&lexed.code) {
        common::source_scan::blank(&mut out, from, to);
    }
    out.into_iter().collect()
}

fn spells_the_marker(text: &str) -> bool {
    text.match_indices("held_erase").any(|(at, w)| {
        !text[..at].chars().next_back().is_some_and(is_ident)
            && !text[at + w.len()..].chars().next().is_some_and(is_ident)
    })
}

/// The body of `fn name`, from its opening brace to the closing one at its own indent.
fn body<'a>(code: &'a str, name: &str) -> &'a str {
    let Some(rest) = code.split(&format!("fn {name}(")).nth(1) else { return "" };
    rest.split("\n    }\n").next().unwrap_or_default()
}

fn violations(rel: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !rel.ends_with(".rs") {
        // a comment counts too: the hosts have no business with it
        return if spells_the_marker(text) { vec![format!("{rel} spells the marker")] } else { out };
    }
    if rel != HOME && spells_the_marker(&code(text, true)) {
        out.push(format!("{rel} spells the marker outside {HOME}"));
    }
    if !DEVICE.iter().any(|d| rel.starts_with(d)) {
        return out;
    }
    let code = code(text, false);
    let tight: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let rows = |w: &str| tight.matches(w).count();
    let puts = rows("self.ops.insert(") + rows("store.ops.insert(") + rows(".ops.entry(") + rows(".ops.extend(");
    let own = if rel == STORE { body(&code, "put_row").matches("self.ops.insert(").count() } else { 0 };
    if puts != own {
        out.push(format!("{rel} puts a row into a store outside `put_row`"));
    }
    if rows(".payload=") != rows(".payload==") {
        out.push(format!("{rel} writes a payload in place"));
    }
    if rel == STORE {
        let put = body(&code, "put_row");
        for asks in ["is_held_erased(", ".erases(", "held_erased_payload("] {
            if !put.contains(asks) {
                out.push(format!("`put_row` no longer asks `{asks}`"));
            }
        }
    }
    out
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            collect(&path, out);
        } else if [".ts", ".js", ".svelte", ".kt"].iter().any(|x| name.ends_with(x)) && !name.contains(".test.") {
            out.push(path);
        }
    }
}

#[test]
fn a_held_erase_is_recognised_in_one_place_and_kept_in_one() {
    let mut files = Vec::new();
    for krate in ["chorus-core", "chorus-server", "chorus-wasm", "chorus-ffi"] {
        collect_prod_rs_files(&repo().join("crates").join(krate).join("src"), &mut files);
    }
    let rust = files.len();
    collect(&repo().join("web/src"), &mut files);
    let web = files.len();
    collect(&repo().join("android/app/src/main"), &mut files);
    assert!(rust > 100 && web > rust + 50 && files.len() > web + 20, "{rust} {web} {}", files.len());
    let mut found = Vec::new();
    let mut seen = Vec::new();
    for path in files {
        let rel = path.strip_prefix(repo()).unwrap().to_string_lossy().replace('\\', "/");
        if rel.split('/').any(|part| part == "tests") {
            continue;
        }
        found.extend(violations(&rel, &std::fs::read_to_string(&path).unwrap()));
        seen.push(rel);
    }
    assert!([HOME, STORE].iter().all(|f| seen.iter().any(|s| s == f)), "the files are where the guard says");
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn planted_bypass() {
    let store = std::fs::read_to_string(repo().join(STORE)).unwrap().replace("\r\n", "\n");
    assert_eq!(violations(STORE, &store), Vec::<String>::new());
    for (rel, planted) in [
        ("crates/chorus-server/src/purge.rs", r#"const P: &str = "{\"purged\":true,\"held_erase\":true}";"#),
        ("crates/chorus-server/src/held.rs", r#"fn f(p: &Value) -> bool { p["held_erase"] == true }"#),
        ("crates/chorus-core/src/replica/held.rs", r#"fn f() { json!({"purged": true, "held_erase": true}); }"#),
        ("web/src/lib/trash.ts", "if (op.payload.held_erase) hide(op)"),
        ("android/app/src/main/kotlin/X.kt", r#"payload.getBoolean("held_erase")"#),
        ("crates/chorus-core/src/replica.rs", "fn f(&mut self) { self.store.ops.insert(id, record); }"),
        ("crates/chorus-core/src/replica.rs", "fn f(&mut self) { self.store\n        .ops\n        .insert(id, r); }"),
        ("crates/chorus-core/src/replica/held.rs", "fn f(o: &mut Op) { o.payload = held_erased_payload(); }"),
        ("crates/chorus-core/src/api.rs", "fn f(&mut self) { self.0.store.ops.extend(rows); }"),
    ] {
        assert!(!violations(rel, planted).is_empty(), "accepted in {rel}: {planted}");
    }
    let second =
        format!("{store}\nimpl MemStore {{\n    fn load(&mut self) {{\n        self.ops.insert(a, b);\n    }}\n}}\n");
    assert!(!violations(STORE, &second).is_empty(), "a second way in");
    for part in ["h.erases(&record)", "is_held_erased(p)"] {
        assert!(store.contains(part), "{part}");
        assert!(!violations(STORE, &store.replacen(part, "false", 1)).is_empty(), "`put_row` without {part}");
    }
    // comments, tests and longer names are not the marker
    let quiet =
        "// held_erase\nfn f() { is_held_erased(p); }\n#[cfg(test)]\nmod tests { const X: &str = \"held_erase\"; }\n";
    assert_eq!(violations("crates/chorus-server/src/held.rs", quiet), Vec::<String>::new());
    assert_eq!(
        violations("crates/chorus-core/src/replica.rs", "fn f() { a.payload == b.payload; }"),
        Vec::<String>::new()
    );
}
