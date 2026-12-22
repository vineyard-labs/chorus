//! D-443 choke-point guard for "may this account read / speak in this chat" (D3 r10 review finding 2).
//!
//! `chorus_server::access::identity::chat_policy` / `chat_policy_after` are THE answer for writes, fan-out and delivery:
//! they hold the shared-space shortcut and the full resolve behind it. No other file under
//! `crates/chorus-server/src/` may answer the question its own way.
//!
//! Outside `access/identity.rs` (the whole allow-list; the module was `identity_load.rs` until
//! ACCESS-1b) the source scan finds none of:
//!
//! - **banned identifiers** that only the policy module may name: `server_chat_policy`, `may_speak`,
//!   `chat_at`, `has_exclusions`, `HAS_EXCLUSIONS`, `excluded_on_chain`, `exclusion_on_chain`,
//!   `EXCLUDED_CHANNELS`, `resolve_policy`;
//! - **banned paths and use-tree items**: `access::{chat, chat_at, may_speak, server_chat_policy,
//!   exclusions, self, *}`, `identity::{resolve, load, resolved, has_exclusions, exclusion_on_chain, resolve_policy, self, *}`
//!   (core's `identity` and the server's `access::identity`), `identity_load::{load, resolved,
//!   has_exclusions, excluded_on_chain, resolve_policy, *}`. Items are read by name, so a raw
//!   identifier is the item it spells (`access::{r#chat}` is `access::chat`), and a group with no path
//!   of its own is the same list as the one around it;
//! - **a renamed module**: inside any `use` statement, `access`/`identity` followed by `as`, or a
//!   `{self as …}` group under it (however much whitespace or how many lines sit between the `::` and
//!   the `{`, and through redundant braces: `access::{{self as acc}}` is the same list). Every `use`
//!   is read forward to its terminating `;`, so the shape of the tree (a bare group `use {…}`,
//!   doubled braces, nesting, an attribute carrying a `;`) does not matter. The statement is the
//!   range; `identity as &dyn age::Identity` is not in one, and neither is a precise-capture bound
//!   (`impl Sized + use<'a>`), which is not a statement;
//! - **the loader's old name**: every occurrence of the token `identity_load` that does not start a `::`
//!   path (a `pub mod identity_load;` in `lib.rs` would be the exception; ACCESS-1b removed it), and any `::{…}` group under it
//!   naming `self` or `*`. This is what catches a macro pasting the name (`import!(identity_load)`)
//!   and a `#[path = "identity_load.rs"]` remount, neither of which looks like an alias;
//! - **a macro paste**: inside a `macro_rules!` body, `$x` glued to `::` where the path names
//!   `identity`, `access` or `identity_load` anywhere, or where the segment right before `::$x` is
//!   `crate`/`chorus_core` (`crate::$m::load`, `super::identity_load::$f`, `identity::$m::resolve`), or
//!   where the path after `$x::` continues into `identity`/`access`. An ordinary macro (`$m::default()`,
//!   `crate::db::$f(..)`) is not flagged;
//! - **a string literal** naming `chat_exclude` (reading the exclusion prefs) or `identity_load`.
//!
//! Comments and inline `#[cfg(test)] mod` blocks are not scanned (a unit test may name anything);
//! any other `#[cfg(test)]` item is. A planted copy of round nine's `perms.rs` shortcut, which
//! answered shared chats from its own exclusion check, must go red.
//!
//! ## Stated limits
//!
//! This catches an agent or a person answering the question in the obvious places by accident. It is
//! not a defence against code written to evade it, and it does not see:
//!
//! - proc macros and what they expand to, `include!` of generated code, build scripts, or anything
//!   outside `crates/chorus-server/src/` (a client or core copy is guarded by its own tests);
//! - a token assembled at run time or by `concat!`, `stringify!` over a split word, or a path parsed
//!   from a string that never holds the whole name in one literal;
//! - a macro that passes a whole path metavariable (`$p:path`) and calls it: only a call site that
//!   spells the banned path is seen;
//! - a macro whose metavariable carries only the module (`$m::chat(..)` called as `call!(access)`) or a
//!   token-tree prefix (`$($p)*::chat`): the path after the paste names the item, not the module, and
//!   nothing is glued before it. Only the loader is caught that way, by its token rule.

use crate::common;

use std::path::Path;

