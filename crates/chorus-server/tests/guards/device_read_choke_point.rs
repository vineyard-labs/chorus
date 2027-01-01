//! D-443-style guard for the one device-side read rule (SYNC §6.5 invariants, D-468 C; Kimi r8–r10
//! findings 3 and 4): `MemStore::readable` (in `MemStore::admits`) decides whether a stored op may be
//! shown on this device, and as what (content, a refusal, a status). Every reader of stored ops or
//! rows goes through it — the projection, revisions, front histories, search (from the projection),
//! *Sync issues* and its Fixed list, held messages, notifications rendered from the model — and the
//! web's cold-start snapshot is shown only under the key of what the rule depended on when it was
//! taken (`MemStore::shown_key`, checked by `readSnapshot`).
//!
//! The scan fails when:
//! 1. core decides "another account's restore copy" a second time: `self.account.` / `store.account.`
//!    compared with an op's `account_id` anywhere but `MemStore::admits_placed`;
//! 2. the host-facing surface reads stored ops past the rule: a `fn` of `replica.rs` or its modules other than the
//!    sync machinery named in `ENGINE` touches `store.ops` or `store.rejected`, or `api.rs`, the wasm
//!    or the UniFFI binding touches them at all; or any of them touches `store.kept`, what is hidden of a lost
//!    chat (D-453): only `sync/kept.rs` and the store itself do;
//! 3. the web reads stored ops outside `persist.ts`'s `loadOps`, parses a saved snapshot's
//!    projection outside `readSnapshot`, `readSnapshot` stops asking the core (`snapshotShows`), or
//!    the client calls it without the saved metadata;
//! 4. Android queries the `ops` table for anything but the rows the one restore reads, their count,
//!    and the own-account durability check, or reads the rows anywhere but that restore.
//!
//! `guard_catches_planted_bypasses` plants each kind and requires a violation.

use crate::common;

use common::source_scan::{block_end, collect_rs_files, is_ident, keyword_at, lex, skip_ws, test_module_ranges};
use std::path::{Path, PathBuf};

const REPLICA: &str = "crates/chorus-core/src/replica.rs";
const SYNC: &str = "crates/chorus-core/src/sync.rs";
const HOST_SURFACE: &[&str] =
    &["crates/chorus-core/src/api.rs", "crates/chorus-wasm/src/lib.rs", "crates/chorus-ffi/src/lib.rs"];
const PERSIST: &str = "web/src/lib/sync/persist.ts";
const SNAPSHOT: &str = "web/src/lib/sync/snapshot.ts";
const CLIENT: &str = "web/src/lib/sync/client.ts";
const DAO: &str = "android/app/src/main/kotlin/garden/vayne/chorus/data/ReplicaDatabase.kt";

/// The sync machinery of `Replica`: it keeps, merges and gives up stored copies, and shows nothing.
/// A new reader is not added here; it asks `MemStore::readable` (or `shown`, `visible`, `issues`).
const ENGINE: &[&str] = &[
    "begin",
    "add_ops",
    "settle_saved",
    "relist_unsent",
    "adopt_local",
    // `adopt_local`'s body, with the frames as the caller's egress may send them (D-488 item 5)
    "adopt_local_with",
    "absorb",
    "forget_dangling_restores",
    "take_copy",
    "import",
    "import_with",
    "drop_local_op",
    "withdraw_local_op",
    "cancel_held",
    // `cancel_held`'s per-op body: it gives one copy up (D-547 cancels a unit whole) and shows nothing
    "cancel_one",
    // a cancel that raced a sent copy becomes a delete op in the outbox (D-482): it shows nothing
    "delete_cancelled_sends",
    "dismiss_issue",
    // the turn-on of the account in any state, a refused one too (D-551): it shows nothing
    "holds_turn_on",
    // unsent remaps kept back at the update, or taken back undone (D-551): they show nothing
    "keep_back_step1",
    "withdraw_undone",
];

/// `replica.rs` or one of its modules (their tests may do what they like).
fn is_replica(rel: &str) -> bool {
    let module = rel.strip_prefix("crates/chorus-core/src/replica/");
    rel == REPLICA || module.is_some_and(|m| !m.ends_with("tests.rs"))
}

/// What Android may ask of the `ops` table: the rows the one restore reads (with the key each is
/// stored under, which the core checks against the record, r16), their count, and
/// whether this account's own post was committed (a durability check that returns a boolean and
/// shows nothing, `Chorus.journalPostCommitted`).
const ANDROID_OPS_QUERIES: &[&str] = &[
    "SELECT id, json FROM ops ORDER BY id",
    "SELECT COUNT(*) FROM ops",
    "SELECT EXISTS(SELECT 1 FROM ops WHERE json_extract(json, '$.kind') = 'post.create' AND json_extract(json, '$.scope') = :scope AND json_extract(json, '$.entity_id') = :postId)",
];

