//! Single-choke-point invariants for thread ancestry (`crates/chorus-server/src/ancestry.rs`, D-442, D-273, D-443).
//!
//! 1. Source-scan guard: fails if any source file under `crates/chorus-server/src/` other than
//!    `ancestry.rs` (the whole allow-list) contains a recursive CTE (`WITH RECURSIVE`) or a thread
//!    parent-walk over `channel`/`message` (SQL in any line layout, a Rust loop, a recursive fn).
//!    Whole files are scanned; only inline `#[cfg(test)] mod … { … }` blocks are removed, by
//!    parsing. A loop around any one-hop reader `ancestry.rs` exports is a walk too; every public
//!    item there is classified as one-hop or whole-chain. Planted fixtures prove a walk in
//!    `app/sync.rs` / `app/paged.rs`, and a loop over `ancestry::channel_structure`, are caught.
//! 2. D-442 nesting cap: creating a thread at depth 32 succeeds; depth 33 is refused with code
//!    `thread_too_deep` and `"Threads can't nest deeper than 32 levels"`.
//! 3. Per-site matrix: every server consumer × `{at_cap_32, cap_plus_1_33, cycle, cross_space,
//!    null_space_id, null_channel_id, null_parent_id, private_aside_ancestor,
//!    prejoin_history_ancestor, soft_deleted_ancestor_open, erased_ancestor_closed}`.
//! 4. Deep-chain stack safety: a 5,000-hop nested thread chain on a 2 MiB stack thread fails closed
//!    without overflowing the stack.

mod common;

use std::path::{Path, PathBuf};

use chorus_core::hlc::Hlc;
use chorus_core::op::Op;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::api_data::Principal;
use chorus_server::{
    app, digests, identity_load, ingest, messages, perms, polls, receipts, search_view, spaces, visibility,
};
use common::identity::World;
use serde_json::{Value, json};

fn session(account: &str, now: i64) -> ingest::Session {
    ingest::Session {
        account_id: account.into(),
        device_id: format!("dev-{account}"),
        sample: ClockSample { server_time: now, mono: None, boot_id: None, offset_ms: 0 },
    }
}

fn make_op(id: String, kind: &str, scope: &str, entity: Option<&str>, at: i64, counter: u16, payload: Value) -> Op {
    Op {
        id,
        kind: kind.into(),
        v: 1,
        scope: scope.into(),
        entity_id: entity.map(str::to_string),
        hlc: Hlc::new(at as u64, counter, 1),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
    }
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read_dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// A Rust source file split for the guard (D-443). `code` is the text with every comment and the
/// contents of every string literal blanked (same positions, newlines kept), so braces and keywords
/// are only ever read from code; `strings` are the `(start, end)` char ranges of literal contents.
struct Lexed {
    chars: Vec<char>,
    code: Vec<char>,
    strings: Vec<(usize, usize)>,
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn blank(code: &mut [char], from: usize, to: usize) {
    let to = to.min(code.len());
    for c in code.iter_mut().take(to).skip(from) {
        if *c != '\n' {
            *c = ' ';
        }
    }
}

fn lex(text: &str) -> Lexed {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut code = chars.clone();
    let mut strings = Vec::new();
    let mut i = 0;
    while i < n {
        let c = chars[i];
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            let start = i;
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            blank(&mut code, start, i);
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            let start = i;
            let mut depth = 0usize;
            while i < n {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            blank(&mut code, start, i);
            continue;
        }
        // raw strings: r"…", r#"…"#, br"…" (the `r` must start a token)
        let starts_token =
            i == 0 || !is_ident(chars[i - 1]) || (chars[i - 1] == 'b' && (i < 2 || !is_ident(chars[i - 2])));
        if c == 'r' && starts_token {
            let mut j = i + 1;
            let mut hashes = 0;
            while j < n && chars[j] == '#' {
                hashes += 1;
                j += 1;
            }
            if j < n && chars[j] == '"' {
                let start = j + 1;
                let mut k = start;
                while k < n && !(chars[k] == '"' && (0..hashes).all(|h| chars.get(k + 1 + h) == Some(&'#'))) {
                    k += 1;
                }
                strings.push((start, k.min(n)));
                blank(&mut code, start, k);
                i = (k + 1 + hashes).min(n);
                continue;
            }
        }
        if c == '"' {
            let start = i + 1;
            let mut k = start;
            while k < n && chars[k] != '"' {
                if chars[k] == '\\' {
                    k += 1;
                }
                k += 1;
            }
            let end = k.min(n);
            strings.push((start, end));
            blank(&mut code, start, end);
            i = end + 1;
            continue;
        }
        if c == '\'' {
            // a char literal ('x', '\n', '{'); anything else is a lifetime
            if chars.get(i + 1) == Some(&'\\') {
                let mut k = i + 2;
                while k < n && chars[k] != '\'' {
                    k += 1;
                }
                blank(&mut code, i + 1, k);
                i = k + 1;
                continue;
            }
            if chars.get(i + 2) == Some(&'\'') {
                blank(&mut code, i + 1, i + 2);
                i += 3;
                continue;
            }
        }
        i += 1;
    }
    Lexed { chars, code, strings }
}

/// The index just past the `}` matching the `{` at `open` (or the end of the file).
fn block_end(code: &[char], open: usize) -> usize {
    let mut depth = 0usize;
    for (k, c) in code.iter().enumerate().skip(open) {
        match c {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return k + 1;
                }
            }
            _ => {}
        }
    }
    code.len()
}

fn skip_ws(code: &[char], mut i: usize) -> usize {
    while i < code.len() && code[i].is_whitespace() {
        i += 1;
    }
    i
}

fn starts_with_at(code: &[char], i: usize, word: &str) -> bool {
    let w: Vec<char> = word.chars().collect();
    code.len() >= i + w.len() && code[i..i + w.len()] == w[..]
}

