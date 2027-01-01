//! D-443 guard for I2a2c E1 and E2 (IDENTITY §8.7): whether a tombstone is a change the person deleted
//! for good is answered in one place, `chorus_core::op` (`is_held_erased`, and `held_erased_payload`,
//! which writes it), and a device's rows enter its store in one, `MemStore::put_row`, which is where
//! such a change stays deleted. The scan fails when
//! 1. any other shipped source (Rust, web, Android) spells the marker's key, in code or in a string;
//! 2. core, or a host's binding, puts a row into a store's `ops` anywhere else, takes the map or a row of it
//!    mutably (`&mut store.ops`, `get_mut`, ...) outside the functions named here, puts another map in its
//!    place, or writes a stored row's payload in place;
//! 3. `put_row` stops asking the marker, or the adopted evidence;
//! 4. another device source than `sync.rs` asks the bare marker: whether it is final is
//!    `MemStore::erased_for_good`, which also asks whose op it is (D-553).
//!
//! The matrix over every way a copy can arrive is core's `device_never_untombstones_held_erase`.

use crate::common;

use common::source_scan::{collect_prod_rs_files, is_ident, lex, test_module_ranges};
use std::path::{Path, PathBuf};

const HOME: &str = "crates/chorus-core/src/op.rs";
const STORE: &str = "crates/chorus-core/src/sync.rs";
/// The device's store and what holds one.
const DEVICE: &[&str] = &[
    STORE,
    "crates/chorus-core/src/replica",
    "crates/chorus-core/src/api",
    "crates/chorus-wasm/src",
    "crates/chorus-ffi/src",
];
/// Where a stored row may be changed in place: its `seq`, stamps and unit, by the ack and the demotion.
const IN_PLACE: &[&str] = &["ack_sent", "demote_for_restore"];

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
    spells("held_erase", text)
}

/// Whether `text` has `word`, not as a part of a longer name.
fn spells(word: &str, text: &str) -> bool {
    text.match_indices(word).any(|(at, w)| {
        !text[..at].chars().next_back().is_some_and(is_ident)
            && !text[at + w.len()..].chars().next().is_some_and(is_ident)
    })
}

/// The body of `fn name`, from its opening brace to the closing one at its own indent.
fn body<'a>(code: &'a str, name: &str) -> &'a str {
    code.split(&format!("fn {name}(")).nth(1).map_or("", until_end)
}

fn until_end(rest: &str) -> &str {
    rest.split("\n    }\n").next().unwrap_or_default()
}

/// How `tight` (code without spaces) changes a store's rows, apart from what `put_row` is: each use of a
/// field `ops` that enters a row, borrows the map mutably, or assigns it, by the text there.
fn row_writes(tight: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for (at, w) in tight.match_indices(".ops") {
        let rest = &tight[at + w.len()..];
        if rest.chars().next().is_some_and(is_ident) {
            continue;
        }
        let path = |c: char| is_ident(c) || c == '.';
        let from = tight[..at].rfind(|c| !path(c)).map_or(0, |i| i + 1);
        let borrowed = tight[..from].ends_with('&') && tight[from..at].starts_with("mut") && !rest.starts_with('.');
        let enters = [".insert(", ".entry(", ".extend(", ".append(", ".first_entry(", ".last_entry("];
        let changes = [".get_mut(", ".values_mut(", ".iter_mut(", ".range_mut("];
        let assigned = rest.starts_with('=') && !rest.starts_with("==") && !rest.starts_with("=Default::default();");
        if borrowed || assigned || enters.iter().chain(&changes).any(|m| rest.starts_with(m)) {
            let end = rest.char_indices().nth(24).map_or(rest.len(), |(i, _)| i);
            out.push(&tight[from..at + w.len() + end]);
        }
    }
    // a store taken apart, or built around rows
    for (at, w) in tight.match_indices("MemStore{").chain(tight.match_indices("Self{")) {
        let inner = tight[at + w.len()..].split('}').next().unwrap_or_default();
        for field in inner.split(',') {
            if ["ops", "refmutops", "mutops"].contains(&field)
                || field.strip_prefix("ops:").is_some_and(|v| !["Default::default()", "Vec::new()"].contains(&v))
            {
                out.push(field);
            }
        }
    }
    out
}