fn line_of(chars: &[char], pos: usize) -> usize {
    chars[..pos.min(chars.len())].iter().filter(|c| **c == '\n').count() + 1
}

fn find_all(code: &[char], pat: &str) -> Vec<usize> {
    let p: Vec<char> = pat.chars().collect();
    if code.len() < p.len() {
        return vec![];
    }
    (0..=code.len() - p.len()).filter(|&i| code[i..i + p.len()] == p[..]).collect()
}

/// Every `fn name` with the char range of its body.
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

fn scan_rust(rel: &str, text: &str) -> Vec<String> {
    let lexed = lex(text);
    let code = &lexed.code;
    let tests = test_module_ranges(code);
    let in_tests = |p: usize| tests.iter().any(|(a, b)| p >= *a && p < *b);
    let fns: Vec<(String, usize, usize)> = fn_ranges(code).into_iter().filter(|(_, a, _)| !in_tests(*a)).collect();
    let enclosing = |p: usize| fns.iter().rfind(|(_, a, b)| p >= *a && p < *b).map(|(n, ..)| n.as_str());
    let mut v = Vec::new();
    // 1. one rule for "another account's restore copy"
    for (name, a, b) in &fns {
        let body: String = code[*a..*b].iter().collect();
        let author = body.contains("account_id");
        let mine = body.contains("self.account.") || body.contains("store.account.");
        if author && mine && !(rel == SYNC && name == "admits_placed") {
            v.push(format!(
                "{rel}:{}: `fn {name}` compares an op's author with this account: a second read rule (use `MemStore::readable`)",
                line_of(&lexed.chars, *a)
            ));
        }
    }
    // 2. the host-facing surface reads stored ops past the rule
    let host = HOST_SURFACE.contains(&rel);
    if is_replica(rel) || host {
        for pat in ["store.ops", "store.rejected", "store.kept"] {
            for p in find_all(code, pat) {
                // `store.kept_with(…)` and the like ask something else
                let longer = pat == "store.kept" && code.get(p + pat.len()).is_some_and(|c| is_ident(*c));
                if longer || in_tests(p) || (p > 0 && is_ident(code[p - 1])) {
                    continue;
                }
                let at = enclosing(p).unwrap_or("");
                if host || pat == "store.kept" || !ENGINE.contains(&at) {
                    v.push(format!(
                        "{rel}:{}: `{pat}` read in `{at}`, past the device-side read rule (`MemStore::readable`)",
                        line_of(&lexed.chars, p)
                    ));
                }
            }
        }
    }
    v
}

/// TypeScript or Kotlin with comments blanked (positions kept); `strings` also blanks string contents.
fn strip(text: &str, strings: bool) -> Vec<char> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = chars.clone();
    let n = chars.len();
    let blank = |out: &mut Vec<char>, a: usize, b: usize| {
        for c in out.iter_mut().take(b.min(n)).skip(a) {
            if *c != '\n' {
                *c = ' ';
            }
        }
    };
    let mut i = 0;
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
                if strings {
                    blank(&mut out, s, i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

/// The body of `function name(` in TypeScript `code` (strings blanked).
fn ts_function(code: &[char], name: &str) -> Option<(usize, usize)> {
    let at = *find_all(code, &format!("function {name}(")).first()?;
    // past the parameters and a return type (`Promise<{ id: string }[]>`): the first `{` outside both
    let (mut j, mut depth, mut angle) = (at, 0i32, 0i32);
    while j < code.len() {
        match code[j] {
            '(' => depth += 1,
            ')' => depth -= 1,
            '<' if depth == 0 => angle += 1,
            '>' if depth == 0 => angle -= 1,
            '{' if depth == 0 && angle == 0 => return Some((j, block_end(code, j))),
            _ => {}
        }
        j += 1;
    }
    None
}

fn scan_web(rel: &str, text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let code = strip(text, true);
    let raw = strip(text, false);
    let mut v = Vec::new();
    // stored ops are read in one place, the slices the one builder takes
    let load = if rel == PERSIST { ts_function(&code, "loadOps") } else { None };
    for pat in ["'ops'", "\"ops\""] {
        for p in find_all(&raw, pat) {
            let before: String = raw[p.saturating_sub(12)..p].iter().collect();
            let reads = before.contains("getAll(") || before.contains("get(") || before.contains("openCursor(");
            if reads && !load.is_some_and(|(a, b)| p >= a && p < b) {
                v.push(format!("{rel}:{}: stored ops read outside `loadOps`", line_of(&chars, p)));
            }
        }
    }
    // a saved snapshot's projection is parsed in one place, after the core's check
    let reader = if rel == SNAPSHOT { ts_function(&code, "readSnapshot") } else { None };
    for p in find_all(&code, "snapshot.projection") {
        if !reader.is_some_and(|(a, b)| p >= a && p < b) {
            v.push(format!("{rel}:{}: a saved snapshot's projection read outside `readSnapshot`", line_of(&chars, p)));
        }
    }
    if rel == SNAPSHOT && !reader.is_some_and(|(a, b)| find_all(&code[a..b], "snapshotShows(").len() == 1) {
        v.push(format!("{rel}: `readSnapshot` must ask the core whether the snapshot may be shown (`snapshotShows`)"));
    }
    if rel == CLIENT {
        for p in find_all(&code, "readSnapshot(") {
            let end = block_end_paren(&code, p + "readSnapshot".len());
            if !code[p..end].contains(&',') {
                v.push(format!("{rel}:{}: `readSnapshot` called without the saved metadata", line_of(&chars, p)));
            }
        }
    }
    v
}

fn block_end_paren(code: &[char], open: usize) -> usize {
    let mut depth = 0i32;
    for (k, c) in code.iter().enumerate().skip(open) {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return k + 1;
                }
            }
            _ => {}
        }
    }
    code.len()
}

