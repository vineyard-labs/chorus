//! D-443 choke-point guard for "may this account read / speak in this chat" (D3 r10 review finding 2).
//!
//! `identity_load::chat_policy` / `chat_policy_after` are THE answer for writes, fan-out and delivery:
//! they hold the shared-space shortcut and the full resolve behind it. No other file under
//! `crates/chorus-server/src/` may answer the question its own way. Outside `identity_load.rs` (the
//! whole allow-list) the source scan finds none of:
//! - core's policy entry points: `server_chat_policy`, `may_speak`, `chat_at`, and `access::chat`,
//!   `access::exclusions` and `identity::resolve` (by path, by `use` list, by alias, or through a
//!   glob import); a module renamed by `use … as` or `{self as …}` is itself the violation, since
//!   the scan cannot follow the new name;
//! - the loader and the reference path: `identity_load::load`, `identity_load::resolved`;
//! - the shortcut's own pieces (and round nine's): `excluded_on_chain`, `EXCLUDED_CHANNELS`,
//!   `has_exclusions`, `HAS_EXCLUSIONS`, `resolve_policy`;
//! - any string literal containing `chat_exclude` (reading the exclusion prefs).
//!
//! Comments and inline `#[cfg(test)] mod` blocks are not scanned. A planted copy of round nine's
//! `perms.rs` shortcut, which answered shared chats from its own exclusion check, must go red.

mod common;

use std::path::Path;

use common::source_scan::{collect_rs_files, is_ident, keyword_at, lex, skip_ws, starts_with_at, test_module_ranges};

/// The one module allowed to answer the chat-policy question.
const ALLOWED: &str = "identity_load.rs";

/// Identifiers that only the chat-policy module may name.
const BANNED_IDENTS: &[&str] = &[
    "server_chat_policy",
    "may_speak",
    "chat_at",
    "has_exclusions",
    "HAS_EXCLUSIONS",
    "excluded_on_chain",
    "EXCLUDED_CHANNELS",
    "resolve_policy",
];

/// `module::item` paths (and `use module::{…}` lists) the chat-policy module alone may use:
/// core's entry points (`access::chat`, `access::exclusions`), the whole `identity` module's
/// `resolve`, and the loader.
const BANNED_PATHS: &[(&str, &[&str])] = &[
    ("access", &["chat", "chat_at", "may_speak", "server_chat_policy", "exclusions", "*"]),
    ("identity", &["resolve", "*"]),
    ("identity_load", &["load", "resolved", "has_exclusions", "excluded_on_chain", "resolve_policy", "*"]),
];

/// Modules that may not be renamed by a `use … as`: `use chorus_core::identity::access as acc;` (or
/// `use …::{self as acc}`) puts the choke point behind a token the scan cannot follow, so naming
/// the module in an alias is itself the violation (D3 merge review 2). `identity_load` is not here:
/// the loader's name is distinctive, and [`loader_violations`] already flags every bare use of
/// it, alias or not.
const UNRENAMEABLE: &[&str] = &["access", "identity"];

/// Cannot be used as a variable/function name, so `identity_load` is a token no other identifier
/// contains. Every occurrence outside `identity_load.rs` must be the start of a `::` path; the one
/// exception is the module declaration in `lib.rs`.
const LOADER: &str = "identity_load";

/// The items named right after `module::` at `at` (one item, or each item of a `{…}` list; `*` for
/// a glob). `at` points just past the `::`.
fn items_after(code: &[char], at: usize) -> Vec<String> {
    let mut i = skip_ws(code, at);
    let ident = |mut k: usize| {
        let s = k;
        while k < code.len() && (is_ident(code[k]) || code[k] == '*') {
            k += 1;
        }
        (code[s..k].iter().collect::<String>(), k)
    };
    if code.get(i) != Some(&'{') {
        return vec![ident(i).0];
    }
    let mut out = Vec::new();
    let mut depth = 0usize;
    // `load as fresh`: the alias after `as` is not an item
    let mut alias_next = false;
    while i < code.len() {
        match code[i] {
            '{' => {
                depth += 1;
                i += 1;
            }
            '}' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    break;
                }
            }
            c if is_ident(c) || c == '*' => {
                let (name, k) = ident(i);
                if alias_next {
                    alias_next = false;
                } else if name == "as" {
                    alias_next = true;
                } else {
                    out.push(name);
                }
                i = k;
            }
            _ => i += 1,
        }
    }
    out
}