/// Every occurrence of `word` in `code` that stands alone as a token.
fn keyword_at(code: &[char], word: &str) -> Vec<usize> {
    let len = word.chars().count();
    (0..code.len())
        .filter(|&i| {
            starts_with_at(code, i, word)
                && (i == 0 || !is_ident(code[i - 1]))
                && code.get(i + len).is_none_or(|c| !is_ident(*c))
        })
        .collect()
}

/// The char ranges of `#[cfg(test)] mod name { … }` blocks (inline test modules). Only modules
/// are excluded: any other `#[cfg(test)]` item (a `use`, a helper fn) is still scanned.
fn test_module_ranges(code: &[char]) -> Vec<(usize, usize)> {
    let attr: Vec<char> = "#[cfg(test)]".chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + attr.len() <= code.len() {
        if code[i..i + attr.len()] != attr[..] {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = skip_ws(code, i + attr.len());
        // further attributes, then `pub` / `pub(…)`
        while j < code.len() && code[j] == '#' {
            while j < code.len() && code[j] != ']' {
                j += 1;
            }
            j = skip_ws(code, j + 1);
        }
        if starts_with_at(code, j, "pub") {
            j += 3;
            if code.get(j) == Some(&'(') {
                while j < code.len() && code[j] != ')' {
                    j += 1;
                }
                j += 1;
            }
            j = skip_ws(code, j);
        }
        if starts_with_at(code, j, "mod") && code.get(j + 3).is_some_and(|c| c.is_whitespace()) {
            let mut k = skip_ws(code, j + 3);
            while k < code.len() && is_ident(code[k]) {
                k += 1;
            }
            k = skip_ws(code, k);
            if code.get(k) == Some(&'{') {
                let end = block_end(code, k);
                out.push((start, end));
                i = end;
                continue;
            }
        }
        i += attr.len();
    }
    out
}

fn normalize(s: &str) -> String {
    s.to_ascii_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `id = ?` / `c.id=?1`: SQL naming one row by its own `id` (not `space_id = ?1`).
fn filters_one_id(sql: &str) -> bool {
    let b: Vec<char> = sql.chars().collect();
    keyword_at(&b, "id").into_iter().any(|i| {
        let j = skip_ws(&b, i + 2);
        b.get(j) == Some(&'=') && b.get(skip_ws(&b, j + 1)) == Some(&'?')
    })
}

/// Names that read one thread hop: the parent link column, the core resolver's one-hop field, and
/// every one-hop reader `ancestry.rs` exports ([`ONE_HOP_READERS`]). A loop around any of them
/// outside ancestry.rs is a second walk.
const PARENT_TOKENS: [&str; 4] = ["parent_message_id", "parent_channel", "parent_meta", "thread_parent"];

/// The public functions and statements of `ancestry.rs` that read ONE hop of a thread chain (a
/// parent link, or what sits one hop up). Calling one in a loop elsewhere walks the chain again.
const ONE_HOP_READERS: [&str; 4] = ["thread_parent_meta", "thread_parent_id", "channel_structure", "ACCOUNT_CHATS"];

/// The rest of `ancestry.rs`'s public items: whole-chain answers (a walk, or a bounded SQL walk)
/// and plain values. Every public item there is in exactly one of the two lists
/// (`every_public_ancestry_item_is_classified`), so a new one-hop reader can't slip past the loop
/// rule unnamed.
const WHOLE_CHAIN_OR_VALUE: [&str; 20] = [
    "MAX_THREAD_DEPTH",
    "TOO_DEEP_CODE",
    "TOO_DEEP_MESSAGE",
    "ChannelHop",
    "ParentHop",
    "ChainStep",
    "WalkOutcome",
    "hops",
    "root_channel_id",
    "depth",
    "walk",
    "chain_admits",
    "check_new_thread_depth",
    "channel_space",
    "ParentMeta",
    "Structural",
    "descendant_threads_and_messages",
    "root_channel_sql",
    "visible_channel_sql",
    "channel_space_sql",
];

/// The guard's verdict on one source file (`rel` is its path under `src/`). Scans the WHOLE file
/// except inline `#[cfg(test)]` modules, which are removed by parsing (D-443, D3 r9):
/// 1. a recursive CTE in any string literal;
/// 2. SQL that joins a channel's `parent_message_id` to its parent `message` (any line layout);
/// 3. SQL that reads one channel's `parent_message_id` by id (the step of a Rust walk);
/// 4. a `loop` / `while` / counting `for` whose header or body reads a parent link or a one-hop
///    helper;
/// 5. a function that reads a parent link and calls itself (a recursive walk).
fn scan_source(rel: &str, full: &str) -> Vec<String> {
    let lexed = lex(full);
    let excluded = test_module_ranges(&lexed.code);
    let in_test = |pos: usize| excluded.iter().any(|&(s, e)| pos >= s && pos < e);
    let line_of = |pos: usize| lexed.chars[..pos].iter().filter(|c| **c == '\n').count() + 1;
    let text = |from: usize, to: usize| lexed.chars[from..to].iter().collect::<String>();
    let mut violations = Vec::new();

    for &(s, e) in lexed.strings.iter().filter(|(s, _)| !in_test(*s)) {
        let sql = normalize(&text(s, e));
        let line = line_of(s);
        if sql.contains("with recursive") {
            violations.push(format!("{rel}:{line}: recursive CTE outside {ALLOWED}"));
        }
        if sql.contains("parent_message_id") && (sql.contains("join message") || sql.contains("from message")) {
            violations
                .push(format!("{rel}:{line}: SQL joins a thread's parent_message_id to its message outside {ALLOWED}"));
        }
        if sql.contains("select")
            && sql.contains("parent_message_id")
            && sql.contains("from channel")
            && filters_one_id(&sql)
        {
            violations.push(format!("{rel}:{line}: one channel's parent_message_id read by id outside {ALLOWED}"));
        }
    }

    let code = &lexed.code;
    // code (comments blanked) plus the string literals inside the range: a comment that names a
    // parent link is not a walk
    let reads_parent = |from: usize, to: usize| {
        let mut body: String = code[from..to].iter().collect();
        for &(s, e) in lexed.strings.iter().filter(|(s, e)| *s >= from && *e <= to) {
            body.push(' ');
            body.push_str(&text(s, e));
        }
        let lower = normalize(&body);
        PARENT_TOKENS.iter().any(|t| lower.contains(t))
            || ONE_HOP_READERS.iter().any(|name| !keyword_at(&body.chars().collect::<Vec<_>>(), name).is_empty())
    };
    let mut loops: Vec<usize> = keyword_at(code, "loop");
    loops.extend(keyword_at(code, "while"));
    for f in keyword_at(code, "for") {
        // only counting loops (`for _ in 0..32`): iterating a collection is not a walk
        let Some(open) = (f..code.len()).find(|&k| code[k] == '{' || code[k] == ';') else { continue };
        let header: String = code[f..open].iter().collect();
        if code[open] == '{' && header.contains(" in ") && header.contains("..") {
            loops.push(f);
        }
    }
    loops.sort_unstable();
    for kw in loops.into_iter().filter(|k| !in_test(*k)) {
        let Some(open) = (kw..code.len()).find(|&k| code[k] == '{') else { continue };
        let end = block_end(code, open);
        if reads_parent(kw, end) {
            violations.push(format!("{rel}:{}: a loop over thread parents outside {ALLOWED}", line_of(kw)));
        }
    }
    for f in keyword_at(code, "fn").into_iter().filter(|k| !in_test(*k)) {
        let mut k = skip_ws(code, f + 2);
        let name_start = k;
        while k < code.len() && is_ident(code[k]) {
            k += 1;
        }
        let name: String = code[name_start..k].iter().collect();
        let Some(open) = (k..code.len()).find(|&j| code[j] == '{' || code[j] == ';') else { continue };
        if name.is_empty() || code[open] == ';' {
            continue;
        }
        let end = block_end(code, open);
        let body = &code[open..end];
        let calls_itself = keyword_at(body, &name)
            .into_iter()
            .any(|p| body.get(skip_ws(body, p + name.chars().count())) == Some(&'('));
        if calls_itself && reads_parent(open, end) {
            violations.push(format!("{rel}:{}: recursive function over thread parents outside {ALLOWED}", line_of(f)));
        }
    }
    violations
}

/// D-443 choke-point guard: NO file under `crates/chorus-server/src/` except `ancestry.rs` may
/// contain a recursive CTE or a thread parent-walk over `message`/`channel`.
#[test]
fn no_second_ancestry_walk_outside_ancestry_module() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    files.sort();

    let mut violations = Vec::new();
    let mut found_ancestry = false;
    for path in files {
        let rel = path.strip_prefix(&src_dir).unwrap().to_string_lossy().replace('\\', "/");
        if rel == ALLOWED {
            found_ancestry = true;
            continue;
        }
        let full = std::fs::read_to_string(&path).expect("read src file");
        violations.extend(scan_source(&rel, &full));
    }

    assert!(found_ancestry, "crates/chorus-server/src/ancestry.rs must exist as the single ancestry choke point");
    assert!(
        violations.is_empty(),
        "Found ancestry walks outside crates/chorus-server/src/ancestry.rs:\n{}",
        violations.join("\n")
    );
}

/// The one file the guard allows a walk in (D-443: the allow-list names only the module).
const ALLOWED: &str = "ancestry.rs";

/// A planted second walk in the sync socket file, after a `#[cfg(test)]` module at its top (the
/// real `app/sync.rs` opens with `#[cfg(test)] pub(crate) mod test_hooks`). Fixture text, not code.
const PLANTED_SYNC: &str = r##"use crate::db::Db;

#[cfg(test)]
pub(crate) mod test_hooks {
    pub fn hook() {}
}

pub fn root_of(conn: &rusqlite::Connection, mut channel: String) -> rusqlite::Result<String> {
    loop {
        let parent: Option<String> = conn.query_row(
            "SELECT p.channel_id
               FROM channel c
               JOIN message p
                 ON p.id = c.parent_message_id
              WHERE c.id = ?1",
            [&channel],
            |r| r.get(0),
        )?;
        match parent {
            Some(p) => channel = p,
            None => return Ok(channel),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn t() {}
}
"##;

/// A planted second walk in the paged catch-up file, after a non-module `#[cfg(test)]` item (the
/// real `app/paged.rs` has `#[cfg(test)] use std::io::Read;` near its top). Fixture text, not code.
const PLANTED_PAGED: &str = r##"use std::collections::HashSet;
#[cfg(test)]
use std::io::Read;

fn top(conn: &rusqlite::Connection, start: &str) -> rusqlite::Result<String> {
    let mut cur = start.to_string();
    let mut seen = HashSet::new();
    while seen.insert(cur.clone()) {
        let row: Option<(String, Option<String>)> = conn
            .prepare_cached(
                "SELECT kind, parent_message_id
                 FROM channel
                 WHERE id = ?1",
            )?
            .query_row([&cur], |r| Ok((r.get(0)?, r.get(1)?)))
            .ok();
        let Some((_, Some(parent))) = row else { break };
        cur = conn.query_row("SELECT channel_id FROM message WHERE id = ?1", [&parent], |r| r.get(0))?;
    }
    Ok(cur)
}
"##;

#[test]
fn guard_catches_a_planted_walk_in_app_sync() {
    let found = scan_source("app/sync.rs", PLANTED_SYNC);
    assert!(
        found.iter().any(|v| v.starts_with("app/sync.rs:11:") && v.contains("joins a thread's parent_message_id")),
        "the multi-line SQL hop after a #[cfg(test)] module must be caught: {found:?}"
    );
    assert!(
        found.iter().any(|v| v.starts_with("app/sync.rs:9:") && v.contains("a loop over thread parents")),
        "the Rust loop around it must be caught: {found:?}"
    );
}

#[test]
fn guard_catches_a_planted_walk_in_app_paged() {
    let found = scan_source("app/paged.rs", PLANTED_PAGED);
    assert!(
        found.iter().any(|v| v.starts_with("app/paged.rs:11:") && v.contains("parent_message_id read by id")),
        "the per-hop lookup after a #[cfg(test)] use must be caught: {found:?}"
    );
    assert!(
        found.iter().any(|v| v.starts_with("app/paged.rs:8:") && v.contains("a loop over thread parents")),
        "the while loop must be caught: {found:?}"
    );
}

/// A planted walk through the one-hop helper the r9 guard missed (r9 Opus 5):
/// `ancestry::channel_structure` returns a channel's `parent_message_id`, and its SQL lives in
/// ancestry.rs, so only the loop around it shows the walk. Fixture text, not code.
const PLANTED_ONE_HOP: &str = r##"use crate::ancestry;

pub fn root_of(conn: &rusqlite::Connection, start: &str) -> rusqlite::Result<String> {
    let mut cur = start.to_string();
    loop {
        let Some((_, kind, parent, _)) = ancestry::channel_structure(conn, &cur)? else { return Ok(cur) };
        if kind.as_deref() != Some("thread") {
            return Ok(cur);
        }
        let Some(p) = parent else { return Ok(cur) };
        cur = crate::messages::message_channel(conn, &p)?;
    }
}
"##;

#[test]
fn guard_catches_a_loop_over_a_one_hop_ancestry_helper() {
    let found = scan_source("app/sync.rs", PLANTED_ONE_HOP);
    assert!(
        found.iter().any(|v| v.starts_with("app/sync.rs:5:") && v.contains("a loop over thread parents")),
        "a loop calling ancestry::channel_structure must be caught: {found:?}"
    );
}

/// Every public item of `ancestry.rs` is classified as a one-hop reader (the loop rule names it) or
/// as a whole-chain answer or value (D3 r10, r9 Opus 5).
#[test]
fn every_public_ancestry_item_is_classified() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(ALLOWED);
    let lexed = lex(&std::fs::read_to_string(path).unwrap());
    let code = &lexed.code;
    let mut names = Vec::new();
    for at in keyword_at(code, "pub") {
        // `pub fn x`, `pub const X`, `pub(crate) struct X`: the identifier after the item keyword
        let mut k = skip_ws(code, at + 3);
        if code.get(k) == Some(&'(') {
            k = (k..code.len()).find(|&j| code[j] == ')').unwrap() + 1;
        }
        let k = skip_ws(code, k);
        let kw_end = (k..code.len()).find(|&j| !is_ident(code[j])).unwrap();
        let kw: String = code[k..kw_end].iter().collect();
        if !matches!(kw.as_str(), "fn" | "const" | "static" | "struct" | "enum" | "type") {
            continue;
        }
        let n = skip_ws(code, kw_end);
        let n_end = (n..code.len()).find(|&j| !is_ident(code[j])).unwrap();
        names.push(code[n..n_end].iter().collect::<String>());
    }
    assert!(names.len() > 10, "found only {names:?}");
    let unclassified: Vec<&String> = names
        .iter()
        .filter(|n| !ONE_HOP_READERS.contains(&n.as_str()) && !WHOLE_CHAIN_OR_VALUE.contains(&n.as_str()))
        .collect();
    assert!(
        unclassified.is_empty(),
        "public items of ancestry.rs not classified as one-hop readers or whole-chain answers: {unclassified:?}"
    );
}

/// Only inline `#[cfg(test)]` modules are skipped, and comments naming the parent link are not walks;
/// a recursive function over the link is.
#[test]
fn guard_skips_only_test_modules() {
    let inside_tests_only = "fn a() {}\n#[cfg(test)]\nmod tests {\n    fn walk() { loop { let _ = \"SELECT parent_message_id FROM channel WHERE id = ?1\"; } }\n}\n";
    assert!(scan_source("x.rs", inside_tests_only).is_empty(), "a walk inside a test module is a fixture");

    let comment_only = "fn a() {\n    loop {\n        // the thread's parent_message_id is read by ancestry::walk\n        break;\n    }\n}\n";
    assert!(scan_source("x.rs", comment_only).is_empty(), "a comment is not a walk");

    let recursive = "fn up(c: &C, id: &str) -> String {\n    match c.parent_channel(id) { Some(p) => up(c, &p), None => id.into() }\n}\n";
    let found = scan_source("x.rs", recursive);
    assert!(found.iter().any(|v| v.contains("recursive function")), "{found:?}");

    // braces inside a string, a raw string and a char must not end the test module early (the walk
    // after them is still inside it); the walk after the module is caught
    let braces_in_strings = "#[cfg(test)]\nmod tests {\n    const S: &str = \"}}}\";\n    const R: &str = r#\"}\"#;\n    const C: char = '}';\n    fn w() { loop { let _ = \"SELECT parent_message_id FROM channel WHERE id = ?1\"; } }\n}\nfn b() { while true { let _ = \"SELECT x FROM message m JOIN channel c ON m.id = c.parent_message_id\"; } }\n";
    let found = scan_source("x.rs", braces_in_strings);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.iter().all(|v| v.starts_with("x.rs:8:")), "{found:?}");
}

/// D-442: threads nest at most 32 levels. Creating depth 32 succeeds; depth 33 is refused for both
/// owner and member with code `thread_too_deep` and `"Threads can't nest deeper than 32 levels"`.
#[test]
fn channel_create_refuses_nesting_beyond_32_levels() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");
    let pat = w.member(&bob, "Pat");
    let space = w.space(&alice, "shared", "Shared");
    let scope = format!("space:{space}");
    w.join(&alice, &space, &bob);
    let root = w.channel(&alice, &space, "text", "root", json!({}));

    let mut cur_ch = root.clone();
    let mut cur_msg = w.say(&alice, &space, &cur_ch, &[&kai], "hop 0");
    for depth in 1..=32 {
        let creator = if depth == 32 { &bob } else { &alice };
        let author = if depth == 32 { &pat } else { &kai };
        cur_ch = w.channel(creator, &space, "thread", &format!("t{depth}"), json!({"parent_message_id": cur_msg}));
        cur_msg = w.say(creator, &space, &cur_ch, &[author], &format!("hop {depth}"));
    }

    // Attempting level 33 must be refused for BOTH owner and member.
    for who in [&alice, &bob] {
        let t33 = w.id();
        let (code, why) = w.refusal(
            who,
            "channel.create",
            &scope,
            &t33,
            json!({"space_id": space, "kind": "thread", "name": "t33", "parent_message_id": cur_msg}),
        );
        assert_eq!(code, "thread_too_deep", "depth 33 must return code thread_too_deep for {who}: {why}");
        assert_eq!(why, "Threads can't nest deeper than 32 levels", "exact D-442 refusal text for {who}");
    }

    // Hidden viewer without `view` on root still gets `forbidden` (no depth existence oracle).
    let carol = w.account("person", "carol");
    w.join(&alice, &space, &carol);
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &root,
        json!({"target_type": "account", "target_id": carol, "allow": [], "deny": ["view"]}),
    );
    let t33_carol = w.id();
    let (ccode, _) = w.refusal(
        &carol,
        "channel.create",
        &scope,
        &t33_carol,
        json!({"space_id": space, "kind": "thread", "name": "t33c", "parent_message_id": cur_msg}),
    );
    assert_eq!(ccode, "forbidden", "viewer without root view must get forbidden, not thread_too_deep");
}

