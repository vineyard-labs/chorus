//! Consolidated chorus-server `guards` integration test suite.

#[allow(unused_imports)]
#[path = "../common/mod.rs"]
mod common;

mod ancestry_invariants;
mod chat_policy_choke_point;
mod choke_points;
mod condition_choke_point;
mod deps_choke_point;
mod device_read_choke_point;
mod fenced_writes_choke_point;
mod handles_choke_point;
mod held_erase_admission;
mod held_erase_choke_point;
mod held_evidence_choke_point;
mod held_key_choke_point;
mod identity_release_writers;
mod needs_choke_point;
mod remap_share_choke_point;
mod remap_unpack_choke_point;
mod saved_state_choke_point;
mod unit_choke_point;

/// What a scan may leave out: a module of a `#[cfg(test)]` one, and nothing that merely lies in a `tests` folder.
#[test]
fn source_scan_knows_the_modules_of_a_test_module() {
    use common::source_scan::is_external_test_module as test_only;
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for file in ["app/sync/tests.rs", "app/sync/tests/held.rs", "app/sync/tests/held_erase.rs"] {
        assert!(src.join(file).exists() && test_only(&src.join(file)), "{file}");
    }
    for file in ["app/sync.rs", "ingest/erase.rs", "app/tests/x.rs", "ingest/tests/x.rs", "tests/x.rs"] {
        assert!(!test_only(&src.join(file)), "{file}");
    }
}

#[test]
fn source_scan_c_raw_string_is_one_literal() {
    let text = r##"const A: &CStr = cr"\";
const B: &CStr = cr#"\"#;
let x = 1;
"##;
    let lexed = common::source_scan::lex(text);
    assert_eq!(lexed.strings.len(), 2, "{:?}", lexed.strings);
    let at = |n: usize| -> String {
        let (s, e) = lexed.strings[n];
        lexed.chars[s..e].iter().collect()
    };
    assert_eq!(at(0), "\\");
    assert_eq!(at(1), "\\");
    let code: String = lexed.code.iter().collect();
    assert!(code.contains("let x = 1;"), "code after a C raw string must stay code: {code}");
}
