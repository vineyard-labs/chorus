//! What an op makes its account need is asked of every op before anything is made of it (D-558, IDENTITY §11.1), on
//! each of the three ways an op is projected. `identity/identity_needs.rs` runs them; two of the ways take only kinds
//! that no capability of this release reads yet, so there only this scan sees that the question is left out.
//! (That nobody else asks is a rule of `access_choke_point.rs`.)

use super::choke_points::{functions_in_the_sources, production_sources, source_root};

/// The function, and the first thing in it that makes something of the op.
const WAYS: &[(&str, &str)] = &[
    ("project_insert", "op::validate("),
    ("after_insert_fronts_later", "identity::after_project("),
    ("rebuild_on", "is_new_message("),
];

#[test]
fn every_way_an_op_is_projected_asks_what_it_needs_first() {
    let functions = functions_in_the_sources(&production_sources(&source_root()));
    for (name, then) in WAYS {
        let (_, _, code, _) = functions
            .iter()
            .find(|(f, n, _, _)| f == "project.rs" && n == name)
            .unwrap_or_else(|| panic!("project.rs: fn {name}"));
        let then = code.find(then).unwrap_or_else(|| panic!("fn {name} has no {then}"));
        assert!(code.find("needs_after(").is_some_and(|asks| asks < then), "fn {name} must call needs_after first");
    }
}
