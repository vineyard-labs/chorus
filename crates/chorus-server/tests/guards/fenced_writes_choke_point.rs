//! D-443-style guard for the web client's fencing (SYNC §6.5 invariants, CLIENTS §4.1): the syncing
//! tab is whoever holds the CURRENT lock generation, a counter in IndexedDB. A tab granted the Web
//! Lock raises it before it reads anything, and every write it makes to the shared state is one
//! IndexedDB transaction that checks the stored generation first and aborts otherwise. Frames go to
//! the server only after such a check. So a tab the lock was taken from cannot write or send, by
//! construction (Kimi r8–r10 findings 1 and 2).
//!
//! The scan fails when:
//! 1. anything in `web/src` other than `persist.ts` reaches IndexedDB (`openDB`, `indexedDB`, the
//!    `idb` package, a `readwrite` transaction);
//! 2. `persist.ts` writes outside its one helper: a `.put(` / `.delete(` / `.clear(` / `.add(` that
//!    is not inside a `write(…)` call or the body of `function write`, or a `.transaction(` outside
//!    `function write` and `function read` (one read-only transaction, the consistent head read),
//!    or exports its database handle;
//! 3. a `write(…)` call touches the shared sync state (the `meta`, `hlc`, `snapshot` or `lost` keys, or a
//!    removal from `ops`) with an open fence (`{ open: … }`) instead of the generation it was given;
//!    or ANY store is written with an open fence other than `claim` and `wipe`, the two writes that
//!    move the fence itself, or an open fence is named for a store anywhere in the file (Kimi r12
//!    finding 2: the device record, settings and uploads carry the copy and device they are for);
//! 4. the client puts a frame on the socket anywhere but `sendFenced`, the one fenced send (D-481:
//!    the hello, pushes, pings and typing alike), or `sendFenced` stops re-reading the fence right
//!    before the write (`fenceHolds`, the one thing it awaits, before the socket write), or a
//!    `this.send(` comes back.
//!
//! `guard_catches_planted_unfenced_writes` plants each kind of violation and requires it be found.

use crate::common;

use common::source_scan::is_ident;
use std::path::{Path, PathBuf};

const PERSIST: &str = "web/src/lib/sync/persist.ts";
const CLIENT: &str = "web/src/lib/sync/client.ts";

/// Where the client may put frames on the socket (raw `ws.send(`), and why.
const RAW_SENDS: &[&str] = &["sendFenced"];

fn line_of(chars: &[char], pos: usize) -> usize {
    chars[..pos.min(chars.len())].iter().filter(|c| **c == '\n').count() + 1
}

/// TypeScript with comments blanked (positions kept); `strings` also blanks string contents.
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

fn find_all(code: &[char], pat: &str) -> Vec<usize> {
    let p: Vec<char> = pat.chars().collect();
    if code.len() < p.len() {
        return vec![];
    }
    (0..=code.len() - p.len()).filter(|&i| code[i..i + p.len()] == p[..]).collect()
}

/// The index just past the bracket matching the one at `open` (`(`/`)` or `{`/`}`).
fn matching(code: &[char], open: usize) -> usize {
    let (o, c) = if code[open] == '(' { ('(', ')') } else { ('{', '}') };
    let mut depth = 0i32;
    for (k, ch) in code.iter().enumerate().skip(open) {
        if *ch == o {
            depth += 1;
        } else if *ch == c {
            depth -= 1;
            if depth == 0 {
                return k + 1;
            }
        }
    }
    code.len()
}

