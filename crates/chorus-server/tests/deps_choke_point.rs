//! D-443 choke-point guard for entity dependencies and entity-creating op classification
//! (`docs/ACCESS.md` §3.1, `AGENTS.md`).
//!
//! Ensures:
//! 1. `Action::Create | Action::Append` is classified only inside `chorus_core::op` (and projection
//!    semantics inside `chorus_core::model`) — never re-coded elsewhere in `crates/`.
//! 2. `crates/chorus-server/src/app/sync.rs` (non-test code) never inspects payload dependency
//!    keys or defines ad-hoc walkers (`names_entity`, `payload_names`); it routes through
//!    `chorus_core::sync::deps` and, for what a held op creates, `chorus_core::sync::stored_dep`.
//! 3. `crates/chorus-server/tests/load.rs` (`Lite::parent_state`) and
//!    `crates/chorus-core/src/replica.rs` (`Replica::drop_local_op`) route the "which
//!    `(table, entity)` does this op create" question through `chorus_core::sync::created_dep`
//!    rather than open-coding `op::spec(..).table` + `op.entity()`.
//! 4. No function anywhere in `crates/` derives that pair by hand: it must call
//!    `sync::created_dep` (the send rule, upsert-only `set`s included) or `sync::stored_dep` (the
//!    server's same-batch hold, `op::creates` only). The table counts as read through `op::spec`,
//!    `op::validate` or `Known::Yes(spec)`.
//! 5. `sync::stored_dep` and `sync::written_dep` are wrappers, not exemptions: `stored_dep` must call
//!    `created_dep`, `written_dep` must call `stored_dep` for its created half, and neither may read
//!    a spec's table itself.
//! 6. `fn home_table` is defined only in `crates/chorus-core/src/op.rs`, and all first-scope table
//!    consumers (`ingest.rs::kinds_writing`, `ingest.rs::foreign_scope`,
//!    `gates.rs::check_foreign_scope`, `world.rs::record_op_index`) route through `op::home_table`.
//! 7. Every `.entity_first_scope.entry(` / `.entity_first_scope.get(` access in
//!    `crates/chorus-core/src` either lives in an explicit fixed-table reader
//!    ([`FIXED_TABLE_FIRST_SCOPE_READERS`]) or calls `op::home_table` and never passes `.table` as
//!    the key (Wave 11 Opus p5 L1).
//! 8. `fn follow_prefs_scope_ok` is defined only in `crates/chorus-core/src/op.rs`, and both
//!    `ingest.rs::foreign_scope` and `gates.rs::check_foreign_scope` call `op::follow_prefs_scope_ok`
//!    for `follow.set_prefs` scope matching (Wave 11 Opus p5 H1/L1).

mod common;