/// Per-site ancestry matrix: every consumer site × every ancestry condition:
/// - `at_depth_8`, `at_depth_31`, `at_cap_32` (visible/open; 8 and 31 pin that no consumer keeps a
///   shorter cap of its own, as the REST kept-chat check once did with a loop of 8)
/// - `cap_plus_1_33` (fails closed)
/// - `cycle` (fails closed)
/// - `cross_space` (fails closed)
/// - `null_space_id` (fails closed)
/// - `null_channel_id` (fails closed)
/// - `null_parent_id` (fails closed)
/// - `private_aside_ancestor` (fails closed for Bob)
/// - `prejoin_history_ancestor` (fails closed for Bob)
/// - `soft_deleted_ancestor_open` (D-273: visible/open!)
/// - `erased_ancestor_closed` (D-271: closed/hidden!)
#[test]
fn per_site_ancestry_matrix() {
    let poll_def = json!({
        "question": "Go?",
        "multiple": false,
        "options": [{"id": "a", "text": "Yes"}, {"id": "b", "text": "No"}]
    });
    let cases = [
        ("at_depth_8", true, true),
        ("at_depth_31", true, true),
        ("at_cap_32", true, true),
        ("cap_plus_1_33", false, false),
        ("cycle", false, false),
        ("cross_space", false, false),
        ("null_space_id", false, false),
        ("null_channel_id", false, false),
        ("null_parent_id", false, false),
        ("private_aside_ancestor", false, true), // hidden for Bob, open for Alice
        ("prejoin_history_ancestor", false, true), // hidden for Bob, open for Alice
        ("soft_deleted_ancestor_open", true, true),
        ("erased_ancestor_closed", false, false),
    ];

    for (case, expect_bob_visible, expect_open_policy) in cases {
        let mut w = World::new();
        let alice = w.account("system", "alice");
        let bob = w.account("person", "bob");
        let kai = w.member(&alice, "Kai");
        let pat = w.member(&bob, "Pat");
        let space = w.space(&alice, "shared", "Shared");
        let scope = format!("space:{space}");
        let root = w.channel(&alice, &space, "text", "root", json!({}));

        if case == "prejoin_history_ancestor" {
            w.op(
                &alice,
                "space.set_permission",
                &scope,
                &space,
                json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["history"]}),
            );
        } else {
            w.join(&alice, &space, &bob);
        }

        let depth = match case {
            "at_depth_8" => 8usize,
            "at_depth_31" => 31usize,
            "at_cap_32" => 32usize,
            "cap_plus_1_33" => 33usize,
            _ => 3usize,
        };

        let m0_extra =
            if case == "private_aside_ancestor" { json!({"visibility": {"mode": "system_only"}}) } else { json!({}) };
        let t0 = w.at();
        let m0 = w.say_at(&alice, &space, &root, &[&kai], "m0 root", t0, m0_extra);

        let mut prev_msg = m0.clone();
        let mut first_thread = String::new();
        let mut leaf_ch = root.clone();

        // Build up to min(depth, 32) via real ingest; for cap_plus_1_33 insert the 33rd thread directly
        // to simulate pre-existing over-deep data (since creation at 33 is refused by D-442).
        for hop in 1..=depth {
            if hop <= 32 {
                leaf_ch =
                    w.channel(&alice, &space, "thread", &format!("t{hop}"), json!({"parent_message_id": prev_msg}));
                if hop == 1 {
                    first_thread = leaf_ch.clone();
                }
                if hop == 1 && case == "prejoin_history_ancestor" {
                    w.join(&alice, &space, &bob);
                }
                if hop < depth {
                    prev_msg = w.say(&alice, &space, &leaf_ch, &[&kai], &format!("m{hop}"));
                }
            } else {
                // Pre-existing 33rd thread row + leaf message op
                let extra_ch = w.id();
                let extra_at = w.at();
                w.c.execute(
                    "INSERT INTO channel(id, space_id, kind, name, parent_message_id, created_at)
                     VALUES (?1, ?2, 'thread', 't33', ?3, ?4)",
                    rusqlite::params![extra_ch, space, prev_msg, extra_at],
                )
                .unwrap();
                leaf_ch = extra_ch;
            }
        }

        // Leaf message with mention + poll (inserted directly for cap_plus_1_33 since writes at 33 are refused).
        let (leaf_msg_id, leaf_op) = if case == "cap_plus_1_33" {
            let mid = w.id();
            let at = w.at();
            let mut op = make_op(
                w.id(),
                "message.send",
                &scope,
                Some(&mid),
                at,
                90,
                json!({
                    "channel_id": leaf_ch,
                    "authors": [kai],
                    "text": "@bob deep 33",
                    "entities": [{"type": "mention", "offset": 0, "length": 4, "target_type": "account", "target_id": bob}],
                    "poll": poll_def,
                }),
            );
            op.account_id = Some(alice.clone());
            op.occurred_at = Some(at);
            op.received_at = Some(at);
            w.c.execute(
                "INSERT INTO message(id, channel_id, account_id, occurred_at, received_at, text, entities, poll)
                 VALUES (?1, ?2, ?3, ?4, ?4, '@bob deep 33', '[]', ?5)",
                rusqlite::params![mid, leaf_ch, alice, at, poll_def.to_string()],
            )
            .unwrap();
            w.c.execute("INSERT INTO message_author(message_id, member_id, position) VALUES (?1, ?2, 0)", [&mid, &kai])
                .unwrap();
            (mid, op)
        } else {
            let mid = w.id();
            let op = w.op(
                &alice,
                "message.send",
                &scope,
                &mid,
                json!({
                    "channel_id": leaf_ch,
                    "authors": [kai],
                    "text": "@bob check",
                    "entities": [{"type": "mention", "offset": 0, "length": 4, "target_type": "account", "target_id": bob}],
                    "poll": poll_def,
                }),
            );
            (mid, op)
        };

        // Apply post-setup ancestry condition.
        match case {
            "cycle" => {
                w.c.execute("UPDATE channel SET parent_message_id = ?2 WHERE id = ?1", [&first_thread, &leaf_msg_id])
                    .unwrap();
                digests::clear(&w.c).unwrap();
            }
            "cross_space" => {
                let other = w.space(&alice, "shared", "Other");
                let other_room = w.channel(&alice, &other, "text", "other", json!({}));
                let other_msg = w.say(&alice, &other, &other_room, &[&kai], "foreign");
                w.c.execute("UPDATE channel SET parent_message_id = ?2 WHERE id = ?1", [&first_thread, &other_msg])
                    .unwrap();
                digests::clear(&w.c).unwrap();
            }
            "null_space_id" => {
                w.c.execute("UPDATE channel SET space_id = NULL WHERE id = ?1", [&first_thread]).unwrap();
                digests::clear(&w.c).unwrap();
            }
            "null_channel_id" => {
                w.c.execute("UPDATE message SET channel_id = NULL WHERE id = ?1", [&m0]).unwrap();
                digests::clear(&w.c).unwrap();
            }
            "null_parent_id" => {
                w.c.execute("UPDATE channel SET parent_message_id = NULL WHERE id = ?1", [&first_thread]).unwrap();
                digests::clear(&w.c).unwrap();
            }
            "soft_deleted_ancestor_open" => {
                w.op(&alice, "message.delete", &scope, &m0, json!({}));
            }
            "erased_ancestor_closed" => {
                w.c.execute("DELETE FROM message WHERE id = ?1", [&m0]).unwrap();
                digests::clear(&w.c).unwrap();
            }
            _ => {}
        }

        let bob_p = Principal::owner(&bob);

        // 1. perms::can (root view permission — aside/history still have root view, broken/cap+1 do not)
        let expect_perm_view = expect_open_policy;
        assert_eq!(perms::can(&w.c, &bob, &leaf_ch, "view").unwrap(), expect_perm_view, "{case}: perms::can(view)");

        // 2. sync visibility (`visibility::op_visible_to`)
        assert_eq!(
            visibility::op_visible_to(&w.c, &bob, &leaf_op).unwrap(),
            expect_bob_visible,
            "{case}: visibility::op_visible_to"
        );

        // 3. digests agree with reference visibility
        let ref_d = visibility::visible_digest(&w.c, &bob, &scope).unwrap();
        let cached_d = digests::digest_in(&w.c, &bob, &scope, None).unwrap();
        assert_eq!(cached_d, ref_d, "{case}: digests::digest_in matches visible_digest");

        // 4. REST messages: channels, list, one
        let chs = messages::channels(&w.c, &bob_p, &space).unwrap().unwrap();
        let lists_leaf = chs["items"].as_array().unwrap().iter().any(|c| c["id"] == leaf_ch);
        assert_eq!(lists_leaf, expect_bob_visible, "{case}: messages::channels");
        assert_eq!(
            messages::list(&w.c, &bob_p, &leaf_ch, &messages::Page::default()).unwrap().is_some(),
            expect_bob_visible,
            "{case}: messages::list"
        );
        assert_eq!(
            messages::one(&w.c, &bob_p, &leaf_msg_id).unwrap().is_some(),
            expect_bob_visible,
            "{case}: messages::one"
        );

        // 5. search_view::CurrentView
        let mut view = search_view::CurrentView::new(&w.c, &bob_p).unwrap();
        assert_eq!(view.channel_visible(&leaf_ch).unwrap(), expect_bob_visible, "{case}: search_view::channel_visible");
        assert_eq!(view.message(&leaf_msg_id).unwrap(), expect_bob_visible, "{case}: search_view::message");

        // 6. receipts::reads + live receipts::eligible_space + live app::typing::channel
        assert_eq!(
            receipts::reads(&w.c, &bob_p, &leaf_ch).unwrap().is_some(),
            expect_bob_visible,
            "{case}: receipts::reads"
        );
        assert_eq!(
            receipts::eligible_space(&w.c, &bob, &leaf_ch).is_some(),
            expect_bob_visible,
            "{case}: receipts::eligible_space"
        );
        assert_eq!(
            app::typing_channel_eligible(&w.c, &bob, &leaf_ch),
            expect_bob_visible,
            "{case}: app::typing::channel"
        );

        // 7. polls::vote_denied
        let vote_t = w.at();
        let vote = make_op(
            w.id(),
            "poll.vote",
            &format!("account:{bob}"),
            Some(&leaf_msg_id),
            vote_t,
            91,
            json!({"member_id": pat, "choices": ["a"]}),
        );
        assert_eq!(
            polls::vote_denied(&w.c, &bob, &vote, vote_t).unwrap().is_none(),
            expect_bob_visible,
            "{case}: polls::vote_denied"
        );

        // 8. identity_load: chat_policy (its no-resolve shortcut here) equals the full resolve
        let at = w.at();
        let pol = identity_load::chat_policy(&w.c, &bob, at, &leaf_ch).unwrap();
        assert_eq!(pol.kept != perms::Kept::Closed, expect_open_policy, "{case}: identity_load::chat_policy");
        assert_eq!(
            pol,
            identity_load::resolved(&w.c, &bob, at, &leaf_ch).unwrap(),
            "{case}: identity_load::chat_policy's shortcut against the full resolve"
        );

        // 9. perms::read_only + ingest write for Bob
        let send_t = w.at();
        let send_bob = make_op(
            w.id(),
            "message.send",
            &scope,
            Some(&w.id()),
            send_t,
            92,
            json!({"channel_id": leaf_ch, "authors": [pat], "text": "reply", "entities": []}),
        );
        assert_eq!(
            perms::read_only(&w.c, &send_bob).unwrap().is_none(),
            expect_open_policy,
            "{case}: perms::read_only"
        );
        let (_, accepted) = ingest::accept(&w.c, &session(&bob, send_t), send_bob, send_t, false).unwrap();
        assert_eq!(accepted.is_some(), expect_bob_visible, "{case}: ingest send by Bob");

        // 10. activity delivery recheck (`process_due`) for Bob's queued mention (when one was queued before corruption)
        if case != "cap_plus_1_33" {
            let _ = w.due();
            let delivered: i64 =
                w.c.query_row(
                    "SELECT count(*) FROM notification
                     WHERE recipient_account_id = ?1
                       AND json_extract(payload, '$.message_id') = ?2
                       AND delivered_at IS NOT NULL",
                    rusqlite::params![&bob, &leaf_msg_id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(delivered > 0, expect_bob_visible, "{case}: notification delivered for Bob");
        }

        // 11. spaces::authors (check Kai visibility when only leaf_msg exists under hidden/broken ancestor; skip cases where Alice also wrote visible M0 in root)
        if matches!(case, "private_aside_ancestor" | "prejoin_history_ancestor") {
            let authors = spaces::authors(&w.c, &bob, &space).unwrap();
            let has_kai = authors["members"].as_array().unwrap().iter().any(|m| m["id"] == kai);
            assert!(!has_kai, "{case}: spaces::authors must not expose Kai through hidden ancestor thread");
        }
    }
}