fn scan_android(files: &[(String, String)]) -> Vec<String> {
    let mut v = Vec::new();
    let mut reads = Vec::new();
    for (rel, text) in files {
        let chars: Vec<char> = text.chars().collect();
        let raw = strip(text, false);
        let code = strip(text, true);
        for p in find_all(&raw, "@Query(\"") {
            let start = p + "@Query(\"".len();
            let end = (start..raw.len()).find(|&k| raw[k] == '"' && raw[k - 1] != '\\').unwrap_or(raw.len());
            let sql: String = raw[start..end].iter().collect();
            let lower = sql.to_lowercase();
            let reads = lower.contains("select") && (lower.contains("from ops") || lower.contains("join ops"));
            if reads && !ANDROID_OPS_QUERIES.contains(&sql.as_str()) {
                v.push(format!(
                    "{rel}:{}: a query of stored ops past the device-side read rule: {sql}",
                    line_of(&chars, p)
                ));
            }
        }
        for p in find_all(&code, "opsJson()") {
            let before: String = code[p.saturating_sub(4)..p].iter().collect();
            if !before.contains("fun ") {
                reads.push(format!("{rel}:{}", line_of(&chars, p)));
            }
        }
    }
    if reads.len() != 1 {
        v.push(format!(
            "Android must read its stored rows only for the one restore, found {}: {}",
            reads.len(),
            reads.join(", ")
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

fn android_files(root: &Path) -> Vec<(String, String)> {
    let mut kt = Vec::new();
    collect(&root.join("android/app/src/main"), &[".kt"], &mut kt);
    kt.iter().map(|f| (rel_path(root, f), std::fs::read_to_string(f).unwrap())).collect()
}

#[test]
fn every_reader_of_stored_ops_goes_through_the_one_read_rule() {
    let root = repo_root();
    let mut v = Vec::new();
    let mut rs = Vec::new();
    for dir in ["crates/chorus-core/src", "crates/chorus-wasm/src", "crates/chorus-ffi/src"] {
        collect_rs_files(&root.join(dir), &mut rs);
    }
    assert!(rs.iter().any(|f| rel_path(&root, f) == REPLICA), "core is scanned");
    for f in rs {
        v.extend(scan_rust(&rel_path(&root, &f), &std::fs::read_to_string(&f).unwrap()));
    }
    let mut web = Vec::new();
    collect(&root.join("web/src"), &[".ts", ".svelte"], &mut web);
    assert!(web.iter().any(|f| rel_path(&root, f) == SNAPSHOT), "the web client is scanned");
    for f in web {
        v.extend(scan_web(&rel_path(&root, &f), &std::fs::read_to_string(&f).unwrap()));
    }
    let kt = android_files(&root);
    assert!(kt.iter().any(|(r, _)| r == DAO), "the Android data layer is scanned");
    v.extend(scan_android(&kt));
    assert!(v.is_empty(), "SYNC §6.5: a reader past the one device-side read rule:\n{}", v.join("\n"));
}

#[test]
fn guard_catches_planted_bypasses() {
    let root = repo_root();
    let real = |rel: &str| std::fs::read_to_string(root.join(rel)).unwrap();
    let replica = real(REPLICA);
    let sync = real(SYNC);
    assert!(scan_rust(REPLICA, &replica).is_empty(), "{:?}", scan_rust(REPLICA, &replica));
    assert!(scan_rust(SYNC, &sync).is_empty(), "{:?}", scan_rust(SYNC, &sync));
    // core: a search that reads every stored copy, hidden ones included
    let planted = format!(
        "{replica}\nimpl Replica {{ pub fn search(&self, q: &str) -> Vec<Op> {{ self.store.ops.values().filter(|o| o.payload.to_string().contains(q)).cloned().collect() }} }}\n"
    );
    let v = scan_rust(REPLICA, &planted);
    assert!(v.iter().any(|m| m.contains("read in `search`")), "{v:?}");
    // the same in a module of it
    let module = "crates/chorus-core/src/replica/turn_on.rs";
    assert!(scan_rust(module, &real(module)).is_empty(), "{:?}", scan_rust(module, &real(module)));
    let planted = "impl Replica { pub fn all(&self) -> usize { self.store.ops.len() } }";
    assert!(scan_rust(module, planted).iter().any(|m| m.contains("read in `all`")));
    // core: Sync issues straight from the refusals again (finding 4)
    let planted =
        format!("{replica}\nimpl Replica {{ pub fn issues_again(&self) -> usize {{ self.store.rejected.len() }} }}\n");
    assert!(scan_rust(REPLICA, &planted).iter().any(|m| m.contains("`store.rejected` read in `issues_again`")));
    // core: what is hidden of a lost chat, even from the sync machinery
    let planted = "impl Replica { fn add_ops(&self) -> usize { self.store.kept.len() } }";
    assert!(scan_rust(REPLICA, planted).iter().any(|m| m.contains("`store.kept` read in `add_ops`")));
    // core: a second "another account's copy" rule
    let planted = format!(
        "{sync}\nimpl MemStore {{ fn foreign(&self, o: &Op) -> bool {{ o.account_id.as_deref() != self.account.as_deref() }} }}\n"
    );
    assert!(scan_rust(SYNC, &planted).iter().any(|m| m.contains("`fn foreign`")));
    // the host binding reading stored copies itself
    let v = scan_rust(
        HOST_SURFACE[0],
        "impl JsonReplica { pub fn raw(&self) -> String { js(&self.0.store.ops.values().collect::<Vec<_>>()) } }",
    );
    assert!(v.iter().any(|m| m.contains("`store.ops`")), "{v:?}");
    // core tests may do what they like
    assert!(
        scan_rust(
            REPLICA,
            &format!("{replica}\n#[cfg(test)]\nmod more {{ fn f(r: &Replica) -> usize {{ r.store.ops.len() }} }}\n")
        )
        .is_empty()
    );
    // web: the real files are clean
    for rel in [PERSIST, SNAPSHOT, CLIENT] {
        assert!(scan_web(rel, &real(rel)).is_empty(), "{rel}: {:?}", scan_web(rel, &real(rel)));
    }
    // web: stored ops read around the builder
    let planted = format!(
        "{}\nexport async function everything(): Promise<unknown[]> {{ return (await db()).getAll('ops'); }}\n",
        real(PERSIST)
    );
    assert!(scan_web(PERSIST, &planted).iter().any(|m| m.contains("outside `loadOps`")));
    // web: the cold-start snapshot shown without the check (finding 3)
    let client = real(CLIENT);
    let startup_check = "readSnapshot(p.snapshot, p)";
    assert_eq!(client.matches(startup_check).count(), 1, "the fixture must hit the startup call");
    let planted = client.replacen(startup_check, "(p.snapshot ? JSON.parse(p.snapshot.projection) : null)", 1);
    assert!(scan_web(CLIENT, &planted).iter().any(|m| m.contains("outside `readSnapshot`")));
    let planted = client.replacen(startup_check, "readSnapshot(p.snapshot)", 1);
    assert!(scan_web(CLIENT, &planted).iter().any(|m| m.contains("without the saved metadata")));
    let planted = real(SNAPSHOT).replacen("snapshotShows(", "Boolean(", 1);
    assert!(scan_web(SNAPSHOT, &planted).iter().any(|m| m.contains("snapshotShows")));
    // Android: the real data layer is clean; a raw query of stored messages is not
    let kt = android_files(&root);
    assert!(scan_android(&kt).is_empty(), "{:?}", scan_android(&kt));
    let mut planted = kt.clone();
    planted.push((
        "x/Leak.kt".into(),
        "interface Leak { @Query(\"SELECT json FROM ops WHERE json_extract(json, '$.kind') = 'message.send'\") fun messages(): List<String> }".into(),
    ));
    assert!(scan_android(&planted).iter().any(|m| m.contains("a query of stored ops")));
    let mut planted = kt;
    planted.push(("x/Again.kt".into(), "fun again(store: Store) = JSONArray(store.opsJson())".into()));
    assert!(scan_android(&planted).iter().any(|m| m.contains("only for the one restore")));
}
