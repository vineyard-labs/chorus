fn copied_policy(source: &str) -> bool {
    source.contains("bucket.unassign")
        || source.contains("bucket.*")
        || source.contains("bucket.%")
        || source.contains("fn changes_policy(")
}

// Parking asks the notifier's policy_edit and access::identity's classifier, and keeps no pref list.
fn routes_through_choke_points(source: &str) -> bool {
    source.contains("notifier::policy_edit(")
        && source.contains("identity::changes_config(")
        && !["identity_pref", "pref.*", "'pref.", "follow_ceiling", "fronting_layers"]
            .iter()
            .any(|s| source.contains(s))
}

fn bypass(source: &str) -> bool {
    let sql = source.to_ascii_lowercase().replace(['"', '\u{60}', '[', ']', '\\'], "");
    // Ban references themselves, including consts used in formatted SQL.
    sql.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| matches!(w, "identity_release_viewer" | "identity_release_space" | "identity_companion_stage"))
}
#[test]
fn journal_has_one_writer() {
    fn walk(dir: &std::path::Path) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path)
            } else if path.extension().is_some_and(|e| e == "rs") {
                let source = std::fs::read_to_string(&path).unwrap();
                // access/identity classifies op kinds for cache invalidation.
                if !path.ends_with("src/notifier.rs") && !path.ends_with("src/access/identity.rs") {
                    assert!(!copied_policy(&source), "{}", path.display());
                }
                if path.ends_with("src/identity_release.rs") {
                    assert!(routes_through_choke_points(&source));
                    continue;
                }
                for line in source.lines() {
                    if path.ends_with("src/data_locations.rs") && line.trim().starts_with("name: ") {
                        continue;
                    }
                    assert!(!bypass(line), "{}", path.display());
                }
            }
        }
    }
    walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
}
#[test]
fn planted_bypass() {
    assert!(copied_policy(r#""bucket.unassign" => true"#));
    assert!(copied_policy("kind GLOB 'bucket.*'"));
    let good = "notifier::policy_edit(a) identity::changes_config(b)";
    assert!(routes_through_choke_points(good));
    assert!(!routes_through_choke_points("notifier::policy_edit(a)"));
    assert!(!routes_through_choke_points(&format!("{good} kind GLOB 'pref.*'")));
    assert!(!routes_through_choke_points(&format!("{good} key == \"identity.fronting_layers\"")));
    for sql in [
        "UPDATE OR ABORT main.identity_release_viewer",
        "delete\nfrom identity_companion_stage",
        "INSERT OR REPLACE INTO [identity_release_space]",
        "DROP TABLE IF EXISTS identity_release_space",
        "ALTER TABLE identity_release_viewer RENAME TO other",
        r#"const T: &str = "identity_companion_stage"; format!("DELETE FROM {T}")"#,
    ] {
        assert!(bypass(sql));
    }
}