use common::source_scan::{
    Lexed, block_end, collect_rs_files, is_ident, keyword_at, lex, skip_ws, starts_with_at, test_module_ranges,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const ALLOWED_ACTION_CREATE_APPEND: &[&str] = &["crates/chorus-core/src/op.rs", "crates/chorus-core/src/model.rs"];
const SERVER_SYNC: &str = "crates/chorus-server/src/app/sync.rs";
const LOAD_TEST: &str = "crates/chorus-server/tests/load.rs";
const CORE_OP: &str = "crates/chorus-core/src/op.rs";
const CORE_SYNC: &str = "crates/chorus-core/src/sync.rs";
const CORE_REPLICA: &str = "crates/chorus-core/src/replica.rs";

/// Functions that answer the first-scope table rule (SYNC.md §3, D-443): every one must call
/// `chorus_core::op::home_table` rather than open-coding a table map or reading `spec.table`.
const HOME_TABLE_CALLERS: &[(&str, &str)] = &[
    ("crates/chorus-server/src/ingest.rs", "kinds_writing"),
    ("crates/chorus-server/src/ingest.rs", "foreign_scope"),
    ("crates/chorus-core/src/access/reference/gates.rs", "check_foreign_scope"),
    ("crates/chorus-core/src/access/reference/world.rs", "record_op_index"),
];

/// Functions that answer `follow.set_prefs` scope matching (D-066, D-443): both server and
/// reference must call `chorus_core::op::follow_prefs_scope_ok`.
const FOLLOW_PREFS_SCOPE_CALLERS: &[(&str, &str)] = &[
    ("crates/chorus-server/src/ingest.rs", "foreign_scope"),
    ("crates/chorus-core/src/access/reference/gates.rs", "check_foreign_scope"),
];

/// Reference-evaluator functions that read `entity_first_scope` for one or more fixed literal
/// table names (e.g. `"custom_state"`, `"member"`, `"follow"`) rather than deriving a table from
/// an op's kind/spec. Any other function in `crates/chorus-core/src` that reads or writes
/// `entity_first_scope` via `.get(` / `.entry(` must route through `op::home_table` (L1, D-443).
const FIXED_TABLE_FIRST_SCOPE_READERS: &[(&str, &str, &str)] = &[
    (
        "crates/chorus-core/src/access/reference/gates.rs",
        "check_front_write_ownership",
        "reads fixed literal `custom_state` first scope for front subject ownership",
    ),
    (
        "crates/chorus-core/src/access/reference/world.rs",
        "load_accounts_and_identity_base",
        "reads fixed literals `member`, `member_group`, `field_def`, `relationship_type` for account ownership",
    ),
    (
        "crates/chorus-core/src/access/reference/world.rs",
        "load_messages_and_attachments",
        "reads fixed literal `attachment` fallback owner scope",
    ),
    (
        "crates/chorus-core/src/access/reference/world.rs",
        "load_social_and_posts",
        "reads fixed literals `follow`, `bucket`, `relationship` for owning/target account",
    ),
];

/// The one place a created `(table, entity)` pair is built (D-443): `sync::created_dep`. Its
/// `op::creates`-only wrapper `sync::stored_dep` (the server's same-batch hold) is not exempt: it is
/// scanned like any other function and must delegate ([`DELEGATES`], Astra r6 #5).
const CREATED_PAIR_FNS: &[(&str, &str)] = &[(CORE_SYNC, "created_dep")];

/// Functions that answer the created-pair question only by calling the choke point: each must call
/// the named function, and must not read a projection table from a spec itself (`op::spec`,
/// `op::validate`). `written_dep` is allowed `entity_table` for the row an edit or delete names
/// ([`OTHER_TABLE_ENTITY_FNS`]); its created half is `stored_dep`, never a copy.
const DELEGATES: &[(&str, &str, &str)] =
    &[(CORE_SYNC, "stored_dep", "created_dep"), (CORE_SYNC, "written_dep", "stored_dep")];

/// Functions that read a projection table and an entity id but answer a different question, so they
/// are not a second answer to "which `(table, entity)` does this op create". Each entry has to say
/// which question it answers; anything not named here must call the choke point.
const OTHER_TABLE_ENTITY_FNS: &[(&str, &str, &str)] = &[
    // what an op names (its dependencies), not what it creates
    (CORE_SYNC, "deps", "which entities does this op name"),
    // the row an op writes as its own (created, edited or deleted); its created half is `stored_dep`
    (CORE_SYNC, "written_dep", "which row does this op write as its own"),
    // the row an op writes into, for the ownership check
    ("crates/chorus-server/src/ingest.rs", "foreign_item", "does another account own the row"),
    // the reference oracle's own copy of that ownership check (same question, same answer)
    (
        "crates/chorus-core/src/access/reference/gates.rs",
        "check_foreign_item_owner",
        "does another account own the row",
    ),
    // the reference oracle's per-row op index: builds `entity_ops` keyed by `spec.table` for
    // `effects.rs` / `restore` readers while keying `entity_first_scope` via `op::home_table`
    // (enforced by [`HOME_TABLE_CALLERS`]). `ingest::foreign_scope` and `gates::check_foreign_scope`
    // route solely through `op::home_table` and no longer read `spec.table`, so neither is listed.
    (
        "crates/chorus-core/src/access/reference/world.rs",
        "record_op_index",
        "builds entity_ops keyed by spec.table while keying entity_first_scope via op::home_table",
    ),
    // a new op's payload value rules (`message_id` must be the op's entity, D3 r7)
    ("crates/chorus-core/src/op.rs", "payload_shape", "is this payload well formed"),
    // the element key a set op adds or removes
    ("crates/chorus-server/src/project.rs", "element_set", "which element does this set op name"),
    // the projectors: what an op does to the row it writes (seen once the matcher read the table
    // through `op::validate` / `Known::Yes(spec)` too, Astra r6 #5)
    ("crates/chorus-core/src/model.rs", "apply_op", "what does this op do to the client projection"),
    ("crates/chorus-server/src/project.rs", "project_insert", "what does this op do to the server projection"),
    ("crates/chorus-server/src/project.rs", "prepare_single", "which columns does a rebuild write for a lone create"),
];

const FORBIDDEN_SYNC_IDENTS: &[&str] = &["names_entity", "payload_names"];
const FORBIDDEN_SYNC_STRINGS: &[&str] = &[
    "parent_message_id",
    "reply_to",
    "forward_of_id",
    "attachments",
    "by_member_id",
    "space_id",
    "member_ids",
    "target_id",
    "post_id",
];

fn line_of(chars: &[char], pos: usize) -> usize {
    chars[..pos.min(chars.len())].iter().filter(|c| **c == '\n').count() + 1
}

fn in_ranges(ranges: &[(usize, usize)], pos: usize) -> bool {
    ranges.iter().any(|&(a, b)| pos >= a && pos < b)
}

fn ident_at(code: &[char], pos: usize) -> Option<(String, usize)> {
    let mut i = pos;
    if i >= code.len() || !(code[i].is_ascii_alphabetic() || code[i] == '_') {
        return None;
    }
    while i < code.len() && is_ident(code[i]) {
        i += 1;
    }
    Some((code[pos..i].iter().collect(), i))
}

fn read_action_variant(code: &[char], pos: usize) -> Option<(String, usize)> {
    let (_, after_action) = ident_at(code, pos).filter(|(id, _)| id == "Action")?;
    let i = skip_ws(code, after_action);
    if !starts_with_at(code, i, "::") {
        return None;
    }
    let v_start = skip_ws(code, i + 2);
    ident_at(code, v_start)
}

/// Skip optional `path::to::` prefixes before `Action::<Variant>` in a `|`-separated pattern.
fn read_path_action_variant(code: &[char], mut i: usize) -> Option<(String, usize)> {
    loop {
        let (id, next) = ident_at(code, i)?;
        let after = skip_ws(code, next);
        if !starts_with_at(code, after, "::") {
            return None;
        }
        if id == "Action" {
            let v_start = skip_ws(code, after + 2);
            return ident_at(code, v_start);
        }
        i = skip_ws(code, after + 2);
    }
}

/// Whether the non-test code calls `module::fn_name(` — `sync::deps(` / `op::creates(` — rather
/// than any same-named helper (D-443: one choke point, module-qualified).
fn has_call(code: &[char], excluded: &[(usize, usize)], module: &str, fn_name: &str) -> bool {
    keyword_at(code, fn_name).into_iter().any(|pos| {
        if in_ranges(excluded, pos) {
            return false;
        }
        let after = skip_ws(code, pos + fn_name.len());
        if code.get(after) != Some(&'(') {
            return false;
        }
        let mut i = pos;
        while i > 0 && code[i - 1].is_whitespace() {
            i -= 1;
        }
        if i < 2 || !starts_with_at(code, i - 2, "::") {
            return false;
        }
        let mut j = i - 2;
        while j > 0 && code[j - 1].is_whitespace() {
            j -= 1;
        }
        let end = j;
        while j > 0 && is_ident(code[j - 1]) {
            j -= 1;
        }
        code[j..end].iter().collect::<String>() == module
    })
}

/// `(name, start, end)` of every function body in `code`: `start` at the `fn` keyword, `end` just
/// past the closing brace. A trait declaration (`fn parent_state(&self) -> ParentState;`) has no
/// body and is skipped.
fn fn_ranges(code: &[char]) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    for pos in keyword_at(code, "fn") {
        let name_start = skip_ws(code, pos + 2);
        let Some((name, after)) = ident_at(code, name_start) else { continue };
        let mut j = after;
        while j < code.len() && code[j] != '{' && code[j] != ';' {
            j += 1;
        }
        if code.get(j) != Some(&'{') {
            continue;
        }
        out.push((name, pos, block_end(code, j)));
    }
    out
}

