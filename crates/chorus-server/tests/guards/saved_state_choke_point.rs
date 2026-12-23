//! D-443-style guard for r9 A (SYNC §6.5 invariants): **one** builder turns what a device saved into
//! a replica's working state — a cold start, a reload, journal replay, a web tab taking over and
//! Android all come through it, and nothing else reconstructs state from saved rows.
//!
//! The builder is `Replica::begin` (the saved metadata) → `Replica::add_ops` (every saved row,
//! admitted against that metadata by `MemStore::admit_saved`: tombstones, the scope list) →
//! `Replica::settle_saved` (through `Replica::adopt` or `Replica::restore`). Hosts reach it through
//! one function each: `SyncClient.openSaved` on the web, the single `CoreReplica.restore` on Android.
//!
//! The scan fails when:
//! 1. a second way in exists in core: a `reload_meta` / `absorb_saved` (the takeover merges of
//!    rounds 4–8), `admit_saved` called outside `Replica::add_ops`, `restore` not being
//!    `begin` + `add_ops` + `settle_saved`, `adopt` not ending in `settle_saved`, or a saved store
//!    field assigned wholesale outside `Replica::begin`;
//! 2. the web builds or feeds a replica from the disk outside `openSaved` (`WebReplica.begin`,
//!    `WebReplica.restore`, `new WebReplica`, `loadOps`), or calls a `reloadMeta`;
//! 3. Android restores a replica in more than one place;
//! 4. the web applies what another tab saved to a replica from a message (`.absorb(`): a tab that
//!    doesn't sync builds again from what is saved whenever the syncing tab commits (D-481);
//! 5. the web calls the legacy replica contract (`takeChanges`, `onFrame`, `addOps`, `adoptLocal`,
//!    …): it is on the record-aware one (D-488 phase 2C), and a host keeps to one contract, so a
//!    legacy reader never meets a record row and no row or frame is parsed and written again in
//!    JavaScript;
//! 6. Android calls the legacy contract (`CoreReplica.restore(`, `.takeChanges(`, `.onFrame(`, a replica's
//!    `create`/`tick`/`recheck`/`importPluralkit`), or lets Room drop the saved replica on a version it can't
//!    open (`fallbackToDestructiveMigration…`): it is on the record-aware contract behind Room version 2.
//!
//! `guard_catches_planted_duplicates` plants each kind of second builder and requires a violation.

use crate::common;

use common::source_scan::{block_end, collect_rs_files, is_ident, keyword_at, lex, skip_ws, test_module_ranges};
use std::path::{Path, PathBuf};

const CORE_REPLICA: &str = "crates/chorus-core/src/replica.rs";
const WEB_CLIENT: &str = "web/src/lib/sync/client.ts";
const WEB_PERSIST: &str = "web/src/lib/sync/persist.ts";
const ANDROID_MAIN: &str = "android/app/src/main/kotlin/garden/vayne/chorus/data/Chorus.kt";

/// Names that only a second builder would have.
const FORBIDDEN_FNS: &[&str] = &["reload_meta", "absorb_saved", "reloadMeta", "absorbSaved"];
/// Saved fields of the store; outside `Replica::begin` none is assigned from another store.
const SAVED_FIELDS: &[&str] = &["ops", "scopes", "restoring", "cursors", "dropped", "epoch", "rejected"];
/// What feeds a web replica from the disk; only `openSaved` may (and `persist.ts` defines `loadOps`).
/// `WebReplica.restoreRecords(` is the record-aware contract's restore (D-488 phase 2C item 5).
const WEB_BUILDERS: &[&str] =
    &["WebReplica.begin(", "WebReplica.restore(", "WebReplica.restoreRecords(", "new WebReplica(", "loadOps("];