/// Every function or method body in TypeScript `code` (strings and comments blanked): `name(…) {`
/// or `name(…): Type {`, with the range of the body. Calls (`f(…);`, `f(…).then`) and control flow
/// (`if (…) {`) are not bodies.
fn ts_methods(code: &[char]) -> Vec<(String, usize, usize)> {
    const NOT: &[&str] = &["if", "for", "while", "switch", "catch", "function", "return", "await"];
    let mut out = Vec::new();
    let mut i = 0;
    while i < code.len() {
        if !(is_ident(code[i]) && (i == 0 || !is_ident(code[i - 1]))) {
            i += 1;
            continue;
        }
        let s = i;
        while i < code.len() && is_ident(code[i]) {
            i += 1;
        }
        let name: String = code[s..i].iter().collect();
        if code.get(i) != Some(&'(') || NOT.contains(&name.as_str()) || (s > 0 && code[s - 1] == '.') {
            continue;
        }
        let mut j = matching(code, i);
        while j < code.len() && code[j].is_whitespace() {
            j += 1;
        }
        if code.get(j) == Some(&':') {
            // a return type: up to the `{` that is not inside it (`Promise<{ a: B }>`, `{ a: B } | null`)
            let mut angle = 0i32;
            j += 1;
            while j < code.len() {
                match code[j] {
                    '<' => angle += 1,
                    '>' if code[j - 1] != '=' => angle -= 1,
                    '(' => j = matching(code, j) - 1,
                    '{' if angle == 0 => {
                        let prev = code[..j].iter().rev().find(|c| !c.is_whitespace()).copied();
                        if matches!(prev, Some(':' | '|' | '&' | ',')) {
                            j = matching(code, j) - 1;
                        } else {
                            break;
                        }
                    }
                    ';' | '=' | ',' | ')' if angle == 0 => break,
                    _ => {}
                }
                j += 1;
            }
        }
        if code.get(j) == Some(&'{') {
            out.push((name, j, matching(code, j)));
        }
    }
    out
}
// The innermost method around `pos`.
fn enclosing(methods: &[(String, usize, usize)], pos: usize) -> Option<&str> {
    methods.iter().filter(|(_, a, b)| pos > *a && pos < *b).min_by_key(|(_, a, b)| b - a).map(|(n, ..)| n.as_str())
}

/// The calls `name(` in `code` (not a definition, not a method of something else), with the range
/// of their parentheses.
fn calls(code: &[char], name: &str) -> Vec<(usize, usize)> {
    find_all(code, &format!("{name}("))
        .into_iter()
        .filter(|&at| at == 0 || (!is_ident(code[at - 1]) && code[at - 1] != '.'))
        .filter(|&at| {
            let before: String = code[at.saturating_sub(9)..at].iter().collect();
            !before.ends_with("function ")
        })
        .map(|at| (at + name.len(), matching(code, at + name.len())))
        .collect()
}

/// The top-level comma-separated arguments of the call whose parentheses are `(open, end)`.
fn args(code: &[char], (open, end): (usize, usize)) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0i32, open + 1);
    for (k, c) in code.iter().enumerate().take(end - 1).skip(open + 1) {
        match c {
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push((start, k));
                start = k + 1;
            }
            _ => {}
        }
    }
    out.push((start, end - 1));
    out
}

fn text(chars: &[char], (a, b): (usize, usize)) -> String {
    chars[a..b].iter().collect()
}