/// Whether `code` calls `<name>(` — the D-443 helper names, whatever the module qualifier.
fn calls(code: &[char], name: &str) -> bool {
    keyword_at(code, name).into_iter().any(|pos| {
        let after = skip_ws(code, pos + name.len());
        code.get(after) == Some(&'(')
    })
}

/// Whether `code` contains `text` verbatim (`".table"`, `".entity()"`).
fn contains(code: &[char], text: &str) -> bool {
    let needle: Vec<char> = text.chars().collect();
    !needle.is_empty() && code.windows(needle.len()).any(|w| w == needle.as_slice())
}

/// D-443: only `sync::created_dep` (and its thin `op::creates`-only wrapper `sync::stored_dep`)
/// may turn an op into the `(table, entity)` it creates. Five sites used to build that pair by hand
/// — the client pump's `created_entity`, the server batch hold's `held_entity`,
/// `Replica::drop_local_op`, `MemStore::table_dep_state` and `load.rs`'s `Lite` — so a sixth copy
/// (one that drops the empty-id filter, or uses `entity_table` instead of `spec.table`) would pass.
/// The scan flags any function that reads a projection table from a spec and an entity id from the
/// op; [`CREATED_PAIR_FNS`] and [`OTHER_TABLE_ENTITY_FNS`] (each with the question it really
/// answers) are the only exceptions.
fn scan_hand_rolled_created_pair(rel: &str, lexed: &Lexed, excluded: &[(usize, usize)], violations: &mut Vec<String>) {
    for (name, start, end) in fn_ranges(&lexed.code) {
        if in_ranges(excluded, start) {
            continue;
        }
        let allowed = CREATED_PAIR_FNS.iter().any(|(f, n)| *f == rel && *n == name)
            || OTHER_TABLE_ENTITY_FNS.iter().any(|(f, n, _)| *f == rel && *n == name);
        if allowed {
            continue;
        }
        let body = &lexed.code[start..end];
        let reads_table = reads_spec_table(body) || calls(body, "entity_table");
        if reads_table && (contains(body, ".entity()") || contains(body, ".entity_id")) {
            let line = line_of(&lexed.chars, start);
            violations.push(format!(
                "{rel}:{line}: `{name}` derives a created `(table, entity)` pair by hand; \
                 use `chorus_core::sync::created_dep` (send rule) or `stored_dep` (same-batch hold)"
            ));
        }
    }
}

/// Whether `body` reads a projection table off an op spec: `.table` together with a spec from
/// `op::spec(..)`, `op::validate(..)` or a `Known::Yes(spec)` pattern.
fn reads_spec_table(body: &[char]) -> bool {
    contains(body, ".table") && (calls(body, "spec") || calls(body, "validate") || contains(body, "Known::Yes"))
}

/// [`DELEGATES`]: a wrapper of the choke point that stops calling it, or reads a spec's table
/// itself, is a second answer.
fn scan_delegates(rel: &str, lexed: &Lexed, excluded: &[(usize, usize)], violations: &mut Vec<String>) {
    for (name, start, end) in fn_ranges(&lexed.code) {
        if in_ranges(excluded, start) {
            continue;
        }
        for (_, _, to) in DELEGATES.iter().filter(|(f, n, _)| *f == rel && *n == name) {
            let body = &lexed.code[start..end];
            let line = line_of(&lexed.chars, start);
            if !calls(body, to) || reads_spec_table(body) {
                let what = if name == "written_dep" {
                    "its created half to `stored_dep`".to_string()
                } else {
                    format!("to `{to}`")
                };
                violations.push(format!(
                    "{rel}:{line}: `{name}` must delegate {what}, never derive the created pair itself (D-443)"
                ));
            }
        }
    }
}

/// D-443: `fn home_table` lives only in `crates/chorus-core/src/op.rs`, and every first-scope
/// consumer in [`HOME_TABLE_CALLERS`] must call `op::home_table`.
fn scan_home_table(rel: &str, lexed: &Lexed, excluded: &[(usize, usize)], violations: &mut Vec<String>) {
    for (name, start, end) in fn_ranges(&lexed.code) {
        if in_ranges(excluded, start) {
            continue;
        }
        let line = line_of(&lexed.chars, start);
        if name == "home_table" && rel != CORE_OP {
            violations.push(format!("{rel}:{line}: `fn home_table` must be defined only in `{CORE_OP}` (D-443)"));
        }
        if HOME_TABLE_CALLERS.iter().any(|(f, n)| *f == rel && *n == name) {
            let body = &lexed.code[start..end];
            if !has_call(body, &[], "op", "home_table") {
                violations.push(format!(
                    "{rel}:{line}: `{name}` must call `op::home_table` for first-scope table lookup (D-443)"
                ));
            }
        }
    }
}