/// The legacy contract's calls on a web replica; the web is on the record-aware one (D-488 phase 2C).
const WEB_LEGACY: &[&str] = &[
    ".takeChanges(",
    ".onFrame(",
    ".addOps(",
    ".adoptLocal(",
    "WebReplica.restore(",
    // `SyncClient` has its own `create`, `importPluralkit` and `recheckAll`: only a replica's count
    "replica.importPluralkit(",
    "replica!.importPluralkit(",
    "replica.create(",
    "replica.tick(",
    "replica.recheck(",
    "replica!.create(",
    "replica!.tick(",
    "replica!.recheck(",
];
/// Android's restores, legacy and record-aware: together they occur exactly once.
const ANDROID_BUILDERS: &[&str] = &["CoreReplica.restore(", "CoreReplica.restoreRecords("];
/// The legacy contract on Android, and Room's destructive fallbacks (D-488 phase 2C). A pattern that starts with a
/// name only matches where that name starts (`r.create(`, not `Chooser.create(`).
const ANDROID_LEGACY: &[&str] = &[
    "CoreReplica.restore(",
    ".takeChanges(",
    ".onFrame(",
    "r.create(",
    "r.tick(",
    "r.recheck(",
    "r.importPluralkit(",
    "replica.create(",
    "replica.tick(",
    "replica.recheck(",
    "replica.importPluralkit(",
    "replica?.create(",
    "replica?.tick(",
    "replica?.recheck(",
    "replica?.importPluralkit(",
    "replica!!.create(",
    "replica!!.tick(",
    "replica!!.recheck(",
    "replica!!.importPluralkit(",
    "fallbackToDestructiveMigration",
];

fn line_of(chars: &[char], pos: usize) -> usize {
    chars[..pos.min(chars.len())].iter().filter(|c| **c == '\n').count() + 1
}

fn in_ranges(ranges: &[(usize, usize)], pos: usize) -> bool {
    ranges.iter().any(|(a, b)| pos >= *a && pos < *b)
}

/// Every `fn name` in `code` with the char range of its body (none for a declaration).
fn fn_ranges(code: &[char]) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    for at in keyword_at(code, "fn") {
        let mut i = skip_ws(code, at + 2);
        let start = i;
        while i < code.len() && is_ident(code[i]) {
            i += 1;
        }
        let name: String = code[start..i].iter().collect();
        let mut j = i;
        while j < code.len() && code[j] != '{' && code[j] != ';' {
            j += 1;
        }
        if j < code.len() && code[j] == '{' {
            out.push((name, j, block_end(code, j)));
        }
    }
    out
}

fn body_calls(code: &[char], (from, to): (usize, usize), name: &str) -> bool {
    keyword_at(code, name)
        .into_iter()
        .any(|p| p >= from && p < to && code.get(skip_ws(code, p + name.len())) == Some(&'('))
}

fn scan_rust(rel: &str, text: &str) -> Vec<String> {
    let lexed = lex(text);
    let code = &lexed.code;
    let excluded = test_module_ranges(code);
    let fns: Vec<(String, usize, usize)> =
        fn_ranges(code).into_iter().filter(|(_, a, _)| !in_ranges(&excluded, *a)).collect();
    let enclosing = |pos: usize| fns.iter().rfind(|(_, a, b)| pos >= *a && pos < *b).map(|(n, ..)| n.as_str());
    let mut v = Vec::new();
    for (name, a, _) in &fns {
        if FORBIDDEN_FNS.contains(&name.as_str()) {
            v.push(format!(
                "{rel}:{}: `fn {name}` is a second way to build a replica from what is saved",
                line_of(&lexed.chars, *a)
            ));
        }
    }
    for p in keyword_at(code, "admit_saved") {
        let defines = p >= 3 && code[..p].iter().rev().skip_while(|c| c.is_whitespace()).take(2).eq(['n', 'f'].iter());
        if defines || in_ranges(&excluded, p) || code.get(skip_ws(code, p + "admit_saved".len())) != Some(&'(') {
            continue;
        }
        if !(rel == CORE_REPLICA && enclosing(p) == Some("add_ops")) {
            v.push(format!("{rel}:{}: `admit_saved` is called outside `Replica::add_ops`", line_of(&lexed.chars, p)));
        }
    }
    for field in SAVED_FIELDS {
        let pat: Vec<char> = format!("store.{field}").chars().collect();
        for p in 0..code.len().saturating_sub(pat.len()) {
            if code[p..p + pat.len()] != pat[..] || (p > 0 && is_ident(code[p - 1])) || in_ranges(&excluded, p) {
                continue;
            }
            let after = skip_ws(code, p + pat.len());
            let assigns = code.get(after) == Some(&'=') && code.get(after + 1) != Some(&'=');
            if assigns && !(rel == CORE_REPLICA && enclosing(p) == Some("begin")) {
                v.push(format!(
                    "{rel}:{}: `store.{field} = …` outside `Replica::begin` rebuilds saved state a second way",
                    line_of(&lexed.chars, p)
                ));
            }
        }
    }
    if rel == CORE_REPLICA {
        let get = |n: &str| fns.iter().find(|(name, ..)| name == n).map(|(_, a, b)| (*a, *b));
        match get("restore") {
            Some(r) if ["begin", "add_ops", "settle_saved"].iter().all(|c| body_calls(code, r, c)) => {}
            _ => v.push(format!("{rel}: `Replica::restore` must be `begin` + `add_ops` + `settle_saved`")),
        }
        match get("adopt") {
            Some(r) if body_calls(code, r, "settle_saved") => {}
            _ => v.push(format!("{rel}: `Replica::adopt` must end the build with `settle_saved`")),
        }
        match get("add_ops") {
            Some(r) if body_calls(code, r, "admit_saved") => {}
            _ => v.push(format!("{rel}: `Replica::add_ops` must admit each saved row with `admit_saved`")),
        }
    }
    v
}