/// Opus 1 / Hydrogen 2: a 5,000-hop nested thread chain on a 2 MiB stack thread must NEVER
/// overflow the stack in `search_view::CurrentView::message` or `selection`, and fails closed
/// cleanly under D-442.
#[test]
fn search_view_walk_survives_5000_deep_chain_on_2mib_stack() {
    let handle = std::thread::Builder::new()
        .name("deep-chain-2mib".into())
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let mut w = World::new();
            let alice = w.account("system", "alice");
            let space = w.space(&alice, "shared", "Shared");
            let root = w.channel(&alice, &space, "text", "root", json!({}));

            let tx = w.c.unchecked_transaction().unwrap();
            let mut prev_msg = "m-0000".to_string();
            tx.execute(
                "INSERT INTO message(id, channel_id, account_id, occurred_at, received_at, text, entities)
                 VALUES (?1, ?2, ?3, 1, 1, 'root', '[]')",
                rusqlite::params![prev_msg, root, alice],
            )
            .unwrap();
            for depth in 1..=5000usize {
                let ch = format!("t-{depth:04}");
                let msg = format!("m-{depth:04}");
                tx.execute(
                    "INSERT INTO channel(id, space_id, kind, name, parent_message_id, created_at)
                     VALUES (?1, ?2, 'thread', ?1, ?3, ?4)",
                    rusqlite::params![ch, space, prev_msg, depth as i64],
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO message(id, channel_id, account_id, occurred_at, received_at, text, entities)
                     VALUES (?1, ?2, ?3, ?4, ?4, 'deep', '[]')",
                    rusqlite::params![msg, ch, alice, (depth + 1) as i64],
                )
                .unwrap();
                prev_msg = msg;
            }
            tx.commit().unwrap();

            let p = Principal::owner(&alice);
            let mut view = search_view::CurrentView::new(&w.c, &p).unwrap();
            assert!(!view.message(&prev_msg).unwrap(), "5000-deep chain exceeds D-442 cap and fails closed");
            let (allowed_json, _, _) = view.selection().unwrap();
            let allowed: Vec<String> = serde_json::from_str(&allowed_json).unwrap();
            assert!(allowed.contains(&root), "root channel stays searchable");
            assert!(allowed.contains(&"t-0032".to_string()), "depth-32 thread stays searchable");
            assert!(!allowed.contains(&"t-0033".to_string()), "depth-33 thread fails closed");
            assert!(!allowed.contains(&"t-5000".to_string()), "depth-5000 thread fails closed");
        })
        .expect("spawn 2 MiB thread");
    handle.join().expect("2 MiB stack thread must not panic or overflow");
}