fn scan_persist(rel: &str, src: &str) -> Vec<String> {
    let chars: Vec<char> = src.chars().collect();
    let code = strip(src, true);
    let raw = strip(src, false);
    let mut v = Vec::new();
    let Some(helper) = find_all(&code, "function write(").first().map(|&at| {
        let open = at + "function write".len();
        let mut j = matching(&code, open);
        while j < code.len() && code[j] != '{' {
            j += 1;
        }
        (j, matching(&code, j))
    }) else {
        return vec![format!("{rel}: `function write`, the one fenced writer, is missing")];
    };
    // the read-only transaction (`loadHead` reads in one): its body may not write
    let reader = find_all(&code, "async function read<").first().map(|&at| {
        let mut j = at;
        while j < code.len() && code[j] != '{' {
            j += 1;
        }
        (j, matching(&code, j))
    });
    if let Some((a, b)) = reader
        && find_all(&raw[a..b], "'readonly'").is_empty()
    {
        v.push(format!("{rel}:{}: `function read` must open a `'readonly'` transaction", line_of(&chars, a)));
    }
    let write_calls = calls(&code, "write");
    let inside = |p: usize| (p >= helper.0 && p < helper.1) || write_calls.iter().any(|(a, b)| p > *a && p < *b);
    for prim in [".put(", ".delete(", ".clear(", ".add("] {
        for p in find_all(&code, prim) {
            if !inside(p) {
                v.push(format!("{rel}:{}: `{prim}` outside `write(…)` writes IndexedDB unfenced", line_of(&chars, p)));
            }
        }
    }
    for p in find_all(&code, ".transaction(") {
        if !(p >= helper.0 && p < helper.1) && !reader.is_some_and(|(a, b)| p >= a && p < b) {
            v.push(format!("{rel}:{}: a transaction outside `function write`", line_of(&chars, p)));
        }
    }
    // the exemption itself: an open fence named for a store (the r11 `{ open: 'device' | 'setting' |
    // 'upload' }`) anywhere in the file, the `Fence` type included
    for p in find_all(&raw, "open:") {
        let end = (p..raw.len()).find(|&k| raw[k] == '}' || raw[k] == ';' || raw[k] == ')').unwrap_or(raw.len());
        let span: String = raw[p..end].iter().collect();
        if ["'device'", "'setting'", "'upload'", "'enrol'"].iter().any(|k| span.contains(k)) {
            v.push(format!(
                "{rel}:{}: an open fence for a store (`{}`): it must carry its copy",
                line_of(&chars, p),
                span.trim()
            ));
        }
    }
    for pat in ["export function db", "export async function db", "export { db"] {
        for p in find_all(&code, pat) {
            v.push(format!(
                "{rel}:{}: the database handle is exported (writes could skip the fence)",
                line_of(&chars, p)
            ));
        }
    }
    for call in write_calls {
        let a = args(&code, call);
        if a.len() < 3 {
            continue;
        }
        let fence = text(&raw, a[1]);
        let body = text(&raw, a[2]);
        let stores = text(&raw, a[0]);
        // no store is written with an open fence but the two writes that move the fence itself (r12
        // finding 2): the device record, settings and uploads carry the copy and device they are for
        let open = fence.trim_start().starts_with('{') && fence.contains("open:");
        if open && !["'claim'", "'wipe'"].iter().any(|k| fence.contains(k)) {
            v.push(format!(
                "{rel}:{}: an unfenced store: a write with the open fence `{}`",
                line_of(&chars, call.0),
                fence.trim()
            ));
        }
        let shared = ["'meta'", "'hlc'", "'snapshot'", "'lost'"].iter().any(|k| body.contains(k))
            || (stores.contains("'ops'") && body.contains(".delete("));
        if shared && fence.trim_start().starts_with('{') {
            v.push(format!(
                "{rel}:{}: a write of the shared sync state with an open fence `{}`",
                line_of(&chars, call.0),
                fence.trim()
            ));
        }
    }
    v
}

fn scan_other(rel: &str, src: &str) -> Vec<String> {
    let chars: Vec<char> = src.chars().collect();
    let code = strip(src, true);
    let raw = strip(src, false);
    let mut v = Vec::new();
    for pat in ["openDB(", "indexedDB"] {
        for p in find_all(&code, pat) {
            if p == 0 || !is_ident(code[p - 1]) {
                v.push(format!("{rel}:{}: `{pat}` outside persist.ts reaches IndexedDB unfenced", line_of(&chars, p)));
            }
        }
    }
    for pat in ["from 'idb'", "from \"idb\"", "'readwrite'", "\"readwrite\""] {
        for p in find_all(&raw, pat) {
            v.push(format!("{rel}:{}: `{pat}` outside persist.ts", line_of(&chars, p)));
        }
    }
    if rel == CLIENT {
        let methods = ts_methods(&code);
        // the one fenced send re-reads the fence, and awaits nothing else before it writes
        match methods.iter().find(|(n, ..)| n == "sendFenced") {
            None => v.push(format!("{rel}: `sendFenced`, the one fenced send, is missing")),
            Some((_, a, b)) => {
                let body = &code[*a..*b];
                let checks = find_all(body, "fenceHolds(");
                let awaits = find_all(body, "await ");
                let writes = find_all(body, ".send(");
                let ok = checks.len() == 1
                    && awaits.len() == 1
                    && awaits[0] < checks[0]
                    && !writes.is_empty()
                    && writes.iter().all(|w| *w > checks[0]);
                if !ok {
                    v.push(format!(
                        "{rel}:{}: `sendFenced` must await the fence check (`fenceHolds`) and nothing else before it writes",
                        line_of(&chars, *a)
                    ));
                }
            }
        }
        for p in find_all(&code, ".send(") {
            let receiver: String =
                code[..p].iter().rev().take_while(|c| is_ident(**c) || **c == '.' || **c == '?').collect();
            let receiver: String = receiver.chars().rev().collect();
            let at = enclosing(&methods, p).unwrap_or("");
            if receiver == "this" || receiver.ends_with("bus") {
                if receiver == "this" {
                    v.push(format!("{rel}:{}: `this.send` sends around `sendFenced`", line_of(&chars, p)));
                }
                continue;
            }
            if !RAW_SENDS.contains(&at) {
                v.push(format!(
                    "{rel}:{}: a frame put on the socket in `{at}`, not after a fence check",
                    line_of(&chars, p)
                ));
            }
        }
    }
    v
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf()
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries {
        let path = entry.expect("entry").path();
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if path.is_dir() {
            if name != "node_modules" && name != "pkg" {
                collect(&path, out);
            }
        } else if (name.ends_with(".ts") || name.ends_with(".svelte")) && !name.contains(".test.") {
            out.push(path);
        }
    }
}

