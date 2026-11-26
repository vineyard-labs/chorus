//! D-443 choke-point guard for entity dependencies and entity-creating op classification
//! (`docs/ACCESS.md` §3.1, `AGENTS.md`).
//!
//! Ensures:
//! 1. `Action::Create | Action::Append` is classified only inside `chorus_core::op` (and projection
//!    semantics inside `chorus_core::model`) — never re-coded elsewhere in `crates/`.
//! 2. `crates/chorus-server/src/app/sync.rs` (non-test code) never inspects payload dependency
//!    keys or defines ad-hoc walkers (`names_entity`, `payload_names`); it routes through
//!    `chorus_core::sync::deps` and `chorus_core::op::creates`.
//! 3. `crates/chorus-server/tests/load.rs` (`Lite::parent_state`) also routes through `deps` and
//!    `creates` rather than open-coding `Action::Create | Action::Append`.

mod common;

use common::source_scan::{
    Lexed, collect_rs_files, is_ident, keyword_at, lex, skip_ws, starts_with_at, test_module_ranges,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const ALLOWED_ACTION_CREATE_APPEND: &[&str] = &["crates/chorus-core/src/op.rs", "crates/chorus-core/src/model.rs"];
const SERVER_SYNC: &str = "crates/chorus-server/src/app/sync.rs";
const LOAD_TEST: &str = "crates/chorus-server/tests/load.rs";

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
        if !has_call(&lexed.code, &excluded, "op", "creates") {
            violations.push(format!("{rel_norm}: non-test code must call `chorus_core::op::creates`"));
        }
    }

    if rel_norm == LOAD_TEST {
        if !has_call(&lexed.code, &excluded, "sync", "deps") {
            violations.push(format!("{rel_norm}: `Lite::parent_state` must call `chorus_core::sync::deps`"));
        }
        if !has_call(&lexed.code, &excluded, "op", "creates") {
            violations.push(format!("{rel_norm}: `Lite::parent_state` must call `chorus_core::op::creates`"));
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
        (SERVER_SYNC, "fn f(o: &Op) -> bool { !deps(o).is_empty() }", "chorus_core::op::creates"),
        (LOAD_TEST, "fn f(o: &Op) -> bool { !deps(o).is_empty() }", "chorus_core::op::creates"),
        // A same-named helper in another module is not the choke point: the check is qualified.
        (
            SERVER_SYNC,
            "fn f(o: &Op) -> bool { other::deps(o).is_empty() && chorus_core::op::creates(o) }",
            "chorus_core::sync::deps",
        ),
        (
            SERVER_SYNC,
            "fn f(o: &Op) -> bool { chorus_core::sync::deps(o).is_empty() && other::creates(o) }",
            "chorus_core::op::creates",
        ),
        (
            SERVER_SYNC,
            "fn f(o: &Op) -> bool { chorus_core::op::creates(o) && !chorus_core::sync::deps(o).is_empty() && o.payload.get(\"post_id\").is_some() }",
            "post_id",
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
             fn real(o: &Op) -> bool { chorus_core::op::creates(o) && !chorus_core::sync::deps(o).is_empty() }\n\
             #[cfg(test)]\nmod tests {\n\
                 fn t() { let _ = (\"reply_to\", \"attachments\", \"by_member_id\", \"forward_of_id\", names_entity); }\n\
             }\n",
        )
        .is_empty()
    );
}