/// D3 merge (review finding 1): the REST kept-chat check (`search_view::CurrentView::kept_chat_visible`)
/// once walked thread parents in a loop of its own capped at 8, so a thread 8 or more levels deep
/// vanished from `messages::list` / `messages::one` / receipts while sync still sent it. Every depth
/// up to D-442's 32 must read, and 33 must not; all mismatches are reported together.
#[test]
fn rest_reads_reach_every_thread_depth_up_to_the_cap() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");
    let space = w.space(&alice, "shared", "Shared");
    w.join(&alice, &space, &bob);
    let root = w.channel(&alice, &space, "text", "root", json!({}));
    let mut cur_msg = w.say(&alice, &space, &root, &[&kai], "depth 0");
    let mut levels = Vec::new();
    for depth in 1..=32 {
        let ch = w.channel(&alice, &space, "thread", &format!("t{depth}"), json!({"parent_message_id": cur_msg}));
        cur_msg = w.say(&alice, &space, &ch, &[&kai], &format!("depth {depth}"));
        levels.push((depth, ch, cur_msg.clone()));
    }
    // a pre-existing 33rd level (creating it is refused, D-442)
    let (ch33, msg33, at) = (w.id(), w.id(), w.at());
    w.c.execute(
        "INSERT INTO channel(id, space_id, kind, name, parent_message_id, created_at) VALUES (?1, ?2, 'thread', 't33', ?3, ?4)",
        rusqlite::params![ch33, space, cur_msg, at],
    )
    .unwrap();
    w.c.execute(
        "INSERT INTO message(id, channel_id, account_id, occurred_at, received_at, text, entities) VALUES (?1, ?2, ?3, ?4, ?4, 'depth 33', '[]')",
        rusqlite::params![msg33, ch33, alice, at],
    )
    .unwrap();
    levels.push((33, ch33, msg33));

    let bob_p = Principal::owner(&bob);
    let mut wrong = Vec::new();
    for (depth, ch, msg) in &levels {
        let want = *depth <= 32;
        let got = [
            ("messages::list", messages::list(&w.c, &bob_p, ch, &messages::Page::default()).unwrap().is_some()),
            ("messages::one", messages::one(&w.c, &bob_p, msg).unwrap().is_some()),
            ("receipts::reads", receipts::reads(&w.c, &bob_p, ch).unwrap().is_some()),
        ];
        for (site, ok) in got {
            if ok != want {
                wrong.push(format!("depth {depth}: {site} answered {ok}, expected {want}"));
            }
        }
    }
    assert!(wrong.is_empty(), "REST reads disagree with D-442's cap:\n{}", wrong.join("\n"));
}