/// Skip leading `#[…]` attributes (nested `[…]` counted) and an optional `pub` / `pub(…)`
/// visibility from `i`, returning where the item keyword starts.
fn item_start(code: &[char], mut i: usize) -> usize {
    i = skip_ws(code, i);
    while code.get(i) == Some(&'#') {
        i = skip_ws(code, i + 1);
        if code.get(i) == Some(&'!') {
            i = skip_ws(code, i + 1);
        }
        if code.get(i) != Some(&'[') {
            return i;
        }
        let mut depth = 0usize;
        while i < code.len() {
            match code[i] {
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        i = skip_ws(code, i);
    }
    if starts_with_at(code, i, "pub") && code.get(i + 3).is_none_or(|c| !is_ident(*c)) {
        i = skip_ws(code, i + 3);
        if code.get(i) == Some(&'(') {
            let mut depth = 0usize;
            while i < code.len() {
                match code[i] {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            i += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            i = skip_ws(code, i);
        }
    }
    i
}

/// Is `at` inside a `use` declaration? A module rename only matters there: `identity as &dyn
/// age::Identity` is a cast of a value, and the scan must not read it as an import alias.
///
/// The statement may be wrapped in attributes and a visibility (`#[allow(…)] pub(crate) use …`),
/// may span lines, and may name its module inside a use tree (`use a::{b::{c as d}}`): walking
/// backward crosses a `{` only when `::` precedes it, and crosses a `}` that closes a use-tree
/// group — the group its matching `{` opens, when that `{` follows `::` — so a module alias that
/// comes after a sibling group (`use a::{b::{self, C}, x as y};`) is still read as an import. Only
/// `;` and the `}` or `{` of a non-use-tree group end the statement.
fn in_use_statement(code: &[char], at: usize) -> bool {
    let mut start = 0;
    let mut i = at;
    while i > 0 {
        i -= 1;
        if code[i] == ';' {
            start = i + 1;
            break;
        }
        if code[i] == '}' {
            // the `}` of an earlier sibling group in the same use tree: skip the whole group and
            // keep walking, since the statement's `use` is outside it
            let mut depth = 0usize;
            let mut open = None;
            let mut j = i;
            loop {
                if code[j] == '}' {
                    depth += 1;
                } else if code[j] == '{' {
                    depth -= 1;
                    if depth == 0 {
                        open = Some(j);
                        break;
                    }
                }
                if j == 0 {
                    break;
                }
                j -= 1;
            }
            if let Some(o) = open {
                let mut b = o;
                while b > 0 && code[b - 1].is_whitespace() {
                    b -= 1;
                }
                if b >= 2 && code[b - 1] == ':' && code[b - 2] == ':' {
                    i = o;
                    continue;
                }
            }
            start = i + 1;
            break;
        }
        if code[i] == '{' {
            let mut b = i;
            while b > 0 && code[b - 1].is_whitespace() {
                b -= 1;
            }
            // `use a::{…}` continues the statement; a block brace ends it
            if !(b >= 2 && code[b - 1] == ':' && code[b - 2] == ':') {
                start = i + 1;
                break;
            }
        }
    }
    let start = item_start(code, start);
    starts_with_at(code, start, "use") && code.get(start + 3).is_some_and(|c| c.is_whitespace())
}

/// Is the loader's name at `at` the module declaration (`pub mod identity_load;`) in `lib.rs`? That
/// declaration is the one occurrence the token rule allows.
fn is_module_declaration(code: &[char], at: usize) -> bool {
    let mut end = at;
    while end > 0 && code[end - 1].is_whitespace() {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && is_ident(code[start - 1]) {
        start -= 1;
    }
    let word: String = code[start..end].iter().collect();
    let after = skip_ws(code, at + LOADER.chars().count());
    word == "mod" && code.get(after) == Some(&';')
}

/// Does the `::{…}` group opening at `open` name `self` or `*`? `identity_load::{self as il}` and
/// `identity_load::*` both hand the module to a token the scan cannot follow; a group that only
/// lists items does not.
fn group_names_self_or_star(code: &[char], open: usize) -> bool {
    let mut depth = 0usize;
    let mut i = open;
    while i < code.len() {
        match code[i] {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            '*' => return true,
            c if is_ident(c) => {
                let start = i;
                let mut k = i;
                while k < code.len() && is_ident(code[k]) {
                    k += 1;
                }
                let word: String = code[start..k].iter().collect();
                if word == "self" {
                    return true;
                }
                i = k;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// The loader's name, wherever it appears. The scan cannot follow a token through a macro or a
/// `#[path]` remount, so the rule is the token itself: outside `identity_load.rs`, every occurrence
/// must start a `::` path (the declaration in `lib.rs` is the one exception), and a `::{…}` group
/// under it may not name `self` or `*`. This catches `import!(identity_load)`, `crate::$m` with the
/// name as an argument, and a second copy of the module; none of them look like an alias.
fn loader_violations(
    rel: &str,
    code: &[char],
    in_test: &impl Fn(usize) -> bool,
    line_of: &impl Fn(usize) -> usize,
) -> Vec<String> {
    let mut out = Vec::new();
    for at in keyword_at(code, LOADER).into_iter().filter(|p| !in_test(*p)) {
        if rel == "lib.rs" && is_module_declaration(code, at) {
            continue;
        }
        let after = skip_ws(code, at + LOADER.chars().count());
        if !starts_with_at(code, after, "::") {
            out.push(format!(
                "{rel}:{}: `{LOADER}` is not the start of a `::` path (a rename, a paste, or a copy of the module) outside {ALLOWED}",
                line_of(at)
            ));
            continue;
        }
        if code.get(after + 2) == Some(&'{') && group_names_self_or_star(code, after + 2) {
            out.push(format!(
                "{rel}:{}: `{LOADER}::{{…}}` names `self` or `*` (a renamed or globbed module) outside {ALLOWED}",
                line_of(at)
            ));
        }
    }
    out
}

/// Every place `rel` (a path under `src/`) answers the chat-policy question outside the choke point.
fn scan_source(rel: &str, full: &str) -> Vec<String> {
    if rel == ALLOWED {
        return Vec::new();
    }
    let lexed = lex(full);
    let code = &lexed.code;
    let excluded = test_module_ranges(code);
    let in_test = |pos: usize| excluded.iter().any(|&(s, e)| pos >= s && pos < e);
    let line_of = |pos: usize| lexed.chars[..pos].iter().filter(|c| **c == '\n').count() + 1;
    let mut out = Vec::new();

    for &(s, e) in lexed.strings.iter().filter(|(s, _)| !in_test(*s)) {
        let text: String = lexed.chars[s..e].iter().collect();
        if text.contains("chat_exclude") {
            out.push(format!("{rel}:{}: a string reads the chat_exclude prefs outside {ALLOWED}", line_of(s)));
        }
        // `#[path = "identity_load.rs"] mod il;`: a second, unscanned copy of the module
        if text.contains(LOADER) {
            out.push(format!("{rel}:{}: a string names `{LOADER}` outside {ALLOWED}", line_of(s)));
        }
    }
    out.extend(loader_violations(rel, code, &in_test, &line_of));
    for name in BANNED_IDENTS {
        for at in keyword_at(code, name).into_iter().filter(|p| !in_test(*p)) {
            out.push(format!("{rel}:{}: `{name}` outside {ALLOWED}", line_of(at)));
        }
    }
    for (module, items) in BANNED_PATHS {
        for at in keyword_at(code, module).into_iter().filter(|p| !in_test(*p)) {
            let sep = skip_ws(code, at + module.chars().count());
            // `use …::access as acc;` / `use …::identity_load as il;`: an alias renames the choke
            // point into a token the scan cannot follow, so the alias alone is the violation
            if UNRENAMEABLE.contains(module)
                && in_use_statement(code, at)
                && starts_with_at(code, sep, "as")
                && code.get(sep + 2).is_none_or(|c| !is_ident(*c))
            {
                out.push(format!("{rel}:{}: `{module} as …` (a renamed module) outside {ALLOWED}", line_of(at)));
                continue;
            }
            if !starts_with_at(code, sep, "::") {
                continue;
            }
            for item in items_after(code, sep + 2) {
                if items.contains(&item.as_str()) {
                    out.push(format!("{rel}:{}: `{module}::{item}` outside {ALLOWED}", line_of(at)));
                } else if item == "self" && UNRENAMEABLE.contains(module) {
                    // `use …::access::{self as acc};` imports the module under another name
                    out.push(format!(
                        "{rel}:{}: `{module}::{{self …}}` (a renamed module) outside {ALLOWED}",
                        line_of(at)
                    ));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

#[test]
fn chat_policy_is_answered_only_by_identity_load() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    files.sort();
    let mut found = false;
    let mut violations = Vec::new();
    for path in files {
        let rel = path.strip_prefix(&src_dir).unwrap().to_string_lossy().replace('\\', "/");
        found |= rel == ALLOWED;
        violations.extend(scan_source(&rel, &std::fs::read_to_string(&path).expect("read src file")));
    }
    assert!(found, "crates/chorus-server/src/{ALLOWED} must exist as the one chat-policy module");
    assert!(
        violations.is_empty(),
        "the chat-policy question is answered outside identity_load (D-443):\n{}",
        violations.join("\n")
    );
}

/// Round nine's `perms::private_chat` shortcut (D3 r9, `4f8e2b95:crates/chorus-server/src/perms.rs`):
/// shared chats answered from the write path's own exclusion check. Fixture text, not code.
const PLANTED_R9_PERMS: &str = r##"
    let Some(channel) = chat_target(conn, o)? else { return Ok(None) };
    let dm = kind == Some("dm");
    if !dm && !crate::identity_load::has_exclusions(conn, author)? {
        // D-155/D-264: an available shared chat without exclusions has no speaker rule.
        let available = crate::identity_load::shared_write_target_available(conn, author, space, &channel)?;
        return Ok((!available).then(|| GONE.to_string()));
    }
    let policy = crate::identity_load::chat_policy(conn, author, crate::now_ms(), &channel)?;
"##;

#[test]
fn guard_catches_round_nines_perms_shortcut() {
    let found = scan_source("perms.rs", PLANTED_R9_PERMS);
    assert!(found.iter().any(|v| v.contains("`has_exclusions`")), "{found:?}");
    assert!(found.iter().any(|v| v.contains("`identity_load::has_exclusions`")), "{found:?}");
    // the same text inside the choke point is the rule itself
    assert!(scan_source(ALLOWED, PLANTED_R9_PERMS).is_empty());
}

#[test]
fn guard_catches_core_calls_loads_aliases_and_exclusion_reads() {
    let cases: &[(&str, &str)] = &[
        ("core policy by path", "fn f() { let p = access::server_chat_policy(&c, v, &chats, ch); }"),
        ("core chat by path", "fn f() { let a = chorus_core::identity::access::chat(&c, v, &chats, ch); }"),
        ("core chat by use list", "use chorus_core::identity::access::{Kept, chat};\nfn f() { chat(); }"),
        ("core chat by alias", "use chorus_core::identity::access::{chat as answer};\nfn f() { answer(); }"),
        ("core glob import", "use chorus_core::identity::access::*;\n"),
        ("may_speak", "fn f() { if speakers.may_speak(m) {} }"),
        ("loader by path", "fn f() { let l = crate::identity_load::load(conn, a, at)?; }"),
        ("loader by alias", "use crate::identity_load::{chat_policy, load as fresh};\n"),
        ("reference resolve", "fn f() { identity_load::resolved(conn, a, at, ch)?; }"),
        ("core exclusions by path", "fn f() { let e = chorus_core::identity::access::exclusions(&c, m); }"),
        ("core resolve by path", "fn f() { let u = chorus_core::identity::resolve(&c, &m); }"),
        ("module alias by use", "use chorus_core::identity::access as acc;\nfn f() { acc::chat(); }"),
        ("loader alias by use", "use crate::identity_load as il;\nfn f() { il::load(conn, a, 0); }"),
        ("module alias in a use list", "use chorus_core::identity::access::{self as acc};\n"),
        ("module alias in braced use", "use chorus_core::identity::{access as acc};\nfn f() { acc::chat(); }"),
        ("loader alias in braced use", "use crate::{identity_load as il};\nfn f() { il::load(conn, a, 0); }"),
        ("identity alias in braced use", "use chorus_core::{identity as id};\nfn f() { id::resolve(&c, &m); }"),
        (
            "loader alias after a nested group",
            "use crate::{db::{self, Conn}, identity_load as il};\nfn f() { il::load(conn, a, 0); }",
        ),
        (
            "module alias after a nested group",
            "use chorus_core::{model::{Op}, identity::access as acc};\nfn f() { acc::chat(); }",
        ),
        (
            "identity alias after a nested group",
            "use chorus_core::{model::{Op}, identity as id};\nfn f() { id::resolve(&c, &m); }",
        ),
        (
            "loader alias after a deeply nested group",
            "use a::{b::{c::{d}}, identity_load as il};\nfn f() { il::load(conn, a, 0); }",
        ),
        ("pub(crate) module alias", "pub(crate) use crate::identity_load as il;\n"),
        ("attributed module alias", "#[allow(unused_imports)] use crate::identity_load as il;\n"),
        ("multiline module alias", "use\n    crate::identity_load as il;\n"),
        (
            "exclusion prefs in SQL",
            "const Q: &str = \"SELECT 1 FROM pref WHERE account_id=?1 AND key LIKE 'chat_exclude:%'\";",
        ),
        // --- the loader's own name, wherever it appears (round 4) ---
        (
            "macro pastes the loader name into a use",
            "macro_rules! import { ($m:ident) => { use crate::$m as il; }; }\nimport!(identity_load);\nfn f() { il::load(conn, a, 0); }",
        ),
        (
            "macro pastes the loader name into a call",
            "macro_rules! via { ($m:ident) => { crate::$m::load(conn, a, 0) }; }\nfn f() { via!(identity_load); }",
        ),
        ("the loader name pasted by stringify", "const NAME: &str = stringify!(identity_load);"),
        (
            "#[path] mounts a second copy of the module",
            "#[allow(dead_code)] #[path = \"identity_load.rs\"] mod il;\nfn f() { il::load(conn, a, 0); }",
        ),
        ("a raw string names the loader", "const S: &str = r\"identity_load\";"),
        ("a byte string names the loader", "const S: &[u8] = b\"identity_load\";"),
        ("the loader module itself re-exported", "use crate::identity_load;\n"),
        ("loader alias via a self group", "use crate::identity_load::{self as il};\nfn f() { il::load(conn, a, 0); }"),
        ("loader glob", "use crate::identity_load::*;\n"),
    ];
    for (what, text) in cases {
        assert!(!scan_source("activity.rs", text).is_empty(), "{what} must be caught: {text}");
    }
}

/// The lexer must consume all of an escaped char literal `'\''`. Left one quote short, the closing
/// quote it never blanked pairs with the next literal's opening quote, an unblanked `{` from
/// `['\'','{']` throws off the brace count of an enclosing `#[cfg(test)] mod`, and the guard stops
/// scanning right before the violation it must catch (D3 merge review 2/3).
#[test]
fn the_scan_reads_past_a_test_module_holding_an_escaped_quote() {
    let text = r#"
#[cfg(test)]
mod tests {
    fn punctuation() -> [char; 2] { ['\'','{'] }
    fn also() -> bool { matches!('\'', '{') }
}
fn real() { let p = access::server_chat_policy(&c, v, &chats, ch); }
"#;
    let found = scan_source("activity.rs", text);
    assert!(found.iter().any(|v| v.contains("`access::server_chat_policy`")), "{found:?}");
}

#[test]
fn guard_allows_the_choke_point_callers_comments_and_tests() {
    let fine = r#"
use chorus_core::identity::access::{ChatPolicy, Kept};
pub use chorus_core::identity::access::Speakers;
// a comment may name server_chat_policy, may_speak and 'chat_exclude:' freely
fn f() {
    let a = crate::identity_load::chat_policy(conn, account, now, channel)?;
    let b = crate::identity_load::chat_policy_after(conn, account, now, channel, &walk)?;
    let n = crate::identity_load::loads_on_this_thread();
}
#[cfg(test)]
mod tests {
    fn t() { let _ = crate::identity_load::load(conn, "a", 0); let _ = "chat_exclude:x"; }
}
/// A cast of a value named `identity` is not an import alias.
fn cast(p: &dyn core::any::Any) {
    let _ = identity as &dyn age::Identity;
}
"#;
    assert_eq!(scan_source("perms.rs", fine), Vec::<String>::new());
}
