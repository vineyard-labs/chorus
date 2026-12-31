//! D-443 guard for I3x (D-565, D-566, D-567; A14): `remap_share` and `remap_share_reader` are
//! touched only inside `src/remap/share.rs` (and its children), plus the migration in `src/db.rs`
//! and the table declarations in `src/data_locations.rs`.
//!
//! Round 3 adds the `share::names` caller scan to this file.

use std::path::Path;

use crate::common::source_scan::{blank, collect_prod_rs_files, lex, test_module_ranges};

const TABLES: &[&str] = &["remap_share", "remap_share_reader"];

fn contains_table_word(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase().replace(['"', '`', '[', ']', '\\'], "");
    lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').find_map(|w| {
        TABLES.iter().copied().find(|t| *t == w)
    })
}

fn violations(rel: &str, text: &str) -> Vec<String> {
    if rel == "chorus-server/src/remap/share.rs" || rel.starts_with("chorus-server/src/remap/share/") {
        return Vec::new();
    }
    let lexed = lex(text);
    let tests = test_module_ranges(&lexed.code);
    let mut code = lexed.code.clone();
    for (from, to) in &tests {
        blank(&mut code, *from, *to);
    }
    let shipped = |at: usize| !tests.iter().any(|(from, to)| (*from..*to).contains(&at));

    let mut out = Vec::new();
    for (s, e) in &lexed.strings {
        if !shipped(*s) {
            continue;
        }
        let lit: String = lexed.chars[*s..*e].iter().collect();
        let Some(table) = contains_table_word(&lit) else { continue };
        // Allow migration registration in db.rs
        if rel == "chorus-server/src/db.rs"
            && (lit == "0054_remap_share" || lit == "../migrations/0054_remap_share.sql")
        {
            continue;
        }
        // Allow table name declaration in data_locations.rs (`name: "remap_share"`, etc.)
        if rel == "chorus-server/src/data_locations.rs" && (lit == "remap_share" || lit == "remap_share_reader") {
            let line_start = lexed.chars[..*s].iter().rposition(|&c| c == '\n').map_or(0, |i| i + 1);
            let prefix: String = lexed.chars[line_start..*s].iter().collect();
            if prefix.trim_end().trim_end_matches('"').trim_end().ends_with("name:") {
                continue;
            }
        }
        out.push(format!("{rel} references `{table}` in string literal `{lit}` outside remap/share"));
    }

    let code_str: String = code.into_iter().collect();
    if let Some(table) = contains_table_word(&code_str) {
        out.push(format!("{rel} names `{table}` in code outside remap/share"));
    }
    out
}

#[test]
fn remap_share_tables_have_one_owner() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src = manifest.join("src");
    let mut files = Vec::new();
    collect_prod_rs_files(&src, &mut files);
    let mut found = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(manifest.parent().unwrap())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(&path).unwrap();
        found.extend(violations(&rel, &text));
    }
    assert!(found.is_empty(), "remap_share table guard violations:\n{}", found.join("\n"));
}

#[test]
fn planted_bypass_is_caught() {
    let bad_sql = r#"fn sneak(c: &Connection) { c.execute("DELETE FROM remap_share", []).unwrap(); }"#;
    assert!(!violations("chorus-server/src/other.rs", bad_sql).is_empty());

    let bad_reader = r#"fn sneak(c: &Connection) { c.execute("SELECT * FROM remap_share_reader", []).unwrap(); }"#;
    assert!(!violations("chorus-server/src/other.rs", bad_reader).is_empty());

    let bad_registry_sql = r#"const S: &str = "DELETE FROM remap_share WHERE account_id = ?1";"#;
    assert!(!violations("chorus-server/src/data_locations.rs", bad_registry_sql).is_empty());

    let good_registry = r#"Table { name: "remap_share", content: &[], }"#;
    assert!(violations("chorus-server/src/data_locations.rs", good_registry).is_empty());

    let good_owner = r#"fn ok(c: &Connection) { c.execute("SELECT * FROM remap_share", []).unwrap(); }"#;
    assert!(violations("chorus-server/src/remap/share.rs", good_owner).is_empty());
    assert!(violations("chorus-server/src/remap/share/settle.rs", good_owner).is_empty());
}