/// TypeScript or Kotlin with comments and string contents blanked (positions kept).
fn strip_c_like(text: &str) -> Vec<char> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = chars.clone();
    let mut i = 0;
    let n = chars.len();
    let blank = |out: &mut Vec<char>, a: usize, b: usize| {
        for c in out.iter_mut().take(b.min(n)).skip(a) {
            if *c != '\n' {
                *c = ' ';
            }
        }
    };
    while i < n {
        match chars[i] {
            '/' if chars.get(i + 1) == Some(&'/') => {
                let s = i;
                while i < n && chars[i] != '\n' {
                    i += 1;
                }
                blank(&mut out, s, i);
            }
            '/' if chars.get(i + 1) == Some(&'*') => {
                let s = i;
                i += 2;
                while i + 1 < n && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                i += 2;
                blank(&mut out, s, i);
            }
            q @ ('\'' | '"' | '`') => {
                let s = i + 1;
                i += 1;
                while i < n && chars[i] != q {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                blank(&mut out, s, i);
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

fn find_all(code: &[char], pat: &str) -> Vec<usize> {
    let p: Vec<char> = pat.chars().collect();
    (0..code.len().saturating_sub(p.len() - 1)).filter(|&i| code[i..i + p.len()] == p[..]).collect()
}

/// The body of the TypeScript method `name` (`name(` followed by a `{` block before any `;`).
fn ts_method(code: &[char], name: &str) -> Option<(usize, usize)> {
    for at in find_all(code, &format!("async {name}(")).into_iter().chain(find_all(code, &format!(" {name}("))) {
        // past the parameters and a return type (`Promise<{ a: B }>`): the body is the first `{`
        // outside both
        let (mut j, mut depth, mut angle) = (at, 0i32, 0i32);
        while j < code.len() {
            match code[j] {
                '(' => depth += 1,
                ')' => depth -= 1,
                '<' if depth == 0 => angle += 1,
                '>' if depth == 0 => angle -= 1,
                '{' if depth == 0 && angle == 0 => return Some((j, block_end(code, j))),
                ';' if depth == 0 && angle == 0 => break,
                _ => {}
            }
            j += 1;
        }
    }
    None
}

fn scan_web(rel: &str, text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let code = strip_c_like(text);
    let mut v = Vec::new();
    for name in ["reloadMeta", "absorbSaved"] {
        for p in find_all(&code, name) {
            v.push(format!("{rel}:{}: `{name}` merges saved state into a replica a second way", line_of(&chars, p)));
        }
    }
    for p in find_all(&code, ".absorb(") {
        v.push(format!(
            "{rel}:{}: `.absorb(` applies another tab's delta to a replica; a follower builds again from what is saved (D-481)",
            line_of(&chars, p)
        ));
    }
    for pat in WEB_LEGACY {
        for p in find_all(&code, pat) {
            v.push(format!(
                "{rel}:{}: `{pat}` is the legacy replica contract; the web keeps to the record-aware one",
                line_of(&chars, p)
            ));
        }
    }
    let allowed = if rel == WEB_CLIENT { ts_method(&code, "openSaved") } else { None };
    if rel == WEB_CLIENT && allowed.is_none() {
        v.push(format!("{rel}: `openSaved`, the one builder of a replica from what is saved, is missing"));
    }
    for pat in WEB_BUILDERS {
        for p in find_all(&code, pat) {
            if p > 0 && is_ident(code[p - 1]) {
                continue;
            }
            let defines =
                rel == WEB_PERSIST && *pat == "loadOps(" && find_all(&code, "function loadOps(").contains(&(p - 9));
            if defines || allowed.is_some_and(|(a, b)| p >= a && p < b) {
                continue;
            }
            v.push(format!(
                "{rel}:{}: `{pat}` outside `openSaved` builds a replica from the disk a second way",
                line_of(&chars, p)
            ));
        }
    }
    v
}

fn scan_android(files: &[(String, String)]) -> Vec<String> {
    let mut sites = Vec::new();
    let mut v = Vec::new();
    for (rel, text) in files {
        let chars: Vec<char> = text.chars().collect();
        let code = strip_c_like(text);
        for pat in ANDROID_BUILDERS {
            for p in find_all(&code, pat) {
                sites.push(format!("{rel}:{}", line_of(&chars, p)));
            }
        }
        for pat in ANDROID_LEGACY {
            let named = pat.starts_with(|c: char| is_ident(c));
            for p in find_all(&code, pat) {
                if named && p > 0 && is_ident(code[p - 1]) {
                    continue;
                }
                v.push(format!(
                    "{rel}:{}: `{pat}` is the legacy replica contract or a destructive Room fallback; Android keeps to the record-aware one",
                    line_of(&chars, p)
                ));
            }
        }
    }
    if sites.len() != 1 {
        v.push(format!(
            "Android must restore its replica in exactly one place, found {}: {}",
            sites.len(),
            sites.join(", ")
        ));
    }
    v
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf()
}

fn rel_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")
}

fn collect(dir: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries {
        let path = entry.expect("entry").path();
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if path.is_dir() {
            if name != "node_modules" && name != "pkg" {
                collect(&path, exts, out);
            }
        } else if exts.iter().any(|e| name.ends_with(e)) && !name.contains(".test.") {
            out.push(path);
        }
    }
}

#[test]
fn one_builder_turns_saved_rows_into_a_replica() {
    let root = repo_root();
    let mut v = Vec::new();
    let mut rs = Vec::new();
    for dir in ["crates/chorus-core/src", "crates/chorus-wasm/src", "crates/chorus-ffi/src", "crates/chorus-server/src"]
    {
        collect_rs_files(&root.join(dir), &mut rs);
    }
    for f in rs {
        v.extend(scan_rust(&rel_path(&root, &f), &std::fs::read_to_string(&f).unwrap()));
    }
    let mut web = Vec::new();
    collect(&root.join("web/src"), &[".ts", ".svelte"], &mut web);
    assert!(web.iter().any(|f| rel_path(&root, f) == WEB_CLIENT), "the web client is scanned");
    for f in web {
        v.extend(scan_web(&rel_path(&root, &f), &std::fs::read_to_string(&f).unwrap()));
    }
    let mut kt = Vec::new();
    collect(&root.join("android/app/src/main"), &[".kt"], &mut kt);
    let kt: Vec<(String, String)> =
        kt.iter().map(|f| (rel_path(&root, f), std::fs::read_to_string(f).unwrap())).collect();
    assert!(kt.iter().any(|(r, _)| r == ANDROID_MAIN), "the Android data layer is scanned");
    v.extend(scan_android(&kt));
    assert!(v.is_empty(), "r9 A: a second builder of a replica from what is saved:\n{}", v.join("\n"));
}

#[test]
fn guard_catches_planted_duplicates() {
    let real = |rel: &str| std::fs::read_to_string(repo_root().join(rel)).unwrap();
    let replica = real(CORE_REPLICA);
    assert!(scan_rust(CORE_REPLICA, &replica).is_empty(), "the real replica is clean");
    let client = real(WEB_CLIENT);
    assert!(scan_web(WEB_CLIENT, &client).is_empty(), "the real client is clean");
    // core: the takeover merge of rounds 4–8, brought back
    let planted = format!(
        "{replica}\nimpl Replica {{ pub fn reload_meta(&mut self, m: MemStore) {{ self.store.scopes = m.scopes; }} }}\n"
    );
    let v = scan_rust(CORE_REPLICA, &planted);
    assert!(v.iter().any(|m| m.contains("fn reload_meta")), "{v:?}");
    assert!(v.iter().any(|m| m.contains("store.scopes")), "{v:?}");
    // core: a second site admitting saved rows
    let v = scan_rust("crates/chorus-core/src/sync.rs", "fn load(s: &mut MemStore, o: &Op) { s.admit_saved(o); }");
    assert!(v.iter().any(|m| m.contains("outside `Replica::add_ops`")), "{v:?}");
    // core: restore that skips the builder
    let skipped = replica.replacen("r.settle_saved();", "r.relist_unsent();", 1);
    assert!(scan_rust(CORE_REPLICA, &skipped).iter().any(|m| m.contains("Replica::restore")));
    // core: a test module may do what it likes
    let tests = "#[cfg(test)]\nmod tests { fn reload_meta() { let _ = 1; } fn f(r: &mut Replica) { r.store.scopes = vec![]; } }";
    assert!(scan_rust(CORE_REPLICA, &format!("{replica}\n{tests}")).is_empty());
    // web: a second builder in the client, or a merge
    let planted = format!(
        "{client}\nclass X {{ private async again(): Promise<void> {{ const ops = await loadOps(undefined, 10); WebReplica.begin('d', 1, '', ''); void ops; }} }}\n"
    );
    let v = scan_web(WEB_CLIENT, &planted);
    assert_eq!(v.iter().filter(|m| m.contains("outside `openSaved`")).count(), 2, "{v:?}");
    let v =
        scan_web("web/src/lib/other.ts", "export function f(r: { reloadMeta(m: string): void }) { r.reloadMeta(''); }");
    assert!(v.iter().any(|m| m.contains("reloadMeta")), "{v:?}");
    // web: a follower applying the syncing tab's delta instead of building again (D-481)
    let planted = client.replacen(
        "      this.heardCommit = Math.max(this.heardCommit, m.commit);",
        "      this.replica?.absorb('[]', '[]');",
        1,
    );
    let v = scan_web(WEB_CLIENT, &planted);
    assert!(v.iter().any(|m| m.contains("`.absorb(`")), "{v:?}");
    // web: comments and strings are not code
    let v = scan_web("web/src/lib/other.ts", "// WebReplica.begin( in a comment\nconst s = 'loadOps(';\n");
    assert!(v.is_empty(), "{v:?}");
    // Android: a second restore
    let one = ("a.kt".to_string(), "val r = CoreReplica.restoreRecords(a, b, c, d, e)".to_string());
    assert!(scan_android(std::slice::from_ref(&one)).is_empty());
    let two = ("b.kt".to_string(), "fun again() { CoreReplica.restore(a, b, c, d, e) }".to_string());
    assert!(!scan_android(&[one.clone(), two]).is_empty());
    // the record-aware builders count too (D-488 phase 2C item 5)
    let records = ("c.kt".to_string(), "fun again() { CoreReplica.restoreRecords(a, b, c, d, e) }".to_string());
    assert!(scan_android(std::slice::from_ref(&records)).is_empty());
    assert!(!scan_android(&[one, records.clone()]).is_empty());
    // Android: the legacy contract, or a destructive fallback, beside the record-aware one (D-488 phase 2C)
    for call in [
        "store.save(r.takeChanges())",
        "JSONArray(r.onFrame(text, 1))",
        "r.tick(1)",
        "replica?.recheck()",
        "replica!!.importPluralkit(x, s, n)",
        "Room.databaseBuilder(c, D::class.java, n).fallbackToDestructiveMigration(true)",
    ] {
        let planted = ("d.kt".to_string(), format!("fun legacy() {{ {call} }}"));
        let v = scan_android(&[records.clone(), planted]);
        assert!(v.iter().any(|m| m.contains("legacy replica contract")), "{call}: {v:?}");
    }
    let fine = (
        "e.kt".to_string(),
        "fun f() { r.createRecords(n, d, b); r.tickRecords(1); Chooser.create(i); chorus.create(k, e, p) } // r.tick("
            .to_string(),
    );
    assert!(scan_android(&[records, fine]).is_empty());
    // web: the legacy contract beside the record-aware one (D-488 phase 2C)
    for call in
        ["this.replica.takeChanges()", "this.replica.onFrame(f, 1)", "this.replica.tick(1)", "replica.adoptLocal(r, 1)"]
    {
        let planted = format!("{client}\nfunction legacy(this: {{ replica: any }}) {{ {call}; }}\n");
        let v = scan_web(WEB_CLIENT, &planted);
        assert!(v.iter().any(|m| m.contains("legacy replica contract")), "{call}: {v:?}");
    }
    let v =
        scan_web("web/src/lib/other.ts", "const a = r.takeRecordChanges(); r.onFrameRecords(f, 1); r.tickRecords(1);");
    assert!(v.is_empty(), "{v:?}");
    let planted = format!("{client}\nconst again = () => WebReplica.restoreRecords('d', 1, '', '[]', '');\n");
    let v = scan_web(WEB_CLIENT, &planted);
    assert!(v.iter().any(|m| m.contains("WebReplica.restoreRecords(")), "{v:?}");
}
