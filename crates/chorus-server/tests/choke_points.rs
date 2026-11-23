//! The choke points D-443 (a) names for backups: one restore path, and one place that says what a
//! snapshot contains. These tests read the source they guard; a change that answers either question
//! somewhere else fails here, not at the owner's monthly check.
//!
//! They scan production code only: each file is cut at its first `#[cfg(test)]`, and comment lines
//! are skipped (a doc comment may name what the code must not).

use std::path::{Path, PathBuf};

fn source_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Every `.rs` file under `root`, as (relative path with `/`, production text).
fn production_sources(root: &Path) -> Vec<(String, String)> {
    fn walk(dir: &Path, root: &Path, found: &mut Vec<(String, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                walk(&path, root, found);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                found.push((relative, production_part(&text).to_string()));
            }
        }
    }
    let mut found = Vec::new();
    walk(root, root, &mut found);
    assert!(found.len() > 30, "the source tree was not found under {}", root.display());
    found
}

/// The code before the file's own tests, without comment lines: a literal named in a comment is not
/// a second implementation.
fn production_part(text: &str) -> &str {
    let end = text.find("#[cfg(test)]").unwrap_or(text.len());
    &text[..end]
}

fn code_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            let trimmed = line.trim_start();
            !(trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*'))
        })
        .map(|(index, line)| (index + 1, line))
}

/// `file:line: needle` for every occurrence of `needle` in a file that is not allow-listed.
fn occurrences(files: &[(String, String)], needle: &str, allowed: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for (file, text) in files {
        if allowed.contains(&file.as_str()) {
            continue;
        }
        for (line, code) in code_lines(text) {
            if code.contains(needle) {
                found.push(format!("{file}:{line}: {needle}"));
            }
        }
    }
    found
}

/// H3 (D-443 (a)): a snapshot is restored or checked in exactly one place. A second publication path,
/// or a second copy/verification routine, must be routed through `backup` or deleted.
#[test]
fn the_only_restore_path_is_backup_restore_and_backup_check_restorable() {
    let files = production_sources(&source_root());
    let staging = ["backup.rs", "private_fs.rs", "offsite/fetch.rs"];
    let mut violations = Vec::new();
    for needle in ["Scratch::acquire", ".publish(", "copy_hashed("] {
        violations.extend(occurrences(&files, needle, &staging));
    }
    // The inventory check has one implementation (the free function's call shape); the sanctioned
    // route is `Snapshot::check_inventory`, which the packer and the restore call.
    violations.extend(occurrences(&files, "check_inventory(&", &["backup.rs"]));
    // Only the command line and the owner's fetch may ask for a restore or the restore's checks.
    let callers = ["backup.rs", "main.rs", "offsite/fetch.rs"];
    for needle in ["backup::restore", "backup::check_restorable", "check_restorable("] {
        violations.extend(occurrences(&files, needle, &callers));
    }
    assert!(violations.is_empty(), "a second restore/verify path exists:\n{}", violations.join("\n"));
}

/// A planted second path is caught: the scan above is not vacuous.
#[test]
fn the_restore_scan_catches_a_planted_second_path() {
    let staging = ["backup.rs", "private_fs.rs", "offsite/fetch.rs"];
    let callers = ["backup.rs", "main.rs", "offsite/fetch.rs"];
    let planted = vec![(
        "offsite/other.rs".to_string(),
        "async fn verify(snapshot: &Path) -> anyhow::Result<()> {\n    \
         let scratch = crate::private_fs::Scratch::acquire(parent, name)?;\n    \
         crate::backup::check_restorable(snapshot, &work)?;\n    Ok(())\n}\n"
            .to_string(),
    )];
    let violations = occurrences(&planted, "Scratch::acquire", &staging);
    assert_eq!(violations, vec!["offsite/other.rs:2: Scratch::acquire".to_string()]);
    let violations = occurrences(&planted, "crate::backup::check_restorable", &callers);
    assert_eq!(violations.len(), 1, "{violations:?}");
    // The inventory check's implementation, planted outside its module.
    let inventory = vec![("offsite/other.rs".to_string(), "check_inventory(&database, &mut blobs)?;\n".to_string())];
    assert_eq!(occurrences(&inventory, "check_inventory(&", &["backup.rs"]).len(), 1);
    // The same lines inside the allow-listed module are not a violation.
    let allowed = vec![("backup.rs".to_string(), planted[0].1.clone())];
    assert!(occurrences(&allowed, "Scratch::acquire", &staging).is_empty());
    assert!(occurrences(&allowed, "crate::backup::check_restorable", &callers).is_empty());
}

/// H4 (D-443 (a)): one function in `backup` says what a snapshot contains. The packer, the archive
/// reader, the download's blob count and the health size total must not carry the layout themselves.
#[test]
fn the_snapshot_layout_is_written_down_in_one_module() {
    let files = production_sources(&source_root());
    let mut violations = Vec::new();
    // The snapshot's own member names.
    for needle in ["snapshot/manifest.json", "snapshot/chorus.db"] {
        violations.extend(occurrences(&files, needle, &["backup.rs"]));
    }
    // The pool directory, and the file names. The export bundle has its own `manifest.json` and
    // `blobs/` directory (a different container), and `config` names the live database; neither is
    // a snapshot.
    violations.extend(occurrences(&files, "\"blobs\"", &["backup.rs", "config.rs", "export_job.rs", "import.rs"]));
    violations.extend(occurrences(&files, "\"manifest.json\"", &["backup.rs", "export_job.rs", "import.rs"]));
    violations.extend(occurrences(&files, "\"chorus.db\"", &["backup.rs", "db.rs", "config.rs"]));
    assert!(violations.is_empty(), "the snapshot layout is answered outside backup.rs:\n{}", violations.join("\n"));
}

/// The layout scan is not vacuous: a planted hard-coded layout is caught.
#[test]
fn the_layout_scan_catches_a_planted_copy_of_the_layout() {
    let planted = vec![(
        "offsite/other.rs".to_string(),
        "let db = snapshot.join(\"chorus.db\");\nlet name = \"snapshot/chorus.db\";\n".to_string(),
    )];
    assert_eq!(occurrences(&planted, "\"chorus.db\"", &["backup.rs", "db.rs", "config.rs"]).len(), 1);
    assert_eq!(occurrences(&planted, "snapshot/chorus.db", &["backup.rs"]).len(), 1);
    assert!(occurrences(&planted, "\"chorus.db\"", &["offsite/other.rs"]).is_empty());
}