fn scan(rel: &str, src: &str) -> Vec<String> {
    if rel == PERSIST { scan_persist(rel, src) } else { scan_other(rel, src) }
}

#[test]
fn every_indexeddb_write_goes_through_the_one_fenced_helper() {
    let root = repo_root();
    let mut files = Vec::new();
    collect(&root.join("web/src"), &mut files);
    let rels: Vec<String> =
        files.iter().map(|f| f.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/")).collect();
    assert!(rels.iter().any(|r| r == PERSIST) && rels.iter().any(|r| r == CLIENT), "the sync layer is scanned");
    let mut v = Vec::new();
    for (f, rel) in files.iter().zip(&rels) {
        v.extend(scan(rel, &std::fs::read_to_string(f).unwrap()));
    }
    assert!(v.is_empty(), "SYNC §6.5 fencing: an unfenced write or send:\n{}", v.join("\n"));
}

#[test]
fn guard_catches_planted_unfenced_writes() {
    let real = |rel: &str| std::fs::read_to_string(repo_root().join(rel)).unwrap();
    let persist = real(PERSIST);
    let client = real(CLIENT);
    assert!(scan(PERSIST, &persist).is_empty(), "the real persist.ts is clean: {:?}", scan(PERSIST, &persist));
    assert!(scan(CLIENT, &client).is_empty(), "the real client is clean: {:?}", scan(CLIENT, &client));
    // a write straight to the database, around the helper
    let planted = format!(
        "{persist}\nexport async function sneak(m: unknown): Promise<void> {{ await (await db()).put('kv', m, 'meta'); }}\n"
    );
    let v = scan(PERSIST, &planted);
    assert!(v.iter().any(|m| m.contains("`.put(` outside `write(…)`")), "{v:?}");
    // a second transaction
    let planted = format!(
        "{persist}\nexport async function sneak(): Promise<void> {{ const t = (await db()).transaction(['ops'], 'readwrite'); void t; }}\n"
    );
    assert!(scan(PERSIST, &planted).iter().any(|m| m.contains("a transaction outside")));
    // the read-only transaction of the head read made a writer, or written through
    let planted = persist.replacen("transaction(stores, 'readonly')", "transaction(stores, 'readwrite')", 1);
    let v = scan(PERSIST, &planted);
    assert!(v.iter().any(|m| m.contains("`'readonly'`")), "{v:?}");
    let planted = persist.replacen(
        "const [device, meta, hlc, snapshot, commit, grant] = await Promise.all([",
        "void kv.put(1, 'meta'); const [device, meta, hlc, snapshot, commit, grant] = await Promise.all([",
        1,
    );
    assert_ne!(planted, persist, "the head read is where the test plants");
    let v = scan(PERSIST, &planted);
    assert!(v.iter().any(|m| m.contains("`.put(` outside `write(…)`")), "{v:?}");
    // the shared metadata written with an open fence
    let planted = format!(
        "{persist}\nexport async function sneak(m: unknown): Promise<void> {{ await write(['kv'], {{ open: 'device' }}, (tx) => void tx.objectStore('kv').put(m, 'meta')); }}\n"
    );
    let v = scan(PERSIST, &planted);
    assert!(v.iter().any(|m| m.contains("open fence")), "{v:?}");
    // a device, setting or upload store written with an open fence (r12 finding 2), and the
    // exemption brought back in the `Fence` type
    let planted = format!(
        "{persist}\nexport async function sneak(u: BlobUpload): Promise<void> {{ await write(['blob_uploads'], {{ open: 'upload' }}, (tx) => void tx.objectStore('blob_uploads').put(u)); }}\n"
    );
    let v = scan(PERSIST, &planted);
    assert!(v.iter().any(|m| m.contains("an unfenced store")), "{v:?}");
    let planted = persist.replacen("| { open: 'claim' | 'wipe' };", "| { open: 'claim' | 'device' | 'wipe' };", 1);
    assert_ne!(planted, persist, "the `Fence` type is where the test plants");
    let v = scan(PERSIST, &planted);
    assert!(v.iter().any(|m| m.contains("an open fence for a store")), "{v:?}");
    let planted = persist.replacen(
        "await write(['kv'], fence, (tx) => void tx.objectStore('kv').put(dev, 'device'));",
        "await write(['kv'], { open: 'device' }, (tx) => void tx.objectStore('kv').put(dev, 'device'));",
        1,
    );
    assert_ne!(planted, persist, "the device record is where the test plants");
    let v = scan(PERSIST, &planted);
    assert!(v.iter().any(|m| m.contains("an unfenced store")), "{v:?}");
    // a removal from the ops store with an open fence
    let planted = format!(
        "{persist}\nexport async function sneak(id: string): Promise<void> {{ await write(['ops'], {{ open: 'own-ops' }}, (tx) => void tx.objectStore('ops').delete(id)); }}\n"
    );
    assert!(scan(PERSIST, &planted).iter().any(|m| m.contains("open fence")));
    // the same, fenced with the generation it was given: fine
    let fine = format!(
        "{persist}\nexport async function fine(m: unknown, fence: Fence): Promise<void> {{ await write(['kv'], fence, (tx) => void tx.objectStore('kv').put(m, 'meta')); }}\n"
    );
    assert!(scan(PERSIST, &fine).is_empty(), "{:?}", scan(PERSIST, &fine));
    // IndexedDB reached from another file
    let v = scan("web/src/lib/sync/other.ts", "import { openDB } from 'idb';\nconst d = openDB('chorus', 2);\n");
    assert_eq!(v.len(), 2, "{v:?}");
    let v = scan("web/src/lib/sync/other.ts", "const r = indexedDB.open('chorus');\n");
    assert_eq!(v.len(), 1, "{v:?}");
    // comments and strings are not code; a Map's delete is not IndexedDB
    assert!(
        scan("web/src/lib/sync/other.ts", "// openDB( in a comment\nconst m = new Map(); m.delete('x');\n").is_empty()
    );
    // the client sending outside the fenced path
    let planted = client.replacen(
        "  private url(): string {",
        "  private sneak(f: unknown): void {\n    this.ws?.send(JSON.stringify(f));\n  }\n\n  private url(): string {",
        1,
    );
    let v = scan(CLIENT, &planted);
    assert!(v.iter().any(|m| m.contains("in `sneak`")), "{v:?}");
    let planted = client.replacen(
        "  private url(): string {",
        "  private sneak(f: unknown[]): void {\n    this.send(this.ws, f);\n  }\n\n  private url(): string {",
        1,
    );
    assert!(scan(CLIENT, &planted).iter().any(|m| m.contains("around `sendFenced`")));
    // the fenced send awaiting something between its check and the write (D-481)
    let planted = client.replacen(
        "      if (!holds) return this.lostFence(fence);",
        "      if (!holds) return this.lostFence(fence);\n      await this.saving;",
        1,
    );
    assert_ne!(planted, client, "the fenced send is where the test plants");
    let v = scan(CLIENT, &planted);
    assert!(v.iter().any(|m| m.contains("nothing else before it writes")), "{v:?}");
    // the fenced send without its check
    let planted = client.replacen("await fenceHolds(fence)", "await Promise.resolve(true)", 1);
    assert!(scan(CLIENT, &planted).iter().any(|m| m.contains("nothing else before it writes")));
}