use chorus_server::access::chain as ancestry;
use common::identity::World;
use common::source_scan::{collect_rs_files, is_ident, keyword_at, lex, skip_ws, starts_with_at, test_module_ranges};
use serde_json::json;

/// The one module allowed to answer the chat-policy question.
const ALLOWED: &str = "access/identity.rs";

/// Identifiers that only the chat-policy module may name.
const BANNED_IDENTS: &[&str] = &[
    "server_chat_policy",
    "may_speak",
    "chat_at",
    "has_exclusions",
    "HAS_EXCLUSIONS",
    "excluded_on_chain",
    "exclusion_on_chain",
    "EXCLUDED_CHANNELS",
    "resolve_policy",
];

/// `module::item` paths (and `use module::{…}` lists) the chat-policy module alone may use:
/// core's entry points (`access::chat`, `access::exclusions`), the whole `identity` module's
/// `resolve`, and the loader.
const BANNED_PATHS: &[(&str, &[&str])] = &[
    ("access", &["chat", "chat_at", "may_speak", "server_chat_policy", "exclusions", "self", "*"]),
    // core's `identity::resolve`, and (slice 1b) the server's `access::identity` loader and reference path
    (
        "identity",
        &["resolve", "load", "resolved", "has_exclusions", "exclusion_on_chain", "resolve_policy", "self", "*"],
    ),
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
    let i = skip_ws(code, at);
    if code.get(i) != Some(&'{') {
        if code.get(i) == Some(&'*') {
            return vec!["*".to_string()];
        }
        return vec![ident_at(code, i).0];
    }
    let mut out = Vec::new();
    items_in_group(code, i, &mut out);
    out
}

/// The items of the `{…}` group at `open` that belong to the module before it. A group behind a
/// path (`model::{…}`) lists that module's items, not this one's, and is skipped; a group with no
/// path of its own (`access::{{chat}}`) is the same list, so its items are collected (Astra R6-12).
/// A raw identifier is the item it names (`r#chat` is `chat`).
fn items_in_group(code: &[char], open: usize, out: &mut Vec<String>) {
    let end = skip_group(code, open);
    let mut i = open + 1;
    let mut prefixed = false;
    let mut alias_next = false;
    while i < end {
        match code[i] {
            ',' => {
                prefixed = false;
                alias_next = false;
                i += 1;
            }
            '{' => {
                if !prefixed {
                    items_in_group(code, i, out);
                }
                i = skip_group(code, i) + 1;
            }
            '*' => {
                if !prefixed && !alias_next {
                    out.push("*".to_string());
                }
                i += 1;
            }
            c if is_ident(c) => {
                let (name, k) = ident_at(code, i);
                if !prefixed && !alias_next && name != "as" {
                    out.push(name.clone());
                }
                if name == "as" {
                    alias_next = true;
                }
                let mut j = skip_ws(code, k);
                if starts_with_at(code, j, "::") {
                    prefixed = true;
                    j = skip_ws(code, j + 2);
                    i = j;
                } else {
                    i = k;
                }
            }
            _ => i += 1,
        }
    }
}