fn violations(rel: &str, text: &str) -> Vec<String> {
    // a checkout can have either line ending, and [`until_end`] finds a function's end by its lines
    let text = &text.replace("\r\n", "\n");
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
    let bare = |part: &str| part.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let mut allowed = 0;
    if rel == STORE {
        allowed +=
            row_writes(&bare(body(&code, "put_row"))).iter().filter(|w| w.starts_with("self.ops.insert(")).count();
        for name in IN_PLACE {
            // (the trait's own declaration of it too)
            let part: String = code.split(&format!("fn {name}(")).skip(1).map(|r| bare(until_end(r))).collect();
            allowed += row_writes(&part).iter().filter(|w| w.starts_with("self.ops.get_mut(")).count();
            // through the row itself, not a field of it
            let whole = part.split([';', '{', '}', '(', ',']).any(|s| s.starts_with('*') && s.contains('='));
            if whole || ["mem::swap(", "mem::replace(", "mem::take(", ".clone_from("].iter().any(|m| part.contains(m)) {
                out.push(format!("{rel}: `{name}` puts another row in the place of one"));
            }
        }
    }
    let found = row_writes(&tight);
    if found.len() != allowed {
        out.push(format!("{rel} changes a store's rows outside `put_row`: {found:?}"));
    }
    if rel != STORE && spells("is_held_erased", &code) {
        out.push(format!("{rel} asks the bare marker, not `erased_for_good`"));
    }
    if rows(".payload=") != rows(".payload==") {
        out.push(format!("{rel} writes a payload in place"));
    }
    if rel == STORE {
        let put = bare(body(&code, "put_row"));
        // of the row that comes, of the row that is there, of the evidence
        for asks in
            ["!self.erased_for_good(record.op())", "self.erased_for_good(r.op())", ".erases(", "held_erased_payload("]
        {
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
    assert_eq!(violations(STORE, &store.replace('\n', "\r\n")), Vec::<String>::new(), "a CRLF checkout");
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
        // under another name (step 6 review L4)
        ("crates/chorus-core/src/replica.rs", "fn f(&mut self) { let ops = &mut self.store.ops; ops.insert(id, r); }"),
        ("crates/chorus-core/src/replica.rs", "fn f(s: &mut MemStore) { fill(&mut s.ops, rows); }"),
        (
            "crates/chorus-core/src/replica/held.rs",
            "fn f(&mut self) { if let Some(r) = self.store.ops.get_mut(id) { *r = record } }",
        ),
        ("crates/chorus-core/src/replica.rs", "fn f(&mut self) { for r in self.store.ops.values_mut() { fix(r) } }"),
        ("crates/chorus-core/src/replica.rs", "fn f(mut store: MemStore) { store.ops = rows; }"),
        (
            "crates/chorus-core/src/replica.rs",
            "fn f(s: &mut MemStore) { let MemStore { ops, .. } = s; ops.insert(a, b); }",
        ),
        ("crates/chorus-core/src/replica.rs", "fn f() -> MemStore { MemStore { ops: rows, ..Default::default() } }"),
        ("crates/chorus-wasm/src/lib.rs", "fn f(&mut self) { self.0.store.ops.insert(id, r); }"),
        ("crates/chorus-ffi/src/lib.rs", "fn f(r: &mut Replica) { r.store.ops = rows; }"),
        // final without asking whose op it is (M1)
        ("crates/chorus-core/src/replica.rs", "fn f(o: &Op) -> bool { op::is_held_erased(&o.payload) }"),
    ] {
        assert!(!violations(rel, planted).is_empty(), "accepted in {rel}: {planted}");
    }
    let second =
        format!("{store}\nimpl MemStore {{\n    fn load(&mut self) {{\n        self.ops.insert(a, b);\n    }}\n}}\n");
    assert!(!violations(STORE, &second).is_empty(), "a second way in");
    // the same shapes in the store's own file, also inside the functions that may change a row in place
    for planted in [
        "let ops = &mut self.ops; ops.insert(a, b);",
        "if let Some(r) = self.ops.get_mut(id) { *r = record }",
        "self.ops = rows;",
        // (step 6 fixes review L3)
        "let more = Self { ops: rows, ..Default::default() };",
    ] {
        let more = format!("{store}\nimpl MemStore {{\n    fn load(&mut self) {{\n        {planted}\n    }}\n}}\n");
        assert!(!violations(STORE, &more).is_empty(), "accepted in {STORE}: {planted}");
        for name in IN_PLACE {
            // the store's own, which comes after the trait's
            let head = store.rfind(&format!("fn {name}(")).unwrap();
            let head = store[head..].find("{\n").map(|i| head + i + 2).unwrap();
            let more = format!("{}        {planted}\n{}", &store[..head], &store[head..]);
            assert!(!violations(STORE, &more).is_empty(), "accepted in `{name}`: {planted}");
        }
    }
    // a whole row, not at the start of a statement
    let head = store.rfind("fn ack_sent(").unwrap();
    let head = store[head..].find("{\n").map(|i| head + i + 2).unwrap();
    let more = format!("{}        let _ = (*r = record);\n{}", &store[..head], &store[head..]);
    assert!(!violations(STORE, &more).is_empty(), "accepted in `ack_sent`");
    for part in ["h.erases(&record)", "!self.erased_for_good(record.op())", "self.erased_for_good(r.op())"] {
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
