//! D-443 guard for the handle namespace (D-146, D-552): whether a handle is taken is answered by
//! `handles::taken_unless` (and `taken`, which ignores nobody) and nowhere else. The scan fails when another
//! shipped source of the server searches the members' claims, or compares an account's handle, in SQL.

use crate::common;

use common::source_scan::{collect_prod_rs_files, is_ident, lex, test_module_ranges};
use std::path::Path;

const HOME: &str = "src/handles.rs";
/// Who finds an account by the handle somebody typed, and how often: a lookup, not a question about the namespace.
const LOOKUPS: &[(&str, usize)] = &[("src/accounts.rs", 1), ("src/follows.rs", 1)];

fn has_word(text: &str, w: &str) -> bool {
    text.match_indices(w).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(is_ident)
            && !text[at + w.len()..].chars().next().is_some_and(is_ident)
    })
}

fn violations(rel: &str, text: &str) -> Vec<String> {
    if rel == HOME {
        return Vec::new();
    }
    let lexed = lex(text);
    let tests = test_module_ranges(&lexed.code);
    let (mut out, mut compares) = (Vec::new(), Vec::new());
    for (from, to) in &lexed.strings {
        if tests.iter().any(|(a, b)| (*a..*b).contains(from)) {
            continue;
        }
        let sql = lexed.chars[*from..*to].iter().collect::<String>().to_lowercase();
        let tight: String = sql.chars().filter(|c| !c.is_whitespace()).collect();
        let searches =
            ["json_each", "json_tree", "json_extract", "instr", "like", "glob"].iter().any(|w| has_word(&sql, w));
        if has_word(&sql, "handles") && searches {
            out.push(format!("{rel} searches the members' claims outside {HOME}: {sql}"));
        }
        if tight.contains("lower(handle)") || (has_word(&sql, "handle") && has_word(&sql, "nocase")) {
            compares.push(format!("{rel} compares an account's handle outside {HOME}: {sql}"));
        }
    }
    let allowed = LOOKUPS.iter().find(|(f, _)| *f == rel).map_or(0, |(_, times)| *times);
    if compares.len() > allowed {
        out.append(&mut compares);
    }
    out
}

#[test]
fn whether_a_handle_is_taken_is_answered_in_one_place() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect_prod_rs_files(&root.join("src"), &mut files);
    let mut found = Vec::new();
    let mut seen = 0;
    for path in files {
        let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        if rel.split('/').any(|part| part == "tests") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        found.extend(violations(&rel, &text));
        // the home really asks both questions, and the unpack of a plan asks the home
        seen += usize::from(rel == HOME && text.contains("json_each") && text.contains("lower(handle)"));
        seen += usize::from(rel == "src/remap/plan.rs" && text.contains("handles::taken_unless("));
    }
    assert_eq!(found, Vec::<String>::new());
    assert_eq!(seen, 2, "the rule and its caller are where the guard says");
}

#[test]
fn planted_bypass() {
    let plan = "src/remap/plan.rs";
    for planted in [
        r#"const Q: &str = "SELECT m.id FROM member m, json_each(m.handles) h WHERE h.value = ?1";"#,
        r#"fn f() { c.query_row("SELECT 1 FROM member WHERE handles LIKE ?1", [h], g); }"#,
        r#"fn f() { c.query_row("SELECT 1 FROM member WHERE instr(handles, ?1)", [h], g); }"#,
        r#"fn f() { c.prepare_cached("SELECT 1 FROM account WHERE lower(handle) = ?1 LIMIT 1"); }"#,
        // (step 6 fixes review L3)
        r#"fn f() { c.prepare_cached("SELECT 1 FROM account WHERE LOWER( handle ) = ?1"); }"#,
        r#"fn f() { c.prepare_cached("SELECT 1 FROM account WHERE handle = ?1 COLLATE NOCASE"); }"#,
        r#"fn f() { c.prepare_cached("SELECT 1 FROM member m, json_tree(m.handles) h WHERE h.atom = ?1"); }"#,
        r#"fn f() { c.prepare_cached("SELECT 1 FROM member WHERE json_extract(handles, '$[0]') = ?1"); }"#,
    ] {
        assert!(!violations(plan, planted).is_empty(), "accepted {planted}");
        assert_eq!(violations(HOME, planted), Vec::<String>::new());
    }
    // a file that may look an account up may do it as often as it does today, and no more
    for (rel, times) in LOOKUPS {
        let one = r#"fn f() { c.prepare_cached("SELECT id FROM account WHERE lower(handle) = ?1"); }"#;
        assert_eq!(violations(rel, &one.repeat(*times)), Vec::<String>::new(), "{rel}");
        assert!(!violations(rel, &one.repeat(times + 1)).is_empty(), "accepted one more in {rel}");
    }
    for fine in [
        r#"const Q: &str = "SELECT deleted_at, handles, clocks FROM member WHERE id = ?1";"#,
        "// json_each over handles\nfn f() {}",
    ] {
        assert_eq!(violations(plan, fine), Vec::<String>::new(), "{fine}");
    }
}