/// The `(start, end)` char range of every `use` declaration: from the `use` keyword through its
/// terminating `;` at bracket depth 0. Strings and comments are already blanked by the lexer, so a
/// brace or `;` inside a literal cannot open or end a span, and an attribute holding `;`
/// (`#[doc = concat!(stringify!(;))] use …`) is simply behind the start. A `use` right before `<` is
/// a precise-capture bound (`impl Sized + use<'a>`, edition 2024), not a statement, and opens nothing.
fn use_statement_ranges(code: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for at in keyword_at(code, "use") {
        if code.get(skip_ws(code, at + 3)) == Some(&'<') {
            continue;
        }
        let mut i = at + 3;
        let mut depth = 0usize;
        let mut end = code.len();
        while i < code.len() {
            match code[i] {
                '{' | '(' | '[' => depth += 1,
                '}' | ')' | ']' => depth = depth.saturating_sub(1),
                ';' if depth == 0 => {
                    end = i + 1;
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        out.push((at, end));
    }
    out
}

/// The identifier starting at `at`, with a raw prefix read as the name itself (`r#chat` is `chat`,
/// Astra R6-12). Returns the name and the index just past it.
fn ident_at(code: &[char], at: usize) -> (String, usize) {
    let mut start = at;
    if code.get(start) == Some(&'r') && code.get(start + 1) == Some(&'#') {
        start += 2;
    }
    let mut k = start;
    while k < code.len() && is_ident(code[k]) {
        k += 1;
    }
    (code[start..k].iter().collect(), k)
}

/// The index of the `}` that closes the `{` at `open` (or the end of the input).
fn skip_group(code: &[char], open: usize) -> usize {
    let mut depth = 0usize;
    let mut i = open;
    while i < code.len() {
        match code[i] {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    code.len()
}

/// Does the `::{…}` group opening at `open` alias its own `self` (`access::{self as acc}`)?
///
/// A nested group with no path of its own means exactly the items of the group around it, so
/// `access::{{self as acc}}` aliases `access` too; a nested group behind a path (`b::{self as c}`)
/// aliases `b`, not the module the group belongs to, and is skipped (Astra R6-12).
fn self_item_is_aliased(code: &[char], open: usize) -> bool {
    let end = skip_group(code, open);
    let mut i = open + 1;
    let mut prefixed = false;
    while i < end {
        match code[i] {
            ',' => {
                prefixed = false;
                i += 1;
            }
            '{' => {
                if !prefixed && self_item_is_aliased(code, i) {
                    return true;
                }
                i = skip_group(code, i) + 1;
            }
            c if is_ident(c) => {
                let (word, k) = ident_at(code, i);
                if word == "self" && !prefixed {
                    let after = skip_ws(code, k);
                    if starts_with_at(code, after, "as") && code.get(after + 2).is_none_or(|c| !is_ident(*c)) {
                        return true;
                    }
                }
                let mut j = skip_ws(code, k);
                if starts_with_at(code, j, "::") {
                    prefixed = true;
                    j = skip_ws(code, j + 2);
                    i = j;
                } else {
                    i = k;
                }
            }
            _ => i += 1,
        }
    }
    false
}

/// One pass over every `use` statement, read forward. Any `as` straight after `access` or `identity`
/// renames the module; so does a `{self as …}` group directly under it. Reading forward from the
/// `use` keyword means the statement's shape never matters — the prefix may be optional (`use {…}`),
/// groups may double (`use a::{{…}}`) or nest, and an attribute before the statement is behind the
/// start. A module rename only matters in a `use`: `identity as &dyn age::Identity` is a cast of a
/// value, and a `use` range never reaches it.
fn renamed_module_violations(
    rel: &str,
    code: &[char],
    in_test: &impl Fn(usize) -> bool,
    line_of: &impl Fn(usize) -> usize,
) -> Vec<String> {
    let ranges = use_statement_ranges(code);
    let in_use = |pos: usize| ranges.iter().any(|&(s, e)| pos >= s && pos < e);
    let mut out = Vec::new();
    for module in UNRENAMEABLE {
        let len = module.chars().count();
        for at in keyword_at(code, module).into_iter().filter(|p| !in_test(*p) && in_use(*p)) {
            let sep = skip_ws(code, at + len);
            let aliased = starts_with_at(code, sep, "as") && code.get(sep + 2).is_none_or(|c| !is_ident(*c))
                || starts_with_at(code, sep, "::")
                    && code.get(skip_ws(code, sep + 2)) == Some(&'{')
                    && self_item_is_aliased(code, skip_ws(code, sep + 2));
            if aliased {
                out.push(format!("{rel}:{}: `{module}` is renamed by a `use` outside {ALLOWED}", line_of(at)));
            }
        }
    }
    out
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
        // ordinary whitespace or a newline between `::` and the group is still a group (Astra R6-12)
        let group = skip_ws(code, after + 2);
        if code.get(group) == Some(&'{') && group_names_self_or_star(code, group) {
            out.push(format!(
                "{rel}:{}: `{LOADER}::{{…}}` names `self` or `*` (a renamed or globbed module) outside {ALLOWED}",
                line_of(at)
            ));
        }
    }
    out
}

/// The `(start, end)` of every `macro_rules!` body, inside its `{}`, `()` or `[]` delimiters.
fn macro_bodies(code: &[char]) -> Vec<(usize, usize)> {
    let name_len = "macro_rules".chars().count();
    let mut out = Vec::new();
    for at in keyword_at(code, "macro_rules") {
        let mut i = skip_ws(code, at + name_len);
        if code.get(i) != Some(&'!') {
            continue;
        }
        i = skip_ws(code, i + 1);
        while i < code.len() && is_ident(code[i]) {
            i += 1;
        }
        i = skip_ws(code, i);
        let Some(&open) = code.get(i) else { continue };
        let close = match open {
            '{' => '}',
            '(' => ')',
            '[' => ']',
            _ => continue,
        };
        let body_start = i + 1;
        let mut depth = 0usize;
        while i < code.len() {
            if code[i] == open {
                depth += 1;
            } else if code[i] == close {
                depth -= 1;
                if depth == 0 {
                    out.push((body_start, i));
                    break;
                }
            }
            i += 1;
        }
    }
    out
}

/// The path identifiers ending just before the `::` whose first colon is at `at`, walking back over
/// whitespace and `::` (`a::b::` gives `["b", "a"]`).
fn idents_before(code: &[char], floor: usize, mut at: usize) -> Vec<String> {
    let mut out = Vec::new();
    loop {
        let mut end = at;
        while end > floor && code[end - 1].is_whitespace() {
            end -= 1;
        }
        let mut start = end;
        while start > floor && is_ident(code[start - 1]) {
            start -= 1;
        }
        if start == end {
            break;
        }
        out.push(code[start..end].iter().collect());
        at = start;
        let mut k = at;
        while k > floor && code[k - 1].is_whitespace() {
            k -= 1;
        }
        if k >= floor + 2 && code[k - 1] == ':' && code[k - 2] == ':' {
            at = k - 2;
        } else {
            break;
        }
    }
    out
}

/// The path identifiers starting just past the `::` at `at` (`::a::b` gives `["a", "b"]`).
fn idents_after(code: &[char], ceil: usize, mut at: usize) -> Vec<String> {
    let mut out = Vec::new();
    loop {
        let start = skip_ws(code, at);
        let mut end = start;
        while end < ceil && is_ident(code[end]) {
            end += 1;
        }
        if start == end {
            break;
        }
        out.push(code[start..end].iter().collect());
        let mut k = end;
        while k < ceil && code[k].is_whitespace() {
            k += 1;
        }
        if k + 1 < ceil && code[k] == ':' && code[k + 1] == ':' {
            at = k + 2;
        } else {
            break;
        }
    }
    out
}

/// Inside a `macro_rules!` body a metavariable can carry the module's name from the call site, so
/// the macro itself names no banned identifier and the call site only passes `identity_load` or
/// `access` (the loader's own name is caught by [`loader_violations`]; `access` is an ordinary word
/// and has to be judged by position). Two shapes are flagged:
/// - `::$x` whose path names `identity`, `access` or `identity_load` anywhere, or whose segment right
///   before the `::$x` is `crate`/`chorus_core` — `crate::$m::load(..)`, `super::identity_load::$f(..)`
///   and `identity::$m::resolve(..)` become a call to the choke point, while `crate::db::$f(..)` can
///   only resolve inside `db`;
/// - `$x::` whose path continues into `identity` or `access`.
///
/// That is deliberately the whole rule: an ordinary macro (`$m::default()`) stays green, and this
/// is a guard against an accident, not a defence against code written to evade it.
fn macro_violations(
    rel: &str,
    code: &[char],
    in_test: &impl Fn(usize) -> bool,
    line_of: &impl Fn(usize) -> usize,
) -> Vec<String> {
    /// A paste right after one of these reaches a whole crate (`crate::$m::load`).
    const DIRECT: &[&str] = &["crate", "chorus_core"];
    /// A paste anywhere in the path names the module itself, so it can reach its items.
    const ANYWHERE: &[&str] = &["identity", "access", "identity_load"];
    const TAIL: &[&str] = &["identity", "access"];
    let mut out = Vec::new();
    for (start, end) in macro_bodies(code) {
        if in_test(start) {
            continue;
        }
        let mut i = start;
        while i < end {
            if code[i] != '$' || !code.get(i + 1).is_some_and(|c| is_ident(*c)) {
                i += 1;
                continue;
            }
            let mut var_end = i + 1;
            while var_end < end && is_ident(code[var_end]) {
                var_end += 1;
            }
            let mut b = i;
            while b > start && code[b - 1].is_whitespace() {
                b -= 1;
            }
            if b >= start + 2 && code[b - 1] == ':' && code[b - 2] == ':' {
                let names = idents_before(code, start, b - 2);
                let direct = names.first().is_some_and(|n| DIRECT.contains(&n.as_str()));
                let anywhere = names.iter().any(|n| ANYWHERE.contains(&n.as_str()));
                if direct || anywhere {
                    out.push(format!(
                        "{rel}:{}: a macro pastes `$…` after `::` in a path to the chat policy outside {ALLOWED}",
                        line_of(i)
                    ));
                }
            }
            let mut f = var_end;
            while f < end && code[f].is_whitespace() {
                f += 1;
            }
            if f + 1 < end && code[f] == ':' && code[f + 1] == ':' {
                let names = idents_after(code, end, f + 2);
                if names.iter().any(|n| TAIL.contains(&n.as_str())) {
                    out.push(format!(
                        "{rel}:{}: a macro pastes `$…::` into a path naming `identity`/`access` outside {ALLOWED}",
                        line_of(i)
                    ));
                }
            }
            i = var_end;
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
    out.extend(renamed_module_violations(rel, code, &in_test, &line_of));
    out.extend(macro_violations(rel, code, &in_test, &line_of));
    for name in BANNED_IDENTS {
        for at in keyword_at(code, name).into_iter().filter(|p| !in_test(*p)) {
            out.push(format!("{rel}:{}: `{name}` outside {ALLOWED}", line_of(at)));
        }
    }
    for (module, items) in BANNED_PATHS {
        for at in keyword_at(code, module).into_iter().filter(|p| !in_test(*p)) {
            let sep = skip_ws(code, at + module.chars().count());
            if !starts_with_at(code, sep, "::") {
                continue;
            }
            for item in items_after(code, sep + 2) {
                if items.contains(&item.as_str()) {
                    out.push(format!("{rel}:{}: `{module}::{item}` outside {ALLOWED}", line_of(at)));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Review r4 medium: the fan-out shortcut (`policy_walked`) and search (`ChatReader::visible`)
/// ask one question — does this account have an exclusion on this chain — through one function, so
/// which ancestors count cannot drift between the two callers. A root exclusion closes a nested
/// thread and hides it from search; an exclusion on a channel off the chain does neither.
#[test]
fn one_exclusion_answer_serves_the_fanout_and_search() {
    use chorus_core::identity::access::Kept;
    use chorus_server::access::identity::{ChatReader, policy_walked};

    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let space = w.space(&a, "shared", "Club");
    let root = w.channel(&a, &space, "text", "open", json!({}));
    let off_chain = w.channel(&a, &space, "text", "elsewhere", json!({}));
    let parent = w.say(&a, &space, &root, &[&kai], "parent");
    let t1 = w.channel(&a, &space, "thread", "t1", json!({"parent_message_id": parent}));
    let middle = w.say(&a, &space, &t1, &[&kai], "middle");
    let t2 = w.channel(&a, &space, "thread", "t2", json!({"parent_message_id": middle}));
    // Kai is here, so an exclusion on a chat's chain hides that chat from its front
    w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]));
    let now = w.at();
    let policy_kept =
        |w: &World, ch: &str| policy_walked(&w.c, &a, ch, &ancestry::walk(&w.c, ch).unwrap(), now).unwrap().kept;
    let visible = |w: &World, ch: &str| {
        let walk = ancestry::walk(&w.c, ch).unwrap();
        ChatReader::new(&a, now).visible(&w.c, ch, &space, walk.hops()).unwrap()
    };

    // control: no exclusion anywhere
    assert_eq!(policy_kept(&w, &t2), Kept::Open);
    assert_eq!(visible(&w, &t2), None, "no exclusion on the chain: search asks stage 4 nothing");

    // off-chain control: an exclusion on another channel changes neither answer
    w.pref(&a, &format!("chat_exclude:{off_chain}"), json!([kai.clone()]));
    assert_eq!(policy_kept(&w, &t2), Kept::Open, "an off-chain exclusion leaves the thread open");
    // any `chat_exclude:` ends the legacy fast path (R2a2): stage 4 answers, and keeps it shown
    assert_eq!(visible(&w, &t2), Some(true), "and search still shows it");

    // the same nested thread, now with an exclusion on its root: both callers see it
    w.pref(&a, &format!("chat_exclude:{root}"), json!([kai]));
    for ch in [&root, &t1, &t2] {
        assert_eq!(policy_kept(&w, ch), Kept::Closed, "the root exclusion closes {ch} for fan-out");
        assert_eq!(visible(&w, ch), Some(false), "and hides {ch} from search");
    }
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
        "the chat-policy question is answered outside access::identity (D-443):\n{}",
        violations.join("\n")
    );
}

/// Round nine's `perms::private_chat` shortcut (D3 r9, `4f8e2b95:crates/chorus-server/src/perms.rs`):
/// shared chats answered from the write path's own exclusion check. Fixture text, not code.
const PLANTED_R9_PERMS: &str = r##"
    let Some(channel) = chat_target(conn, o)? else { return Ok(None) };
    let dm = kind == Some("dm");
    if !dm && !crate::access::identity::has_exclusions(conn, author)? {
        // D-155/D-264: an available shared chat without exclusions has no speaker rule.
        let available = crate::access::identity::shared_write_target_available(conn, author, space, &channel)?;
        return Ok((!available).then(|| GONE.to_string()));
    }
    let policy = crate::access::identity::policy(conn, author, &channel, crate::now_ms())?;
"##;

#[test]
fn guard_catches_round_nines_perms_shortcut() {
    let found = scan_source("perms.rs", PLANTED_R9_PERMS);
    assert!(found.iter().any(|v| v.contains("`has_exclusions`")), "{found:?}");
    assert!(found.iter().any(|v| v.contains("`identity::has_exclusions`")), "{found:?}");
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
        ("loader by path", "fn f() { let l = crate::access::identity::load(conn, a, at)?; }"),
        ("loader by alias", "use crate::access::identity::{chat_policy, load as fresh};\n"),
        ("reference resolve", "fn f() { chorus_server::access::identity::resolved(conn, a, at, ch)?; }"),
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
        (
            "a raw C string cannot blank the code after it",
            "const _: &core::ffi::CStr = cr\"\\\";\nfn f() { let p = access::server_chat_policy(&c, v, &chats, ch); }\nconst _: &str = \"\";",
        ),
        (
            "a raw C string with a hash cannot blank the code after it",
            "const _: &core::ffi::CStr = cr#\"\\\"#;\nfn f() { let p = access::server_chat_policy(&c, v, &chats, ch); }\nconst _: &str = \"\";",
        ),
        ("the loader module itself re-exported", "use crate::identity_load;\n"),
        ("loader alias via a self group", "use crate::identity_load::{self as il};\nfn f() { il::load(conn, a, 0); }"),
        ("loader glob", "use crate::identity_load::*;\n"),
        // --- `use` read forward: groups with no `::` before their `{`, and attributes holding `;` ---
        ("bare group module alias", "use {chorus_core::identity::access as acc};\nfn f() { acc::chat(); }"),
        ("bare group identity alias", "use {chorus_core::identity as id};\nfn f() { id::resolve(&c, &m); }"),
        ("bare group loader alias", "use {crate::identity_load as il};\nfn f() { il::load(conn, a, 0); }"),
        ("doubled braced loader alias", "use crate::{{identity_load as il}};\nfn f() { il::load(conn, a, 0); }"),
        ("doubled braced identity alias", "use chorus_core::{{identity as id}};\nfn f() { id::resolve(&c, &m); }"),
        (
            "doubled braced group before the alias",
            "use crate::{{db::Conn}, identity_load as il};\nfn f() { il::load(conn, a, 0); }",
        ),
        (
            "doubled braced access alias",
            "use chorus_core::{{model::Op}, identity::access as acc};\nfn f() { acc::chat(); }",
        ),
        ("identity alias in a bare doubled group", "use {{crate::identity as id}};\nfn f() { id::resolve(&c, &m); }"),
        ("nested group under identity", "use crate::{identity::{access as acc}};\nfn f() { acc::chat(); }"),
        (
            "attribute holding a semicolon",
            "#[doc = concat!(stringify!(;))] use chorus_core::identity::access as acc;\nfn f() { acc::chat(); }",
        ),
        (
            "attribute holding a block",
            "#[doc = concat!(stringify!({}))] use crate::identity::access as acc;\nfn f() { acc::chat(); }",
        ),
        (
            "attribute holding a semicolon before a loader alias",
            "#[doc = concat!(stringify!(;))] use crate::identity_load as il;\nfn f() { il::load(conn, a, 0); }",
        ),
        (
            "self group after a bare group",
            "use {chorus_core::identity::{self as id}};\nfn f() { id::resolve(&c, &m); }",
        ),
        // --- a macro that pastes the module name into a path (round 4) ---
        (
            "macro pastes access into a use",
            "macro_rules! import { ($m:ident) => { use chorus_core::identity::$m as acc; }; }\nimport!(access);\nfn f() { acc::chat(); }",
        ),
        (
            "macro pastes a crate path",
            "macro_rules! via { ($m:ident) => { crate::$m::chat(conn, a, 0) }; }\nfn f() { via!(access); }",
        ),
        (
            "macro pastes a core crate path",
            "macro_rules! via { ($m:ident) => { chorus_core::$m::resolve(&c, &m) }; }\nfn f() { via!(identity); }",
        ),
        ("macro pastes after identity", "macro_rules! m { ($m:ident) => { identity::$m::resolve(&c, &m) }; }\n"),
        ("macro pastes after access", "macro_rules! m { ($m:ident) => { access::$m::chat(&c, v, &chats, ch) }; }\n"),
        (
            "macro pastes a core path inside a nested macro",
            "macro_rules! outer { () => { macro_rules! inner { ($m:ident) => { chorus_core::$m::exclusions(&c, m) }; } } }",
        ),
        (
            "macro pastes the loader after super",
            "macro_rules! via { ($f:ident) => { super::identity_load::$f(conn, a, 0) }; }\nfn f() { via!(load); }",
        ),
        (
            "macro pastes the loader after self",
            "macro_rules! via { ($f:ident) => { self::identity_load::$f(conn, a, 0) }; }\nfn f() { via!(load); }",
        ),
        // --- ordinary import shapes that hid the same alias (round 6, Astra #12) ---
        (
            "loader self group with spaces",
            "use crate::identity_load :: { self as il };\nfn f() { il::load(conn, a, 0); }",
        ),
        (
            "loader self group on the next line",
            "use crate::identity_load::\n    { self as il };\nfn f() { il::load(conn, a, 0); }",
        ),
        (
            "access self alias in redundant braces",
            "use chorus_core::identity::access::{{self as acc}};\nfn f() { acc::chat(); }",
        ),
        (
            "access self alias in two redundant groups",
            "use chorus_core::identity::access::{{{ self as acc }}};\nfn f() { acc::chat(); }",
        ),
        (
            "identity self alias in redundant braces",
            "use chorus_core::identity::{{self as id}};\nfn f() { id::resolve(&c, &m); }",
        ),
        ("nested access self alias", "use chorus_core::identity::{access::{{self as acc}}};\nfn f() { acc::chat(); }"),
        ("raw identifier on a banned item", "use chorus_core::identity::access::{r#chat};\nfn f() { chat(); }"),
        ("raw identifier on a banned path item", "use chorus_core::identity::r#resolve;\n"),
        ("identity imported as its own self", "use chorus_core::identity::{self};\n"),
        ("access imported as its own self", "use chorus_core::identity::{access::{self}};\n"),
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
/// A nested module's own `self` alias is that module's, not the choke point's (Astra R6-12).
use chorus_core::identity::{model::{self as m}};
use chorus_core::{db::{self as store, Conn}};
// a comment may name server_chat_policy, may_speak and 'chat_exclude:' freely
fn f() {
    let a = crate::access::identity::policy(conn, account, channel, now)?;
    let b = crate::access::identity::policy_walked(conn, account, channel, &walk, now)?;
    let n = crate::access::identity::loads_on_this_thread();
}
#[cfg(test)]
mod tests {
    fn t() { let _ = crate::access::identity::load(conn, "a", 0); let _ = "chat_exclude:x"; }
}
/// A cast of a value named `identity` is not an import alias.
fn cast(p: &dyn core::any::Any) {
    let _ = identity as &dyn age::Identity;
}
/// Metavariables glued to `::` are only a violation next to `identity`/`access` (or behind
/// `crate`/`chorus_core`); an ordinary call macro stays allowed.
macro_rules! pick_default {
    ($m:ident) => {
        $m::default()
    };
}
macro_rules! show {
    ($v:literal) => {
        format!("{}", $v)
    };
}
/// Picking a sibling module's function or type by name is ordinary: `crate`/`chorus_core` is a paste
/// only as the segment right before `::$x`.
macro_rules! pick_fn {
    ($f:ident) => {
        crate::db::$f(conn)
    };
}
macro_rules! decode_op {
    ($op:ident) => {
        chorus_core::model::$op::decode(b)
    };
}
/// A precise-capture bound is not a `use` statement, so it opens no range around the cast below.
fn capture<'a>() -> impl Sized + use<'a> {
    let _ = identity as &dyn age::Identity;
}
const AFTER_CAPTURE: u8 = 0;
"#;
    assert_eq!(scan_source("perms.rs", fine), Vec::<String>::new());
}
