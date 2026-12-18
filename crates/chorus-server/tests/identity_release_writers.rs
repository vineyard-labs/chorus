fn bypass(source: &str) -> bool {
    let sql = source.to_ascii_lowercase().replace(['"', '\u{60}', '[', ']', '\\'], "");
    let words =
        sql.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').filter(|s| !s.is_empty()).collect::<Vec<_>>();
    words.iter().enumerate().any(|(i, w)| {
        matches!(*w, "identity_release_viewer" | "identity_release_space" | "identity_companion_stage")
            && words[i.saturating_sub(5)..i]
                .iter()
                .rev()
                .take_while(|w| !matches!(**w, "select" | "join"))
                .any(|w| matches!(*w, "into" | "update" | "delete" | "replace"))
    })
}
#[test]
fn journal_has_one_writer() {
    fn walk(dir: &std::path::Path) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path)
            } else if path.extension().is_some_and(|e| e == "rs")
                && path != std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/identity_release.rs")
            {
                assert!(!bypass(&std::fs::read_to_string(&path).unwrap()), "{}", path.display());
            }
        }
    }
    walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
}
#[test]
fn planted_bypass() {
    for sql in [
        "UPDATE OR ABORT main.identity_release_viewer",
        "delete\nfrom identity_companion_stage",
        "INSERT OR REPLACE INTO [identity_release_space]",
    ] {
        assert!(bypass(sql));
    }
}