/// Non-ignored smoke check of the 32-deep chain hot paths (sync visibility, digest, REST page, and
/// 6-member notification fan-out) to keep bounded cost pinned in every gate run.
#[test]
fn deep_chain_32_hot_paths_stay_bounded() {
    use chorus_server::activity;

    let mut w = World::new();
    let owner = w.account("system", "owner");
    let owner_m = w.member(&owner, "Owner");
    let space = w.space(&owner, "shared", "Shared");
    let scope = format!("space:{space}");
    let mut others = Vec::new();
    for i in 0..6 {
        let acct = w.account("person", &format!("u{i}"));
        w.join(&owner, &space, &acct);
        others.push(acct);
    }
    let root = w.channel(&owner, &space, "text", "root", json!({}));
    let mut cur_ch = root;
    let mut cur_msg = w.say(&owner, &space, &cur_ch, &[&owner_m], "hop 0");
    for depth in 1..=32 {
        cur_ch = w.channel(&owner, &space, "thread", &format!("t{depth}"), json!({"parent_message_id": cur_msg}));
        cur_msg = w.say(&owner, &space, &cur_ch, &[&owner_m], &format!("hop {depth}"));
    }
    let mut deep_ops = Vec::with_capacity(50);
    for i in 0..50 {
        let mid = w.id();
        let op = w.op(
            &owner,
            "message.send",
            &scope,
            &mid,
            json!({"channel_id": cur_ch, "authors": [owner_m], "text": format!("msg {i}"), "entities": []}),
        );
        deep_ops.push(op);
    }

    let reader = &others[0];
    let started = std::time::Instant::now();
    for o in &deep_ops {
        assert!(visibility::op_visible_to(&w.c, reader, o).unwrap());
    }
    digests::clear(&w.c).unwrap();
    let d_cold = digests::digest_in(&w.c, reader, &scope, None).unwrap();
    let d_ref = visibility::visible_digest(&w.c, reader, &scope).unwrap();
    assert_eq!(d_cold, d_ref);
    let page = messages::list(
        &w.c,
        &Principal::owner(reader),
        &cur_ch,
        &messages::Page { limit: Some(50), ..Default::default() },
    )
    .unwrap()
    .unwrap();
    assert_eq!(page["items"].as_array().unwrap().len(), 50);
    let fanout_now = w.at();
    for (idx, o) in deep_ops.iter().take(20).enumerate() {
        activity::on_op(&w.c, o, fanout_now + idx as i64).unwrap();
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed.as_secs_f64() < 10.0,
        "32-deep chain smoke budget exceeded 10 s in debug/gate profile: {elapsed:?}"
    );
}