/// Positions and argument-slice ranges of every `.entity_first_scope.entry(...)` or
/// `.entity_first_scope.get(...)` call inside `body`, tolerant of whitespace/newlines between
/// `.`, `entity_first_scope`, `.`, `entry`/`get`, and `(`.
fn entity_first_scope_calls(body: &[char]) -> Vec<(usize, &'static str, (usize, usize))> {
    let mut out = Vec::new();
    for pos in keyword_at(body, "entity_first_scope") {
        let mut back = pos;
        while back > 0 && body[back - 1].is_whitespace() {
            back -= 1;
        }
        if back == 0 || body[back - 1] != '.' {
            continue;
        }
        let after_field = skip_ws(body, pos + "entity_first_scope".len());
        if body.get(after_field) != Some(&'.') {
            continue;
        }
        let method_start = skip_ws(body, after_field + 1);
        let Some((method, after_method)) = ident_at(body, method_start) else { continue };
        let method_kind = match method.as_str() {
            "entry" => "entry",
            "get" => "get",
            _ => continue,
        };
        let open = skip_ws(body, after_method);
        if body.get(open) != Some(&'(') {
            continue;
        }
        let mut depth = 0usize;
        let mut i = open;
        while i < body.len() {
            match body[i] {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        out.push((pos, method_kind, (open + 1, i)));
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
    out
}

/// D-443 (Wave 11 Opus p5 L1): any `.entity_first_scope.entry(` / `.entity_first_scope.get(`
/// access in `crates/chorus-core/src` must either belong to an explicit fixed-table reader in
/// [`FIXED_TABLE_FIRST_SCOPE_READERS`] or call `op::home_table`, and must never pass `.table`
/// directly as its key.
fn scan_entity_first_scope(rel: &str, lexed: &Lexed, excluded: &[(usize, usize)], violations: &mut Vec<String>) {
    if !rel.starts_with("crates/chorus-core/src/") {
        return;
    }
    for (name, start, end) in fn_ranges(&lexed.code) {
        if in_ranges(excluded, start) {
            continue;
        }
        let body = &lexed.code[start..end];
        let calls_list = entity_first_scope_calls(body);
        if calls_list.is_empty() {
            continue;
        }
        let is_fixed_reader = FIXED_TABLE_FIRST_SCOPE_READERS.iter().any(|(f, n, _)| *f == rel && *n == name);
        let has_home_table = has_call(body, &[], "op", "home_table");
        if !is_fixed_reader && !has_home_table {
            let line = line_of(&lexed.chars, start);
            violations.push(format!(
                "{rel}:{line}: `{name}` accesses `.entity_first_scope.entry/get` without calling `op::home_table` \
                 (and is not an allow-listed fixed-table reader in `FIXED_TABLE_FIRST_SCOPE_READERS`, D-443)"
            ));
        }
        for (rel_pos, method, (arg_start, arg_end)) in calls_list {
            let arg = &body[arg_start..arg_end];
            if contains(arg, ".table") {
                let line = line_of(&lexed.chars, start + rel_pos);
                violations.push(format!(
                    "{rel}:{line}: `{name}` keys `.entity_first_scope.{method}(...)` with `.table`; \
                     key `entity_first_scope` via `op::home_table` instead (D-443)"
                ));
            }
        }
    }
}

/// D-443 (Wave 11 Opus p5 H1/L1): `fn follow_prefs_scope_ok` lives only in
/// `crates/chorus-core/src/op.rs`, and every caller in [`FOLLOW_PREFS_SCOPE_CALLERS`] must call
/// `op::follow_prefs_scope_ok`.
fn scan_follow_prefs_scope_ok(rel: &str, lexed: &Lexed, excluded: &[(usize, usize)], violations: &mut Vec<String>) {
    for (name, start, end) in fn_ranges(&lexed.code) {
        if in_ranges(excluded, start) {
            continue;
        }
        let line = line_of(&lexed.chars, start);
        if name == "follow_prefs_scope_ok" && rel != CORE_OP {
            violations
                .push(format!("{rel}:{line}: `fn follow_prefs_scope_ok` must be defined only in `{CORE_OP}` (D-443)"));
        }
        if FOLLOW_PREFS_SCOPE_CALLERS.iter().any(|(f, n)| *f == rel && *n == name) {
            let body = &lexed.code[start..end];
            if !has_call(body, &[], "op", "follow_prefs_scope_ok") {
                violations.push(format!(
                    "{rel}:{line}: `{name}` must call `op::follow_prefs_scope_ok` for `follow.set_prefs` scope matching (D-443)"
                ));
            }
        }
    }
}

fn scan_action_create_append(rel: &str, lexed: &Lexed, excluded: &[(usize, usize)], violations: &mut Vec<String>) {
    if ALLOWED_ACTION_CREATE_APPEND.contains(&rel) {
        return;
    }
    let code = &lexed.code;
    let mut seen_positions = BTreeSet::new();
    for pos in keyword_at(code, "Action") {
        if in_ranges(excluded, pos) || seen_positions.contains(&pos) {
            continue;
        }
        let Some((first_var, mut cursor)) = read_action_variant(code, pos) else {
            continue;
        };
        if first_var != "Create" && first_var != "Append" {
            continue;
        }
        seen_positions.insert(pos);

        // Case 1: or-pattern `Action::Create | ... | Action::Append` (with optional path prefixes).
        let next = skip_ws(code, cursor);
        if code.get(next) == Some(&'|') && code.get(next + 1) != Some(&'|') {
            let mut variants = BTreeSet::from([first_var.clone()]);
            let mut scan = next;
            while code.get(scan) == Some(&'|') && code.get(scan + 1) != Some(&'|') {
                let rhs_start = skip_ws(code, scan + 1);
                let Some((rhs_var, rhs_end)) = read_path_action_variant(code, rhs_start) else {
                    break;
                };
                variants.insert(rhs_var);
                cursor = rhs_end;
                scan = skip_ws(code, cursor);
            }
            if variants.len() == 2 && variants.contains("Create") && variants.contains("Append") {
                let line = line_of(&lexed.chars, pos);
                violations.push(format!(
                    "{rel}:{line}: open-coded `Action::Create | Action::Append`; use `chorus_core::op::creates`"
                ));
                continue;
            }
        }

        // Case 2: boolean disjunction `... Action::Create ... || ... Action::Append ...` within the same expression.
        let mut expr_vars = BTreeSet::from([first_var]);
        let mut depth = 0usize;
        let mut saw_or_or = false;
        let mut j = cursor;
        while j < code.len() && j < cursor + 240 {
            let ch = code[j];
            if ch == '(' || ch == '[' || ch == '{' {
                depth += 1;
            } else if (ch == ')' || ch == ']' || ch == '}') && depth == 0 {
                break;
            } else if ch == ')' || ch == ']' || ch == '}' {
                depth -= 1;
            } else if (ch == ';' || ch == ',') && depth == 0 {
                break;
            } else if ch == '|' && code.get(j + 1) == Some(&'|') {
                saw_or_or = true;
            } else if starts_with_at(code, j, "Action")
                && (j == 0 || !is_ident(code[j - 1]))
                && let Some((v, vend)) = read_action_variant(code, j)
            {
                seen_positions.insert(j);
                expr_vars.insert(v);
                j = vend;
                continue;
            }
            j += 1;
        }
        if saw_or_or && expr_vars.len() == 2 && expr_vars.contains("Create") && expr_vars.contains("Append") {
            let line = line_of(&lexed.chars, pos);
            violations.push(format!(
                "{rel}:{line}: open-coded `Action::Create || Action::Append`; use `chorus_core::op::creates`"
            ));
        }
    }
}

fn scan_source(rel: &str, full: &str) -> Vec<String> {
    let rel_norm = rel.replace('\\', "/");
    let lexed = lex(full);
    let excluded = test_module_ranges(&lexed.code);
    let mut violations = Vec::new();

    scan_action_create_append(&rel_norm, &lexed, &excluded, &mut violations);
    scan_hand_rolled_created_pair(&rel_norm, &lexed, &excluded, &mut violations);
    scan_delegates(&rel_norm, &lexed, &excluded, &mut violations);
    scan_home_table(&rel_norm, &lexed, &excluded, &mut violations);
    scan_entity_first_scope(&rel_norm, &lexed, &excluded, &mut violations);
    scan_follow_prefs_scope_ok(&rel_norm, &lexed, &excluded, &mut violations);

    if rel_norm == SERVER_SYNC {
        for ident in FORBIDDEN_SYNC_IDENTS {
            for pos in keyword_at(&lexed.code, ident) {
                if !in_ranges(&excluded, pos) {
                    let line = line_of(&lexed.chars, pos);
                    violations
                        .push(format!("{rel_norm}:{line}: forbidden helper `{ident}` (use `chorus_core::sync::deps`)"));
                }
            }
        }
        for &(start, end) in &lexed.strings {
            if in_ranges(&excluded, start) {
                continue;
            }
            let lit: String = lexed.chars[start..end].iter().collect();
            if FORBIDDEN_SYNC_STRINGS.contains(&lit.as_str()) {
                let line = line_of(&lexed.chars, start);
                violations.push(format!(
                    "{rel_norm}:{line}: forbidden dep key literal `{lit:?}` outside `chorus_core::sync::deps`"
                ));
            }
        }
        if !has_call(&lexed.code, &excluded, "sync", "deps") {
            violations.push(format!("{rel_norm}: non-test code must call `chorus_core::sync::deps`"));
        }
        if !has_call(&lexed.code, &excluded, "sync", "stored_dep") {
            violations.push(format!("{rel_norm}: non-test code must call `chorus_core::sync::stored_dep`"));
        }
        if has_call(&lexed.code, &excluded, "op", "spec") {
            violations.push(format!(
                "{rel_norm}: must not read `op::spec` for an entity; use `chorus_core::sync::stored_dep`"
            ));
        }
    }

    if rel_norm == LOAD_TEST {
        if !has_call(&lexed.code, &excluded, "sync", "deps") {
            violations.push(format!("{rel_norm}: `Lite::parent_state` must call `chorus_core::sync::deps`"));
        }
        if !has_call(&lexed.code, &excluded, "sync", "created_dep") {
            violations.push(format!("{rel_norm}: `Lite::parent_state` must call `chorus_core::sync::created_dep`"));
        }
        if has_call(&lexed.code, &excluded, "op", "spec") {
            violations.push(format!(
                "{rel_norm}: `Lite::parent_state` must not read `op::spec`; use `chorus_core::sync::created_dep`"
            ));
        }
    }

    if rel_norm == CORE_REPLICA {
        if !has_call(&lexed.code, &excluded, "sync", "created_dep") {
            violations.push(format!("{rel_norm}: `Replica::drop_local_op` must call `crate::sync::created_dep`"));
        }
        if has_call(&lexed.code, &excluded, "op", "spec") {
            violations.push(format!(
                "{rel_norm}: `Replica::drop_local_op` must not read `op::spec`; use `crate::sync::created_dep`"
            ));
        }
    }

    violations
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf()
}

fn rel_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")
}

#[test]
fn action_create_append_choke_point_is_op_creates() {
    let root = repo_root();
    let mut files = Vec::new();
    for crate_src in
        ["crates/chorus-core/src", "crates/chorus-server/src", "crates/chorus-ffi/src", "crates/chorus-wasm/src"]
    {
        collect_rs_files(&root.join(crate_src), &mut files);
    }
    files.push(root.join(LOAD_TEST));

    let mut violations = Vec::new();
    for file in files {
        let rel = rel_path(&root, &file);
        let text = std::fs::read_to_string(&file).unwrap();
        violations.extend(scan_source(&rel, &text));
    }
    assert!(violations.is_empty(), "D-443 choke-point violations:\n{}", violations.join("\n"));
}

#[test]
fn server_sync_and_load_use_core_deps_and_creates_choke_points() {
    let root = repo_root();
    let mut violations = Vec::new();
    for rel in [SERVER_SYNC, LOAD_TEST] {
        let text = std::fs::read_to_string(root.join(rel)).unwrap();
        violations.extend(scan_source(rel, &text));
    }
    assert!(violations.is_empty(), "sync/load choke-point violations:\n{}", violations.join("\n"));
}

#[test]
fn home_table_choke_point_is_only_in_core_op() {
    let root = repo_root();
    let op_text = std::fs::read_to_string(root.join(CORE_OP)).unwrap();
    let op_lexed = lex(&op_text);
    let op_excluded = test_module_ranges(&op_lexed.code);
    let has_def = fn_ranges(&op_lexed.code)
        .into_iter()
        .any(|(name, start, _)| !in_ranges(&op_excluded, start) && name == "home_table");
    assert!(has_def, "`fn home_table` must be defined in `{CORE_OP}`");

    for &(rel, func) in HOME_TABLE_CALLERS {
        let text = std::fs::read_to_string(root.join(rel)).unwrap();
        let lexed = lex(&text);
        let excluded = test_module_ranges(&lexed.code);
        let found =
            fn_ranges(&lexed.code).into_iter().find(|(name, start, _)| !in_ranges(&excluded, *start) && name == func);
        let Some((_, start, end)) = found else {
            panic!("expected non-test function `{func}` in `{rel}`");
        };
        let body = &lexed.code[start..end];
        assert!(
            has_call(body, &[], "op", "home_table"),
            "`{rel}::{func}` must call `op::home_table` for first-scope table lookup (D-443)"
        );
    }
}

#[test]
fn follow_prefs_scope_ok_and_entity_first_scope_guards_hold() {
    let root = repo_root();
    let op_text = std::fs::read_to_string(root.join(CORE_OP)).unwrap();
    let op_lexed = lex(&op_text);
    let op_excluded = test_module_ranges(&op_lexed.code);
    let has_def = fn_ranges(&op_lexed.code)
        .into_iter()
        .any(|(name, start, _)| !in_ranges(&op_excluded, start) && name == "follow_prefs_scope_ok");
    assert!(has_def, "`fn follow_prefs_scope_ok` must be defined in `{CORE_OP}`");

    for &(rel, func) in FOLLOW_PREFS_SCOPE_CALLERS {
        let text = std::fs::read_to_string(root.join(rel)).unwrap();
        let lexed = lex(&text);
        let excluded = test_module_ranges(&lexed.code);
        let found =
            fn_ranges(&lexed.code).into_iter().find(|(name, start, _)| !in_ranges(&excluded, *start) && name == func);
        let Some((_, start, end)) = found else {
            panic!("expected non-test function `{func}` in `{rel}`");
        };
        let body = &lexed.code[start..end];
        assert!(
            has_call(body, &[], "op", "follow_prefs_scope_ok"),
            "`{rel}::{func}` must call `op::follow_prefs_scope_ok` for `follow.set_prefs` scope matching (D-443)"
        );
    }

    // Stale-entry guard: every allow-listed fixed-table reader must still exist and access
    // `.entity_first_scope.entry/get`.
    for &(rel, func, _reason) in FIXED_TABLE_FIRST_SCOPE_READERS {
        let text = std::fs::read_to_string(root.join(rel)).unwrap();
        let lexed = lex(&text);
        let excluded = test_module_ranges(&lexed.code);
        let found =
            fn_ranges(&lexed.code).into_iter().find(|(name, start, _)| !in_ranges(&excluded, *start) && name == func);
        let Some((_, start, end)) = found else {
            panic!("stale FIXED_TABLE_FIRST_SCOPE_READERS entry: `{func}` not found in `{rel}`");
        };
        let body = &lexed.code[start..end];
        assert!(
            !entity_first_scope_calls(body).is_empty(),
            "stale FIXED_TABLE_FIRST_SCOPE_READERS entry: `{rel}::{func}` no longer accesses `.entity_first_scope.entry/get`"
        );
    }
}

#[test]
fn guard_catches_planted_violations_and_ignores_tests_and_comments() {
    for (rel, snippet, expected_substr) in [
        (
            "crates/chorus-server/src/project.rs",
            "fn f(s: &OpSpec) -> bool { matches!(s.action, Action::Create | Action::Append) }",
            "open-coded `Action::Create | Action::Append`",
        ),
        (
            "crates/chorus-core/src/restore.rs",
            "fn f(s: &OpSpec) -> bool { matches!(s.action, crate::op::Action::Append | crate::op::Action::Create) }",
            "open-coded `Action::Create | Action::Append`",
        ),
        (
            LOAD_TEST,
            "use chorus_core::sync::deps;\nuse chorus_core::op::creates;\nfn p(a: chorus_core::op::Action) -> bool { a == Action::Create || a == Action::Append }",
            "open-coded `Action::Create || Action::Append`",
        ),
        (
            SERVER_SYNC,
            "fn f(o: &Op) -> bool { chorus_core::op::creates(o) && !chorus_core::sync::deps(o).is_empty() && names_entity(o, \"x\") }\nfn names_entity(_o: &Op, _id: &str) -> bool { false }",
            "names_entity",
        ),
        (
            SERVER_SYNC,
            "fn f(o: &Op) -> bool { chorus_core::op::creates(o) && !chorus_core::sync::deps(o).is_empty() && payload_names(&o.payload, \"x\") }",
            "payload_names",
        ),
        (
            SERVER_SYNC,
            "fn f(o: &Op) -> bool { chorus_core::op::creates(o) && !chorus_core::sync::deps(o).is_empty() && o.payload.get(\"parent_message_id\").is_some() }",
            "parent_message_id",
        ),
        (
            SERVER_SYNC,
            "fn f(o: &Op) -> bool { chorus_core::op::creates(o) && !chorus_core::sync::deps(o).is_empty() && o.payload.get(\"reply_to\").is_some() }",
            "reply_to",
        ),
        (
            SERVER_SYNC,
            "fn f(o: &Op) -> bool { chorus_core::op::creates(o) && !chorus_core::sync::deps(o).is_empty() && o.payload.get(\"forward_of_id\").is_some() }",
            "forward_of_id",
        ),
        (
            SERVER_SYNC,
            "fn f(o: &Op) -> bool { chorus_core::op::creates(o) && !chorus_core::sync::deps(o).is_empty() && o.payload.get(\"attachments\").is_some() }",
            "attachments",
        ),
        (
            SERVER_SYNC,
            "fn f(o: &Op) -> bool { chorus_core::op::creates(o) && !chorus_core::sync::deps(o).is_empty() && o.payload.get(\"by_member_id\").is_some() }",
            "by_member_id",
        ),
        (SERVER_SYNC, "fn f(o: &Op) -> bool { creates(o) }", "chorus_core::sync::deps"),
        (SERVER_SYNC, "fn f(o: &Op) -> bool { !deps(o).is_empty() }", "chorus_core::sync::stored_dep"),
        (LOAD_TEST, "fn f(o: &Op) -> bool { !deps(o).is_empty() }", "chorus_core::sync::created_dep"),
        // A same-named helper in another module is not the choke point: the check is qualified.
        (
            SERVER_SYNC,
            "fn f(o: &Op) -> bool { other::deps(o).is_empty() && chorus_core::op::creates(o) }",
            "chorus_core::sync::deps",
        ),
        (
            SERVER_SYNC,
            "fn f(o: &Op) -> bool { chorus_core::sync::deps(o).is_empty() && other::creates(o) }",
            "chorus_core::sync::stored_dep",
        ),
        (
            SERVER_SYNC,
            "fn f(o: &Op) -> bool { chorus_core::op::creates(o) && !chorus_core::sync::deps(o).is_empty() && o.payload.get(\"post_id\").is_some() }",
            "post_id",
        ),
        // The created `(table, entity)` pair built by hand: `held_entity`'s old shape, with the
        // empty-id filter and through `spec.table` ...
        (
            SERVER_SYNC,
            "fn held_entity(o: &Op) -> Option<(&'static str, String)> { let spec = chorus_core::op::spec(&o.kind)?; let e = o.entity().filter(|e| !e.is_empty())?; Some((spec.table, e.to_string())) }",
            "derives a created `(table, entity)` pair by hand",
        ),
        // ... and without it, through `entity_table` instead.
        (
            CORE_REPLICA,
            "fn drop_local_op(&mut self, o: &Op) { let table = crate::sync::entity_table(o); let id = o.entity(); let _ = (table, id); }",
            "derives a created `(table, entity)` pair by hand",
        ),
        // ... and from the public `entity_id` field instead of its `entity()` accessor.
        (
            "crates/chorus-server/src/ingest.rs",
            "fn made(o: &Op) -> Option<(&'static str, String)> { if !op::creates(o) { return None } let s = op::spec(&o.kind)?; Some((s.table, o.entity_id.clone()?)) }",
            "derives a created `(table, entity)` pair by hand",
        ),
        // Astra r6 #5: `stored_dep` is the choke point's wrapper, not a second copy of it. Its
        // old open-coded body (`op::creates` + `op::spec(..).table` + `op.entity()`) is flagged ...
        (
            CORE_SYNC,
            "pub fn stored_dep(op: &Op) -> Option<Dep> { if !op::creates(op) { return None; }              let table = op::spec(&op.kind)?.table; let id = op.entity().filter(|id| !id.is_empty())?;              Some(Dep { table, id: id.to_string() }) }",
            "derives a created `(table, entity)` pair by hand",
        ),
        // ... and so is a wrapper that stops delegating, whatever it answers instead.
        (
            CORE_SYNC,
            "pub fn stored_dep(op: &Op) -> Option<Dep> { if op::creates(op) { other(op) } else { None } }",
            "`stored_dep` must delegate to `created_dep`",
        ),
        // `written_dep`'s created half delegates to `stored_dep`; a hand-rolled one is flagged even
        // though the function is allowed to read `entity_table` for its edit half.
        (
            CORE_SYNC,
            "pub(crate) fn written_dep(op: &Op) -> Option<Dep> { if op::creates(op) {              return Some(Dep { table: op::spec(&op.kind)?.table, id: op.entity()?.to_string() }); }              let id = op.entity()?; Some(Dep { table: entity_table(op)?, id: id.to_string() }) }",
            "`written_dep` must delegate its created half to `stored_dep`",
        ),
        // The table read through `op::validate` and `Known::Yes(spec)`, the other common spelling.
        (
            "crates/chorus-server/src/project.rs",
            "fn made(o: &Op) -> Option<(&'static str, String)> { if !op::creates(o) { return None; }              let Ok(Known::Yes(spec)) = op::validate(o) else { return None };              Some((spec.table, o.entity()?.to_string())) }",
            "derives a created `(table, entity)` pair by hand",
        ),
        // D-443 (Wave 11 Hydrogen #1): `fn home_table` must not be defined outside `chorus-core/src/op.rs`.
        (
            "crates/chorus-server/src/ingest.rs",
            "fn home_table(spec: &op::KindSpec) -> Option<&'static str> { Some(spec.table) }",
            "`fn home_table` must be defined only in `crates/chorus-core/src/op.rs`",
        ),
        // And every first-scope consumer must call `op::home_table`, not read `spec.table` by hand.
        (
            "crates/chorus-server/src/ingest.rs",
            "fn kinds_writing(table: &str) -> &'static str { let _ = table; \"''\" }",
            "`kinds_writing` must call `op::home_table`",
        ),
        (
            "crates/chorus-server/src/ingest.rs",
            "pub(crate) fn foreign_scope(o: &Op) -> Option<String> { let s = op::spec(&o.kind)?; let _ = (s.table, o.entity()); None }",
            "`foreign_scope` must call `op::home_table`",
        ),
        (
            "crates/chorus-core/src/access/reference/gates.rs",
            "fn check_foreign_scope(w: &World, op: &Op) -> Option<String> { let Known::Yes(spec) = op::validate(op).ok()? else { return None }; let _ = (w, spec.table, op.entity()); None }",
            "`check_foreign_scope` must call `op::home_table`",
        ),
        (
            "crates/chorus-core/src/access/reference/world.rs",
            "fn record_op_index(&mut self, o: &Op) { let Ok(op::Known::Yes(spec)) = op::validate(o) else { return }; let _ = (spec.table, o.entity()); }",
            "`record_op_index` must call `op::home_table`",
        ),
        // D-443 (Wave 11 Opus p5 L1): any unlisted core fn reading/writing `entity_first_scope`
        // via `.get(` / `.entry(` without calling `op::home_table` is caught (including multiline).
        (
            "crates/chorus-core/src/access/reference/gates.rs",
            "fn rogue_scope_check(w: &World, t: &str, id: &str) -> bool { w.entity_first_scope.get(&(t.into(), id.into())).is_some() }",
            "accesses `.entity_first_scope.entry/get` without calling `op::home_table`",
        ),
        (
            "crates/chorus-core/src/access/reference/world.rs",
            "fn rogue_writer(&mut self, t: &str, id: &str) {\n    self\n        .entity_first_scope\n        .entry((t.into(), id.into()))\n        .or_default();\n}",
            "accesses `.entity_first_scope.entry/get` without calling `op::home_table`",
        ),
        // Even when a fn calls `op::home_table`, keying `entity_first_scope` by `spec.table` is caught.
        (
            "crates/chorus-core/src/access/reference/world.rs",
            "fn record_op_index(&mut self, spec: &KindSpec, id: &str) { let _ = op::home_table(spec); self.entity_first_scope.entry((spec.table.into(), id.into())); }",
            "keys `.entity_first_scope.entry(...)` with `.table`",
        ),
        // D-443 (Wave 11 Opus p5 H1/L1): `fn follow_prefs_scope_ok` only in `op.rs`, called by both.
        (
            "crates/chorus-server/src/ingest.rs",
            "fn follow_prefs_scope_ok(scope: &str, f: &str) -> bool { scope.strip_prefix(\"account:\") == Some(f) }",
            "`fn follow_prefs_scope_ok` must be defined only in `crates/chorus-core/src/op.rs`",
        ),
        (
            "crates/chorus-server/src/ingest.rs",
            "pub(crate) fn foreign_scope(o: &Op) -> Option<String> { let s = op::spec(&o.kind)?; let _ = op::home_table(s); None }",
            "`foreign_scope` must call `op::follow_prefs_scope_ok`",
        ),
        (
            "crates/chorus-core/src/access/reference/gates.rs",
            "fn check_foreign_scope(w: &World, op: &Op) -> Option<String> { let Known::Yes(spec) = op::validate(op).ok()? else { return None }; let _ = (w, op::home_table(spec)); None }",
            "`check_foreign_scope` must call `op::follow_prefs_scope_ok`",
        ),
    ] {
        let found = scan_source(rel, snippet);
        assert!(
            found.iter().any(|v| v.contains(expected_substr)),
            "expected `{expected_substr}` in violations for {rel}, got {found:?}"
        );
    }

    // Allowed forms, comments, and `#[cfg(test)] mod tests` must pass cleanly.
    assert!(scan_source("crates/chorus-core/src/op.rs", "pub fn creates(o: &Op) -> bool { matches!(o.kind.as_str(), \"a\") || matches!(s.action, Action::Create | Action::Append) }").is_empty());
    assert!(
        scan_source(
            "crates/chorus-core/src/model.rs",
            "fn p(a: Action) -> bool { matches!(a, Action::Create | Action::Append) }"
        )
        .is_empty()
    );
    assert!(
        scan_source(
            "crates/chorus-server/src/ingest.rs",
            "fn f(a: Action) -> bool { matches!(a, Action::Create | Action::Set | Action::Append | Action::Revise) }"
        )
        .is_empty()
    );
    assert!(
        scan_source(
            SERVER_SYNC,
            "// names_entity payload_names \"parent_message_id\" Action::Create | Action::Append\n\
             fn real(o: &Op) -> bool { chorus_core::sync::stored_dep(o).is_some() && !chorus_core::sync::deps(o).is_empty() }\n\
             #[cfg(test)]\nmod tests {\n\
                 fn t() { let _ = (\"reply_to\", \"attachments\", \"by_member_id\", \"forward_of_id\", names_entity); }\n\
             }\n",
        )
        .is_empty()
    );
    // The one function that may project the pair, and the named functions that answer a different
    // question with the same two reads, pass; the same projection in any other function or file
    // does not.
    assert!(
        scan_source(
            CORE_SYNC,
            "pub fn created_dep(op: &Op) -> Option<Dep> { let table = op::spec(&op.kind)?.table; \
             let id = op.entity().filter(|id| !id.is_empty())?; Some(Dep { table, id: id.to_string() }) }"
        )
        .is_empty()
    );
    // The real wrapper shapes pass: `stored_dep` delegates, `written_dep` delegates its created
    // half and reads `entity_table` only for the row an edit or delete names.
    assert!(
        scan_source(
            CORE_SYNC,
            "pub fn stored_dep(op: &Op) -> Option<Dep> { if op::creates(op) { created_dep(op) } else { None } }
             pub(crate) fn written_dep(op: &Op) -> Option<Dep> { if op::creates(op) { return stored_dep(op); }              let id = op.entity().filter(|id| !id.is_empty())?; Some(Dep { table: entity_table(op)?, id: id.to_string() }) }"
        )
        .is_empty()
    );
    assert!(
        scan_source(
            "crates/chorus-server/src/project.rs",
            "fn created_entity(op: &Op) -> Option<Dep> { let table = op::spec(&op.kind)?.table; \
             let id = op.entity()?; Some(Dep { table, id: id.to_string() }) }"
        )
        .iter()
        .any(|v| v.contains("derives a created `(table, entity)` pair by hand"))
    );
}
