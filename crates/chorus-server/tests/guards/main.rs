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
mod identity_release_writers;
mod remap_unpack_choke_point;
mod saved_state_choke_point;
mod unit_choke_point;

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
