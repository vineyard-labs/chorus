//! The choke points D-443 (a) names for backups: one restore path, and one place that says what a
//! snapshot contains. These tests read the source they guard; a change that answers either question
//! somewhere else fails here, not at the owner's monthly check. The same scan guards D-519's one
//! answer to "how does a write transaction begin" (`db::write_immediately`, `db::savepoint`).
//!
//! They scan production code only: comments and `#[cfg(test)]` items/blocks are blanked out while
//! keeping line numbers intact, so a literal named in a comment or unit test does not trigger, while
//! production code anywhere after an inline `#[cfg(test)]` item is still scanned.

use std::path::{Path, PathBuf};

/// The snapshot inventory query (Astra R2-12): written exactly once in production.
const SNAPSHOT_BLOBS_SQL: &str = "FROM blob WHERE is_complete = 1 ORDER BY hash";
const ACQUIRE_ALLOWED: &[&str] = &["backup.rs", "private_fs.rs"];
const PUBLISH_ALLOWED: &[&str] = &["backup.rs", "private_fs.rs"];
const COPY_HASHED_ALLOWED: &[&str] = &["backup.rs"];
const INVENTORY_ALLOWED: &[&str] = &["backup.rs"];
const RESTORE_CALLERS: &[&str] = &["backup.rs", "main.rs"];

// `data_locations.rs` is the D-443 registry itself: it names the backup pool directory as the
// location it declares, which is where the one snapshot layout is read from, not a second copy of it.
const BLOBS_EXACT_ALLOWED: &[&str] = &["backup.rs", "config.rs", "data_locations.rs", "export_job.rs", "import.rs"];
const BLOBS_PREFIX_ALLOWED: &[&str] = &["backup.rs", "export_job.rs", "import.rs"];
const MANIFEST_ALLOWED: &[&str] = &["backup.rs", "export_job.rs", "import.rs"];
const DATABASE_ALLOWED: &[&str] = &["backup.rs", "config.rs"];

pub(super) fn source_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Every `.rs` file under `root`, as (relative path with `/`, production text).
pub(super) fn production_sources(root: &Path) -> Vec<(String, String)> {
    fn walk(dir: &Path, root: &Path, found: &mut Vec<(String, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                walk(&path, root, found);
            } else if path.extension().is_some_and(|extension| extension == "rs")
                && !crate::common::source_scan::is_external_test_module(&path)
            {
                let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                found.push((relative, production_part(&text)));
            }
        }
    }
    let mut found = Vec::new();
    walk(root, root, &mut found);
    assert!(found.len() > 30, "the source tree was not found under {}", root.display());
    found
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn blank_keeping_newlines(chars: &mut [char], from: usize, to: usize) {
    let to = to.min(chars.len());
    for c in chars.iter_mut().take(to).skip(from) {
        if *c != '\n' {
            *c = ' ';
        }
    }
}

fn skip_ws(code: &[char], mut i: usize) -> usize {
    while i < code.len() && code[i].is_whitespace() {
        i += 1;
    }
    i
}

fn starts_with_at(code: &[char], i: usize, word: &str) -> bool {
    if i > code.len() {
        return false;
    }
    let mut rest = code[i..].iter();
    word.chars().all(|w| rest.next() == Some(&w))
}

fn starts_keyword_at(code: &[char], i: usize, word: &str) -> bool {
    let len = word.chars().count();
    starts_with_at(code, i, word)
        && (i == 0 || !is_ident(code[i - 1]))
        && code.get(i + len).is_none_or(|c| !is_ident(*c))
}

fn block_end(code: &[char], open: usize) -> usize {
    let mut depth = 0usize;
    for (k, c) in code.iter().enumerate().skip(open) {
        match c {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return k + 1;
                }
            }
            _ => {}
        }
    }
    code.len()
}

fn bracket_end(code: &[char], open: usize) -> usize {
    let mut depth = 0usize;
    for (k, c) in code.iter().enumerate().skip(open) {
        match c {
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return k + 1;
                }
            }
            _ => {}
        }
    }
    code.len()
}

/// Lex `text` into `(code_only, without_comments)`:
/// - `code_only` blanks comments, string contents, and char literal contents (keeping newlines) so
///   the attribute/block stripper is never fooled by braces, quotes, or `#[cfg(test)]` inside them.
/// - `without_comments` blanks only comments, keeping string literals intact for `occurrences`.
fn lex_comments_and_literals(text: &str) -> (Vec<char>, Vec<char>) {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut code = chars.clone();
    let mut no_comments = chars.clone();
    let mut i = 0;
    while i < n {
        let c = chars[i];
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            let start = i;
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            blank_keeping_newlines(&mut code, start, i);
            blank_keeping_newlines(&mut no_comments, start, i);
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            let start = i;
            let mut depth = 0usize;
            while i < n {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            blank_keeping_newlines(&mut code, start, i);
            blank_keeping_newlines(&mut no_comments, start, i);
            continue;
        }
        // Raw strings: r"…", r#"…"#, br"…", cr"…" (`r` must start the prefix token).
        let starts_token = i == 0
            || !is_ident(chars[i - 1])
            || (matches!(chars[i - 1], 'b' | 'c') && (i < 2 || !is_ident(chars[i - 2])));
        if c == 'r' && starts_token {
            let mut j = i + 1;
            let mut hashes = 0;
            while j < n && chars[j] == '#' {
                hashes += 1;
                j += 1;
            }
            if j < n && chars[j] == '"' {
                let start = j + 1;
                let mut k = start;
                while k < n && !(chars[k] == '"' && (0..hashes).all(|h| chars.get(k + 1 + h) == Some(&'#'))) {
                    k += 1;
                }
                blank_keeping_newlines(&mut code, start, k);
                i = (k + 1 + hashes).min(n);
                continue;
            }
        }
        if c == '"' {
            let start = i + 1;
            let mut k = start;
            while k < n && chars[k] != '"' {
                if chars[k] == '\\' {
                    k += 1;
                }
                k += 1;
            }
            let end = k.min(n);
            blank_keeping_newlines(&mut code, start, end);
            i = (end + 1).min(n);
            continue;
        }
        if c == '\'' {
            // Char literal ('x', '\'', '\n', '{'); anything else is a lifetime.
            if chars.get(i + 1) == Some(&'\\') {
                let mut k = (i + 3).min(n);
                while k < n && chars[k] != '\'' {
                    k += 1;
                }
                blank_keeping_newlines(&mut code, i + 1, k);
                i = (k + 1).min(n);
                continue;
            }
            if chars.get(i + 2) == Some(&'\'') {
                blank_keeping_newlines(&mut code, i + 1, i + 2);
                i += 3;
                continue;
            }
        }
        i += 1;
    }
    (code, no_comments)
}

fn match_cfg_test_attr(code: &[char], start: usize) -> Option<usize> {
    if code.get(start) != Some(&'#') {
        return None;
    }
    let mut i = skip_ws(code, start + 1);
    if code.get(i) != Some(&'[') {
        return None;
    }
    i = skip_ws(code, i + 1);
    if !starts_keyword_at(code, i, "cfg") {
        return None;
    }
    i = skip_ws(code, i + 3);
    if code.get(i) != Some(&'(') {
        return None;
    }
    i = skip_ws(code, i + 1);
    if !starts_keyword_at(code, i, "test") {
        return None;
    }
    i = skip_ws(code, i + 4);
    if code.get(i) != Some(&')') {
        return None;
    }
    i = skip_ws(code, i + 1);
    (code.get(i) == Some(&']')).then_some(i + 1)
}

fn cfg_test_item_end(code: &[char], after_attr: usize) -> usize {
    let mut j = skip_ws(code, after_attr);
    // Skip any further attributes attached to the same item (`#[allow(...)]`, etc.).
    while j < code.len() && code[j] == '#' {
        let next = skip_ws(code, j + 1);
        if code.get(next) == Some(&'[') {
            j = skip_ws(code, bracket_end(code, next));
        } else {
            break;
        }
    }
    // Skip optional visibility (`pub` / `pub(...)`) to tell `use a::{b, c};` apart from blocks.
    let mut head = j;
    if starts_keyword_at(code, head, "pub") {
        head += 3;
        if code.get(head) == Some(&'(') {
            let mut paren = 1usize;
            head += 1;
            while head < code.len() && paren > 0 {
                match code[head] {
                    '(' => paren += 1,
                    ')' => paren -= 1,
                    _ => {}
                }
                head += 1;
            }
        }
        head = skip_ws(code, head);
    }
    let is_use_item = starts_keyword_at(code, head, "use");

    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut k = j;
    while k < code.len() {
        match code[k] {
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            ';' if paren_depth == 0 && bracket_depth == 0 => return k + 1,
            '{' if paren_depth == 0 && bracket_depth == 0 => {
                let end = block_end(code, k);
                if is_use_item {
                    k = end;
                    continue;
                }
                let next = skip_ws(code, end);
                if code.get(next) == Some(&';') {
                    return next + 1;
                }
                if starts_keyword_at(code, next, "else") {
                    k = next + 4;
                    continue;
                }
                return end;
            }
            _ => {}
        }
        k += 1;
    }
    code.len()
}

/// Remove comments and every single item/block annotated with `#[cfg(test)]`, keeping line numbers
/// intact with blank lines so production code after an inline `#[cfg(test)]` is still scanned.
fn production_part(text: &str) -> String {
    let (code, mut out) = lex_comments_and_literals(text);
    let mut i = 0;
    while i < code.len() {
        if let Some(after_attr) = match_cfg_test_attr(&code, i) {
            let end = cfg_test_item_end(&code, after_attr);
            blank_keeping_newlines(&mut out, i, end);
            i = end;
            continue;
        }
        i += 1;
    }
    out.into_iter().collect()
}

fn code_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines().enumerate().map(|(index, line)| (index + 1, line))
}

/// `file:line: needle` for every occurrence of `needle` in a file that is not allow-listed.
pub(super) fn occurrences(files: &[(String, String)], needle: &str, allowed: &[&str]) -> Vec<String> {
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

#[test]
fn only_access_notices_writes_the_notice_log_and_builds_access_frames() {
    let files = production_sources(&source_root());
    for needle in ["INSERT INTO access_notice", "UPDATE access_notice", "Frame::Access {"] {
        let found = occurrences(&files, needle, &["access/notices.rs"]);
        assert!(found.is_empty(), "{found:?}");
    }
}

/// H3 (D-443 (a)): a snapshot is restored or checked in exactly one place. A second publication path,
/// or a second copy/verification routine, must be routed through `backup` or deleted.
#[test]
fn the_only_restore_path_is_backup_restore_and_backup_check_restorable() {
    let files = production_sources(&source_root());
    let mut violations = Vec::new();
    violations.extend(occurrences(&files, "Scratch::create", ACQUIRE_ALLOWED));
    violations.extend(occurrences(&files, ".publish(", PUBLISH_ALLOWED));
    violations.extend(occurrences(&files, "copy_hashed(", COPY_HASHED_ALLOWED));
    violations.extend(occurrences(&files, "check_inventory(", INVENTORY_ALLOWED));
    // Only the command line and the owner's fetch may ask for a restore or the restore's checks.
    for needle in ["backup::restore", "backup::check_restorable", "check_restorable("] {
        violations.extend(occurrences(&files, needle, RESTORE_CALLERS));
    }
    assert!(violations.is_empty(), "a second restore/verify path exists:\n{}", violations.join("\n"));
}

/// A planted second path is caught: the scan above is not vacuous.
#[test]
fn the_restore_scan_catches_a_planted_second_path() {
    let planted = vec![(
        "other/verify.rs".to_string(),
        "async fn verify(snapshot: &Path) -> anyhow::Result<()> {\n    \
         let scratch = crate::private_fs::Scratch::create(parent)?;\n    \
         crate::backup::check_restorable(snapshot, &work)?;\n    Ok(())\n}\n"
            .to_string(),
    )];
    let violations = occurrences(&planted, "Scratch::create", ACQUIRE_ALLOWED);
    assert_eq!(violations, vec!["other/verify.rs:2: Scratch::create".to_string()]);
    let violations = occurrences(&planted, "crate::backup::check_restorable", RESTORE_CALLERS);
    assert_eq!(violations.len(), 1, "{violations:?}");
    // A planted direct publication inside other/fetch.rs must be caught: only backup.rs and
    // private_fs.rs may call `.publish(`.
    let fetch_publish = vec![("other/fetch.rs".to_string(), "scratch.publish(&target)?;\n".to_string())];
    assert_eq!(
        occurrences(&fetch_publish, ".publish(", PUBLISH_ALLOWED),
        vec!["other/fetch.rs:1: .publish(".to_string()]
    );
    // Both the implementation form (`check_inventory(&...`) and the method form
    // (`snapshot.check_inventory()`) planted outside their allow-list are caught.
    let inventory = vec![(
        "other/verify.rs".to_string(),
        "check_inventory(&database, &mut blobs)?;\nsnapshot.check_inventory()?;\n".to_string(),
    )];
    assert_eq!(occurrences(&inventory, "check_inventory(", INVENTORY_ALLOWED).len(), 2);
    // The same lines inside the allow-listed module are not a violation.
    let allowed = vec![("backup.rs".to_string(), planted[0].1.clone())];
    assert!(occurrences(&allowed, "Scratch::create", ACQUIRE_ALLOWED).is_empty());
    assert!(occurrences(&allowed, "crate::backup::check_restorable", RESTORE_CALLERS).is_empty());
}

#[test]
fn the_choke_point_scan_reads_production_code_after_inline_cfg_test() {
    let source = concat!(
        "#[cfg(test)]\n",
        "use std::io::Read;\n",
        "fn sneaky() { crate::backup::restore(a, b); let _ = \"blobs/\"; }\n",
        "#[cfg(test)]\n",
        "use std::io::{Seek, Write};\n",
        "#[cfg(test)]\n",
        "pub(crate) mod test_hooks {\n",
        "    fn ignored() {\n",
        "        let _ = '\\'';\n",
        "        let _ = \"}\";\n",
        "        crate::backup::restore(a, b);\n",
        "    }\n",
        "}\n",
        "#[cfg(test)]\n",
        "fn helper(x: [u8; 4]) {\n",
        "    if x[0] == 0 { let _ = \"blobs/\"; } else { crate::backup::restore(a, b); }\n",
        "}\n",
        "// #[cfg(test)] comment must not disable scanning\n",
        "fn also_sneaky() { crate::backup::restore(c, d); }\n",
    );
    let files = vec![("other/verify.rs".to_string(), production_part(source))];
    assert_eq!(
        occurrences(&files, "backup::restore", RESTORE_CALLERS),
        vec!["other/verify.rs:3: backup::restore".to_string(), "other/verify.rs:19: backup::restore".to_string(),]
    );
    assert_eq!(occurrences(&files, "\"blobs/", BLOBS_PREFIX_ALLOWED), vec!["other/verify.rs:3: \"blobs/".to_string()]);
}

#[test]
fn the_choke_point_scan_reads_star_prefixed_lines_while_ignoring_block_comments() {
    let source = concat!(
        "/*\n",
        " * crate::backup::restore(commented, out);\n",
        " * \"blobs/commented\";\n",
        " */\n",
        "fn deref_restore(slot: &mut fn()) {\n",
        "    *slot = || { crate::backup::restore(a, b); };\n",
        "}\n",
    );
    let files = vec![("other/verify.rs".to_string(), production_part(source))];
    assert_eq!(
        occurrences(&files, "backup::restore", RESTORE_CALLERS),
        vec!["other/verify.rs:6: backup::restore".to_string()],
    );
    assert!(occurrences(&files, "\"blobs/", BLOBS_PREFIX_ALLOWED).is_empty());
}

/// H4 (D-443 (a)): one module in `backup` says what a snapshot contains. The writer, the restore,
/// the check, the download's blob count and the health size total must not carry the layout
/// themselves. (The archive member names the parked offsite packer used are gone with D-466.)
#[test]
fn the_snapshot_layout_is_written_down_in_one_module() {
    let files = production_sources(&source_root());
    let mut violations = Vec::new();
    // The pool directory, and the file names. The export bundle has its own `manifest.json` and
    // `blobs/` directory (a different container), and `config` names the live database; neither is
    // a snapshot.
    violations.extend(occurrences(&files, "\"blobs\"", BLOBS_EXACT_ALLOWED));
    violations.extend(occurrences(&files, "\"blobs/", BLOBS_PREFIX_ALLOWED));
    violations.extend(occurrences(&files, "\"manifest.json\"", MANIFEST_ALLOWED));
    violations.extend(occurrences(&files, "\"chorus.db\"", DATABASE_ALLOWED));
    assert!(violations.is_empty(), "the snapshot layout is answered outside backup.rs:\n{}", violations.join("\n"));
}

/// Astra R2-12 (D-443): which attachments a snapshot holds is one SQL statement, written once in
/// the whole production tree (`backup::snapshot_blobs`, which the writer and the inventory check
/// share), and the shard layout of a blob name (`[..2]`/`[2..4]` of its hash) is spelled only by
/// `blobs::blob_shards`.
#[test]
fn snapshot_eligibility_and_shard_names_are_answered_once() {
    let files = production_sources(&source_root());
    let inventory = occurrences(&files, SNAPSHOT_BLOBS_SQL, &[]);
    assert_eq!(inventory.len(), 1, "the snapshot's attachment inventory is written more than once: {inventory:?}");
    assert!(inventory[0].starts_with("backup.rs:"), "{inventory:?}");
    let shards = occurrences(&files, "[2..4]", &["blobs.rs"]);
    assert!(shards.is_empty(), "a blob's shard layout is spelled outside blobs::blob_shards:\n{}", shards.join("\n"));
}

/// Round 7 findings 1-3, round 4 finding 4, round 5 rule 4 (D-443 (a)): "would a restore accept this
/// snapshot" has one answer, `check_restorable`, which runs restore's own staged path - the manifest
/// checksum, every attachment's bytes, SQLite's integrity, the migration and the projection rebuild.
/// Rotation kept a partial copy of it (`database_is_restorable`: a database copy, integrity,
/// migration and rebuild, but never the checksum or a pool member) and so could certify a snapshot
/// every restore refuses.
///
/// The allow-list is a list of (file, function) pairs, not names: a `fn take` in another module is a
/// second path. The pattern covers every primitive a verifier is built from - an inventory, a hashed
/// copy, an integrity check, a migration, a rebuild comparison or a verification copy - with no
/// separate "this is a snapshot" spelling required: a verifier that takes the database path directly
/// is caught too. The marker that makes a snapshot count is scanned the same way (the constant, or
/// the file's name as a literal): one writer, one reader.
#[test]
fn a_snapshot_is_verified_through_the_restore_path_only() {
    let files = production_sources(&source_root());
    let found = functions_in_the_sources(&files);
    // the scan reads real functions: the restore's own staged path matches the pattern, so the scan
    // is not vacuous (`take` publishes its answer and calls no primitive itself)
    assert!(
        found
            .iter()
            .any(|(f, n, body, literals)| f == "backup.rs" && n == "stage" && verifies_a_snapshot(body, literals)),
        "the scan did not find backup.rs: fn stage verifying a snapshot, so it would not catch a copy of it"
    );
    let violations = offenders(&found, VERIFY_ALLOWED, verifies_a_snapshot);
    assert!(
        violations.is_empty(),
        "a snapshot's database is verified outside the restore path (call \
         backup::check_restorable instead of re-deriving its checks):\n{}",
        violations.join("\n")
    );
    // SQLite's integrity check on the live database, and migrating a database that is not a
    // snapshot (start, an export copy, a rebuild target, seed data), have genuine non-snapshot
    // callers; each is allow-listed by pair
    let integrity = offenders(&found, INTEGRITY_ALLOWED, checks_integrity);
    assert!(
        integrity.is_empty(),
        "a database's integrity is checked outside the restore path:\n{}",
        integrity.join("\n")
    );
    let migrated = offenders(&found, MIGRATE_ALLOWED, migrates_a_database);
    assert!(
        migrated.is_empty(),
        "a snapshot's database is migrated outside the restore path:\n{}",
        migrated.join("\n")
    );
    // and the marker that makes a snapshot count is written and read in that one place too
    for (file, name) in MARKER_ALLOWED {
        assert!(
            found.iter().any(|(f, n, body, literals)| f == file && n == name && touches_a_marker(body, literals)),
            "the scan did not find {file}: fn {name} writing or reading the marker, so it would not catch a copy"
        );
    }
    let violations = offenders(&found, MARKER_ALLOWED, touches_a_marker);
    assert!(
        violations.is_empty(),
        "a snapshot's verified marker is written or read outside its one writer and reader (a \
         snapshot then counts without the restore's check):\n{}",
        violations.join("\n")
    );
    // D7 r12 Astra L11: only `check_restorable` may invoke `write_marker` directly
    for (file, name) in WRITE_MARKER_ALLOWED {
        assert!(
            found.iter().any(|(f, n, body, literals)| f == file && n == name && writes_a_marker(body, literals)),
            "the scan did not find {file}: fn {name} calling write_marker"
        );
    }
    let write_violations = offenders(&found, WRITE_MARKER_ALLOWED, writes_a_marker);
    assert!(
        write_violations.is_empty(),
        "write_marker is called outside backup::check_restorable:\n{}",
        write_violations.join("\n")
    );
}

/// The scan above is not vacuous: the verifier this round deleted, planted in another module, is
/// caught, and the restore's own path is not.
#[test]
fn the_snapshot_verification_scan_catches_a_planted_partial_verifier() {
    let planted = "fn rotation_certifies(snapshot: &Path, work: &Path) -> bool {\n    \
                   let copy = work.join(\"verify.db\");\n    \
                   if fs::copy(snapshot.join(DATABASE_NAME), &copy).is_err() {\n        \
                   return false;\n    }\n    \
                   let Ok(mut conn) = db::open(&copy) else { return false };\n    \
                   db::migrate(&mut conn).is_ok() && verify_rebuild(&copy).is_ok()\n}\n";
    let found = functions_in_the_sources(&[("other/verify.rs".to_string(), planted.to_string())]);
    assert!(
        found
            .iter()
            .any(|(_, name, body, literals)| name == "rotation_certifies" && verifies_a_snapshot(body, literals)),
        "the planted partial verifier was not recognised: {found:?}"
    );
    assert_eq!(
        offenders(&found, VERIFY_ALLOWED, verifies_a_snapshot),
        vec!["other/verify.rs: fn rotation_certifies".to_string()]
    );
    let allowed = "fn stage(from: &Path, parent: &Path) -> anyhow::Result<()> {\n    \
                   let database = parent.join(DATABASE_NAME);\n    \
                   verify_rebuild(&database)\n}\n";
    let found = functions_in_the_sources(&[("backup.rs".to_string(), allowed.to_string())]);
    assert!(
        found.iter().any(|(_, name, body, literals)| name == "stage" && verifies_a_snapshot(body, literals)),
        "the restore's own staging path is the pattern too, so it has to be allowed: {found:?}"
    );
    assert!(offenders(&found, VERIFY_ALLOWED, verifies_a_snapshot).is_empty());
}

/// Round 4 finding 4: the scan is by (file, function) and covers every primitive, so the ways a
/// second verifier or a second marker writer is written are all caught.
#[test]
fn the_snapshot_scan_catches_a_renamed_verifier_a_rebuild_comparison_and_a_second_marker_writer() {
    // the writer's own name, in another module: allowed by the pair, never by the name
    let out_of_module = [(
        "other/verify.rs".to_string(),
        "fn take(snapshot: &Path, work: &Path) -> bool {\n    \
         let database = snapshot.join(DATABASE_NAME);\n    \
         verify_rebuild(&database).is_ok()\n}\n"
            .to_string(),
    )];
    assert_eq!(
        offenders(&functions_in_the_sources(&out_of_module), VERIFY_ALLOWED, verifies_a_snapshot),
        vec!["other/verify.rs: fn take".to_string()]
    );

    // the snapshot's accessor with the rebuild comparison: neither the literal name nor the three
    // spellings the old scan knew
    let accessor = [(
        "other/verify.rs".to_string(),
        "fn certifies(snapshot: &Snapshot, staged: &Path) -> bool {\n    \
         compare_rebuild(staged, &snapshot.database_path()).is_ok()\n}\n"
            .to_string(),
    )];
    assert_eq!(
        offenders(&functions_in_the_sources(&accessor), VERIFY_ALLOWED, verifies_a_snapshot),
        vec!["other/verify.rs: fn certifies".to_string()]
    );

    // an inventory walk and a direct integrity check are the same question spelled differently
    let inventory = [(
        "other/verify.rs".to_string(),
        "fn counts(snapshot: &Snapshot) -> bool {\n    \
         let copy = snapshot.database_path();\n    \
         check_inventory(&copy, &mut []).is_ok()\n}\n"
            .to_string(),
    )];
    assert_eq!(
        offenders(&functions_in_the_sources(&inventory), VERIFY_ALLOWED, verifies_a_snapshot),
        vec!["other/verify.rs: fn counts".to_string()]
    );
    let integrity = [(
        "other/verify.rs".to_string(),
        "fn healthy(snapshot: &Path) -> bool {\n    \
         let mut conn = db::open(&snapshot.join(DATABASE_NAME)).unwrap();\n    \
         conn.query_row(\"PRAGMA integrity_check\", [], |r| r.get::<_, String>(0)).is_ok()\n}\n"
            .to_string(),
    )];
    assert_eq!(
        offenders(&functions_in_the_sources(&integrity), INTEGRITY_ALLOWED, checks_integrity),
        vec!["other/verify.rs: fn healthy".to_string()]
    );

    // a second marker writer would make a snapshot count without the restore's check
    let marker = [(
        "other/verify.rs".to_string(),
        "fn trust(snapshot: &Path) {\n    \
         std::fs::write(snapshot.join(VERIFIED), b\"{}\").unwrap();\n}\n"
            .to_string(),
    )];
    assert_eq!(
        offenders(&functions_in_the_sources(&marker), MARKER_ALLOWED, touches_a_marker),
        vec!["other/verify.rs: fn trust".to_string()]
    );

    // round 5 rule 4: a verifier that takes the database path directly, with no snapshot spelling
    // at all - the old scan required one and missed this
    let bare = [(
        "other/verify.rs".to_string(),
        "fn certifies(database: &Path) -> bool {\n    verify_rebuild(database).is_ok()\n}\n".to_string(),
    )];
    assert_eq!(
        offenders(&functions_in_the_sources(&bare), VERIFY_ALLOWED, verifies_a_snapshot),
        vec!["other/verify.rs: fn certifies".to_string()]
    );

    // ... and a marker writer that spells the file name instead of the constant
    let literal = [(
        "other/verify.rs".to_string(),
        "fn trust(snapshot: &Path) {\n    \
         std::fs::write(snapshot.join(\"verified.json\"), b\"{}\").unwrap();\n}\n"
            .to_string(),
    )];
    assert_eq!(
        offenders(&functions_in_the_sources(&literal), MARKER_ALLOWED, touches_a_marker),
        vec!["other/verify.rs: fn trust".to_string()]
    );

    // D7 r12 Astra L11: calling `write_marker` directly skips verification without naming VERIFIED
    let direct_writer = [(
        "backup.rs".to_string(),
        "fn certify_blind(snapshot: &Path, checked: &str) {\n    \
         write_marker(snapshot, checked).unwrap();\n}\n"
            .to_string(),
    )];
    assert_eq!(
        offenders(&functions_in_the_sources(&direct_writer), WRITE_MARKER_ALLOWED, writes_a_marker),
        vec!["backup.rs: fn certify_blind".to_string()]
    );

    // the real writer and reader are not offenders
    let real = [(
        "backup.rs".to_string(),
        "fn marker_digest(snapshot: &Path) -> Option<String> {\n    \
         let path = snapshot.join(VERIFIED);\n    \
         None\n}\n"
            .to_string(),
    )];
    assert!(offenders(&functions_in_the_sources(&real), MARKER_ALLOWED, touches_a_marker).is_empty());
}

/// The (file, function) pairs that may verify a snapshot: restore's own staging path, the rebuild
/// comparison it calls, and `link_or_copy` which stream-hashes when copying a live blob into a
/// staged snapshot. A pair, so no other module can answer with a function of the same name.
const VERIFY_ALLOWED: &[(&str, &str)] = &[
    ("backup.rs", "stage"),
    ("backup.rs", "stage_database"),
    ("backup.rs", "link_or_copy"),
    ("backup.rs", "verify_rebuild"),
];

/// The (file, function) pairs that may migrate a database: the snapshot's staged copy (`stage`), and
/// the genuine non-snapshot migrators - the live file at start, an export copy, a rebuild target and
/// seed data. They spell `db::migrate` like the restore path but answer no restore question; every
/// other verification primitive is still rejected in them by [`VERIFY_ALLOWED`]'s scan.
const MIGRATE_ALLOWED: &[(&str, &str)] = &[
    ("backup.rs", "stage"),
    ("lib.rs", "open_and_migrate"),
    ("project.rs", "rebuild_swap_timed"),
    ("seed.rs", "run"),
    ("seed_demo.rs", "run"),
    ("exports.rs", "sqlite_copy_in"),
];

/// The (file, function) pairs that may run SQLite's integrity check: the snapshot's staged copy, and
/// the operator's `chorus-server check`, which checks the live database (not a snapshot).
const INTEGRITY_ALLOWED: &[(&str, &str)] = &[("backup.rs", "stage"), ("main.rs", "main")];

/// The (file, function) pairs that may write, clear, or read a snapshot's verified marker: the one
/// writer (`write_marker`) and one clearer (`clear_marker`) `check_restorable` calls, and the one
/// reader (`marker_digest`).
const MARKER_ALLOWED: &[(&str, &str)] =
    &[("backup.rs", "write_marker"), ("backup.rs", "clear_marker"), ("backup.rs", "marker_digest")];

/// Only the shared check may invoke the marker writer after passing all restore checks.
const WRITE_MARKER_ALLOWED: &[(&str, &str)] = &[("backup.rs", "check_snapshot")];

/// Every function that matches `matches` and is not one of the allowed pairs, as `file: fn name`.
fn offenders(
    found: &[(String, String, String, String)],
    allowed: &[(&str, &str)],
    matches: impl Fn(&str, &str) -> bool,
) -> Vec<String> {
    let mut out: Vec<String> = found
        .iter()
        .filter(|(file, name, _, _)| !allowed.iter().any(|(f, n)| f == file && n == name))
        .filter(|(_, _, body, literals)| matches(body, literals))
        .map(|(file, name, _, _)| format!("{file}: fn {name}"))
        .collect();
    out.sort();
    out
}

/// A function that calls one of the restore's verification primitives, however it reaches the
/// database: an inventory, a hashed copy, a rebuild comparison or a verification copy. No separate
/// "this is a snapshot" spelling is required - a verifier that takes the database path directly is
/// exactly the bypass this scan must catch (round 5 rule 4). SQLite's integrity check and a
/// migration are the same question spelled differently; they have genuine non-snapshot callers and
/// are scanned against their own pair lists ([`INTEGRITY_ALLOWED`], [`MIGRATE_ALLOWED`]).
fn verifies_a_snapshot(body: &str, _literals: &str) -> bool {
    const CHECKED: &[&str] =
        &["check_inventory(", "copy_hashed(", "stage_database(", "compare_rebuild(", "verify_rebuild("];
    CHECKED.iter().any(|check| body.contains(check))
}

/// A function that runs SQLite's integrity check (the SQL is a string, so it is looked for in
/// `literals`, the same body with its string contents intact).
fn checks_integrity(_body: &str, literals: &str) -> bool {
    literals.contains("PRAGMA integrity_check")
}

/// A function that migrates a database.
fn migrates_a_database(body: &str, _literals: &str) -> bool {
    body.contains("db::migrate(")
}

/// A function that writes or reads a snapshot's verified marker: by the constant this code uses, or
/// by either spelling of the file on disk. The literal form is what a second writer uses when it
/// never names the constant (round 5 rule 4).
fn touches_a_marker(body: &str, literals: &str) -> bool {
    body.contains("VERIFIED") || literals.contains("verified.json") || literals.contains(".verified-part-")
}

/// True when a function directly calls `write_marker(...)`.
fn writes_a_marker(body: &str, _literals: &str) -> bool {
    let b: Vec<char> = body.chars().collect();
    let needle: Vec<char> = "write_marker".chars().collect();
    let mut i = 0;
    while i + needle.len() < b.len() {
        let starts_ident = i == 0 || !is_ident(b[i - 1]);
        if starts_ident && b[i..i + needle.len()] == needle[..] {
            let j = skip_ws(&b, i + needle.len());
            if j < b.len() && b[j] == '(' {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Every function with a body in these (production) sources, as `(file, name, code, literals)`: the
/// body with comments and string contents blanked (for braces and identifiers), and the same body
/// with only comments blanked (so an SQL string is still readable). A declaration (`fn f();`) has no
/// body and is skipped; a function's own body ends at its closing brace.
pub(super) fn functions_in_the_sources(files: &[(String, String)]) -> Vec<(String, String, String, String)> {
    let mut found = Vec::new();
    for (file, source) in files {
        // comments are already blanked; blank the string contents too so a brace or an `fn` inside a
        // literal cannot move a body's end
        let (code, literals) = lex_comments_and_literals(source);
        let mut i = 0;
        while i < code.len() {
            if !starts_keyword_at(&code, i, "fn") {
                i += 1;
                continue;
            }
            let mut j = skip_ws(&code, i + 2);
            let start = j;
            while j < code.len() && is_ident(code[j]) {
                j += 1;
            }
            if start == j {
                i += 2;
                continue;
            }
            let name: String = code[start..j].iter().collect();
            let mut depth = 0i32;
            let mut open = None;
            while j < code.len() {
                match code[j] {
                    '(' | '[' => depth += 1,
                    ')' | ']' => depth -= 1,
                    ';' if depth == 0 => break,
                    '{' if depth == 0 => {
                        open = Some(j);
                        break;
                    }
                    _ => {}
                }
                j += 1;
            }
            let Some(open) = open else {
                i += 2;
                continue;
            };
            let end = block_end(&code, open);
            found.push((file.clone(), name, code[open..end].iter().collect(), literals[open..end].iter().collect()));
            i = end;
        }
    }
    found
}

/// The scan above is not vacuous: a second copy of the inventory SQL, even inside backup.rs, and a
/// re-spelled shard check are caught.
#[test]
fn the_eligibility_scan_catches_a_second_copy() {
    let planted = vec![(
        "backup.rs".to_string(),
        format!(
            "fn a(c: &Connection) {{ c.prepare(\"{SNAPSHOT_BLOBS_SQL}\"); }}\n\
             fn b(c: &Connection) {{ c.prepare(\"{SNAPSHOT_BLOBS_SQL}\"); }}\n\
             fn c(h: &str, p: &[&str]) -> bool {{ &h[2..4] == p[2] }}\n"
        ),
    )];
    assert_eq!(occurrences(&planted, SNAPSHOT_BLOBS_SQL, &[]).len(), 2);
    assert_eq!(occurrences(&planted, "[2..4]", &["blobs.rs"]), vec!["backup.rs:3: [2..4]".to_string()]);
}

/// The layout scan is not vacuous: a planted hard-coded layout is caught.
#[test]
fn the_layout_scan_catches_a_planted_copy_of_the_layout() {
    let planted = vec![(
        "other/verify.rs".to_string(),
        "let db = snapshot.join(\"chorus.db\");\nlet name = \"snapshot/chorus.db\";\nlet blob = \"blobs/ab/cd/ef\";\n"
            .to_string(),
    )];
    assert_eq!(occurrences(&planted, "\"chorus.db\"", DATABASE_ALLOWED).len(), 1);
    assert_eq!(occurrences(&planted, "snapshot/chorus.db", &["backup.rs"]).len(), 1);
    assert_eq!(occurrences(&planted, "\"blobs/", BLOBS_PREFIX_ALLOWED).len(), 1);
    assert!(occurrences(&planted, "\"chorus.db\"", &["other/verify.rs"]).is_empty());
}

/// The (file, function) pairs in `backup.rs` that may call `remove_dir_all`:
/// - `remove_doomed` deletes a published snapshot after `may_delete` approves it and after renaming
///   it to `.deleting-<name>` (D-466, D-515).
/// - `take` cleans up its own `.staging-<name>` directory on failure or retry.
/// - `remove_entry` is called only by `BackupDir::sweep` for transient (`.staging-*`, `.deleting-*`),
///   obsolete, or abandoned scratch entries — never for published `chorus-*` snapshots.
const BACKUP_REMOVE_DIR_ALLOWED: &[(&str, &str)] =
    &[("backup.rs", "remove_doomed"), ("backup.rs", "take"), ("backup.rs", "remove_entry")];

/// D-443 / D-466 / D-515: "may this snapshot be deleted" has one answer, `backup::may_delete`
/// (a verified keeper newer than it passes the restore's check), and the one way to delete a
/// published snapshot goes through it: `remove_doomed` asks `may_delete` before renaming to
/// `.deleting-*` and calling `remove_dir_all`, `remove_entry` is only called by `sweep` after
/// filtering for transient/obsolete/scratch entries, and no other function in `backup.rs` calls
/// `remove_dir_all`.
#[test]
fn a_snapshot_is_deleted_only_after_may_delete_says_so() {
    let files = production_sources(&source_root());
    let found = functions_in_the_sources(&files);
    assert!(
        found.iter().any(|(f, n, body, _)| f == "backup.rs"
            && n == "remove_doomed"
            && body.find("may_delete(").is_some_and(|ask| body.find("remove_dir_all(").is_some_and(|rm| ask < rm))
            && body.find("may_delete(").is_some_and(|ask| body.find("fs::rename(").is_some_and(|mv| ask < mv))),
        "backup.rs: fn remove_doomed must ask may_delete before renaming or removing a snapshot"
    );
    assert!(
        found.iter().any(|(f, n, body, _)| f == "backup.rs"
            && n == "sweep"
            && body
                .find("is_transient_name(")
                .is_some_and(|check| body.find("remove_entry(").is_some_and(|rm| check < rm))),
        "backup.rs: fn sweep must classify entries before calling remove_entry"
    );
    let backup_fns: Vec<_> = found.iter().filter(|(f, _, _, _)| f == "backup.rs").cloned().collect();
    let remove_entry_callers =
        offenders(&backup_fns, &[("backup.rs", "sweep")], |body, _| body.contains("remove_entry("));
    assert!(
        remove_entry_callers.is_empty(),
        "remove_entry is called outside BackupDir::sweep:\n{}",
        remove_entry_callers.join("\n")
    );
    let raw_deletes = offenders(&backup_fns, BACKUP_REMOVE_DIR_ALLOWED, |body, _| body.contains("remove_dir_all("));
    assert!(
        raw_deletes.is_empty(),
        "backup.rs deletes a directory with remove_dir_all outside the allowed choke points:\n{}",
        raw_deletes.join("\n")
    );
    // The scan is not vacuous: a planted second deleter inside backup.rs is caught.
    let planted = [(
        "backup.rs".to_string(),
        "fn prune(published: &Path) {\n    fs::remove_dir_all(published).unwrap();\n}\n".to_string(),
    )];
    assert_eq!(
        offenders(&functions_in_the_sources(&planted), BACKUP_REMOVE_DIR_ALLOWED, |body, _| body
            .contains("remove_dir_all(")),
        vec!["backup.rs: fn prune".to_string()]
    );
}

/// The one module that owns `"may this command open the live database"` (`open_live_existing`).
const CLI_OPEN_MODULE_ALLOWED: &[&str] = &["lib.rs"];
const CLI_OPEN_FN_ALLOWED: &[(&str, &str)] = &[("lib.rs", "open_live_existing")];
const SET_ASIDE_CALLER_ALLOWED: &[(&str, &str)] = &[
    ("lib.rs", "open_live_existing"),
    ("lib.rs", "may_use_data"),
    ("project.rs", "archived_set_aside_copies"),
    ("project.rs", "recover_set_aside"),
    ("project.rs", "rebuild_swap_timed"),
];
const OPEN_EXISTING_FN_ALLOWED: &[(&str, &str)] = &[("lib.rs", "open_live_existing"), ("lib.rs", "open_and_migrate")];

/// D-443 (D7 r7 L3): `"may this command open the live database"` is answered in one place,
/// `chorus_server::open_live_existing` in `lib.rs`. `check`, `backup`, `export`, `purge`, and
/// `open_and_migrate` (`open_for_cli`) all route through it; no other site in production code
/// may re-derive the leftover `chorus.db.before-rebuild`, missing/schema-0, or `projection_version`
/// open gate.
#[test]
fn cli_live_database_open_has_one_choke_point() {
    let files = production_sources(&source_root());
    let found = functions_in_the_sources(&files);

    assert!(
        found.iter().any(|(f, n, body, _)| f == "lib.rs"
            && n == "open_live_existing"
            && body.contains("set_aside_path(")
            && body.contains("db::open_existing(")
            && body.contains("schema_version(")
            && body.contains("projection_version(")
            && body.contains("NEEDS_REBUILD_MESSAGE")),
        "lib.rs: fn open_live_existing must own all four CLI live-DB open checks"
    );
    assert!(
        found
            .iter()
            .any(|(f, n, body, _)| f == "lib.rs" && n == "open_and_migrate" && body.contains("open_live_existing(")),
        "lib.rs: fn open_and_migrate must route lock-less opens through open_live_existing"
    );

    let mut violations = Vec::new();
    violations.extend(occurrences(&files, "db::open_existing(", CLI_OPEN_MODULE_ALLOWED));
    violations.extend(occurrences(&files, "open_existing(", &["db.rs", "lib.rs"]));
    violations.extend(occurrences(&files, "set_aside_path(", &["lib.rs", "project.rs"]));
    violations.extend(occurrences(&files, "NEEDS_REBUILD_MESSAGE", &["lib.rs", "project.rs"]));
    violations.extend(occurrences(&files, "ensure_current_projection_version", &[]));
    assert!(
        violations.is_empty(),
        "a second site re-derives the CLI live-DB open gate outside lib.rs:\n{}",
        violations.join("\n")
    );

    // Every CLI subcommand in main.rs must open the live database via open_live_existing /
    // open_for_cli / open_for_rebuild / open_for_server, never raw db::open or projection_version.
    let main_files: Vec<_> = files.iter().filter(|(f, _)| f == "main.rs").cloned().collect();
    let mut main_violations = Vec::new();
    for needle in ["db::open(", "db::open_existing(", "set_aside_path(", "projection_version(", "NEEDS_REBUILD_MESSAGE"]
    {
        main_violations.extend(occurrences(&main_files, needle, &[]));
    }
    assert!(
        main_violations.is_empty(),
        "main.rs opens or guards the live database outside the choke point:\n{}",
        main_violations.join("\n")
    );

    // Inside lib.rs and project.rs, only the designated functions may call these primitives.
    let set_aside_offenders = offenders(&found, SET_ASIDE_CALLER_ALLOWED, |body, _| body.contains("set_aside_path("));
    assert!(
        set_aside_offenders.is_empty(),
        "set_aside_path called outside its designated functions:\n{}",
        set_aside_offenders.join("\n")
    );
    let open_existing_offenders =
        offenders(&found, OPEN_EXISTING_FN_ALLOWED, |body, _| body.contains("db::open_existing("));
    assert!(
        open_existing_offenders.is_empty(),
        "db::open_existing called outside open_live_existing / open_and_migrate:\n{}",
        open_existing_offenders.join("\n")
    );
    let lib_rebuild_msg_offenders = offenders(
        &found.iter().filter(|(f, _, _, _)| f == "lib.rs").cloned().collect::<Vec<_>>(),
        CLI_OPEN_FN_ALLOWED,
        |body, _| body.contains("NEEDS_REBUILD_MESSAGE"),
    );
    assert!(
        lib_rebuild_msg_offenders.is_empty(),
        "NEEDS_REBUILD_MESSAGE used in lib.rs outside open_live_existing:\n{}",
        lib_rebuild_msg_offenders.join("\n")
    );
}

/// The CLI live-DB open scan is not vacuous: planting any of the old five-site guards in `main.rs`
/// or another module is caught.
#[test]
fn the_cli_live_database_open_scan_catches_a_planted_bypass() {
    let planted_other = vec![(
        "other/cli.rs".to_string(),
        "fn backup_cmd(cfg: &Config) {\n    \
         let _ = crate::project::set_aside_path(&cfg.db_path());\n    \
         let conn = crate::db::open_existing(&cfg.db_path()).unwrap();\n    \
         let _ = crate::project::NEEDS_REBUILD_MESSAGE;\n    \
         let _ = conn;\n}\n"
            .to_string(),
    )];
    assert_eq!(occurrences(&planted_other, "db::open_existing(", CLI_OPEN_MODULE_ALLOWED).len(), 1);
    assert_eq!(occurrences(&planted_other, "set_aside_path(", &["lib.rs", "project.rs"]).len(), 1);
    assert_eq!(occurrences(&planted_other, "NEEDS_REBUILD_MESSAGE", &["lib.rs", "project.rs"]).len(), 1);

    let planted_main = vec![(
        "main.rs".to_string(),
        "fn export_cmd(cfg: &Config) {\n    \
         let conn = db::open(&cfg.db_path()).unwrap();\n    \
         let _ = chorus_server::project::projection_version(&conn);\n}\n"
            .to_string(),
    )];
    assert_eq!(occurrences(&planted_main, "db::open(", &[]).len(), 1);
    assert_eq!(occurrences(&planted_main, "projection_version(", &[]).len(), 1);
}

// ─── how a write transaction begins (D-519) ─────────────────────────────────────────────────

/// Savepoints are opened by `db::savepoint` only: a bare `SAVEPOINT` outside a transaction begins a
/// DEFERRED one, which fails at once with SQLITE_BUSY at its first write while another connection
/// holds the write lock (busy_timeout does not apply to that upgrade).
const SAVEPOINT_ALLOWED: &[&str] = &["db.rs"];
/// A deferred `BEGIN` is only for read-only snapshots: the reader pool and the export reader
/// (`exports::read_snapshot`), both opened `SQLITE_OPEN_READ_ONLY` with `query_only`; and for
/// `project.rs`'s offline rebuild, whose source connection holds `locking_mode = EXCLUSIVE`, so no
/// other connection can hold the write lock it would upgrade to.
const DEFERRED_BEGIN_ALLOWED: &[&str] = &["db/pool.rs", "exports.rs", "project.rs"];
/// A writable file connection is opened by `db::open` (which makes its transactions IMMEDIATE).
/// `project.rs`'s offline rebuild opens its source with `locking_mode = EXCLUSIVE` and writes only
/// to a new private file no other connection opens.
const FILE_OPEN_ALLOWED: &[&str] = &["db.rs", "project.rs"];

/// Every place `keyword` (any case) starts an SQL statement, as (file, line, code, what follows): a
/// statement starts a string (also a raw one), a line, follows a `;` or a `\n`/`\t` escape; a
/// trigger body's `BEGIN`, a PEM header's or an identifier containing the word does not.
fn statements<'a>(
    files: &'a [(String, String)],
    keyword: &str,
    allowed: &[&str],
) -> Vec<(&'a str, usize, &'a str, String)> {
    let keyword: Vec<char> = keyword.to_ascii_lowercase().chars().collect();
    let mut found = Vec::new();
    for (file, text) in files {
        if allowed.contains(&file.as_str()) {
            continue;
        }
        for (line, code) in code_lines(text) {
            let chars: Vec<char> = code.chars().collect();
            let lower: Vec<char> = chars.iter().map(|c| c.to_ascii_lowercase()).collect();
            for at in 0..lower.len() {
                if !lower[at..].starts_with(&keyword) {
                    continue;
                }
                let after = at + keyword.len();
                let escape = at >= 2 && chars[at - 2] == '\\' && matches!(chars[at - 1], 'n' | 't' | 'r');
                if (at > 0 && !escape && is_ident(chars[at - 1])) || chars.get(after).is_some_and(|c| is_ident(*c)) {
                    continue;
                }
                let before = chars[..at].iter().rev().find(|c| !c.is_whitespace());
                if !escape && before.is_some_and(|c| *c != '"' && *c != ';') {
                    continue;
                }
                let rest: String = chars[after..].iter().collect();
                found.push((file.as_str(), line, code, rest.trim_start().to_ascii_uppercase()));
            }
        }
    }
    found
}

/// `file:line: BEGIN …` for every `BEGIN` statement (any case) that is neither IMMEDIATE nor
/// EXCLUSIVE.
fn deferred_begins(files: &[(String, String)], allowed: &[&str]) -> Vec<String> {
    statements(files, "BEGIN", allowed)
        .into_iter()
        .filter(|(_, _, _, rest)| !(rest.starts_with("IMMEDIATE") || rest.starts_with("EXCLUSIVE")))
        .map(|(file, line, code, _)| format!("{file}:{line}: {}", code.trim()))
        .collect()
}

/// `file:line: SAVEPOINT …` for every `SAVEPOINT` statement (any case, any string form) and every
/// rusqlite savepoint outside `allowed`.
fn bare_savepoints(files: &[(String, String)], allowed: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = statements(files, "SAVEPOINT", allowed)
        .into_iter()
        .map(|(file, line, code, _)| format!("{file}:{line}: {}", code.trim()))
        .collect();
    for needle in [".savepoint(", ".savepoint_with_name("] {
        found.extend(occurrences(files, needle, allowed));
    }
    found
}

/// `file:line: open_with_flags` for every `Connection::open_with_flags(…)` whose flags do not
/// include `SQLITE_OPEN_READ_ONLY`: a writable connection that `db::open` did not make IMMEDIATE.
fn writable_flag_opens(files: &[(String, String)], allowed: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for (file, text) in files {
        if allowed.contains(&file.as_str()) {
            continue;
        }
        let chars: Vec<char> = text.chars().collect();
        let needle: Vec<char> = "open_with_flags(".chars().collect();
        for at in 0..chars.len() {
            if !chars[at..].starts_with(&needle) {
                continue;
            }
            let open = at + needle.len() - 1;
            let mut depth = 0usize;
            let mut end = chars.len();
            for (k, c) in chars.iter().enumerate().skip(open) {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = k + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let call: String = chars[open..end].iter().collect();
            if !call.contains("SQLITE_OPEN_READ_ONLY") {
                let line = chars[..at].iter().filter(|c| **c == '\n').count() + 1;
                found.push(format!("{file}:{line}: open_with_flags"));
            }
        }
    }
    found
}

/// Every way the scan below knows a write transaction can begin DEFERRED.
fn deferred_write_transactions(files: &[(String, String)]) -> Vec<String> {
    let mut found = occurrences(files, "TransactionBehavior::Deferred", &[]);
    found.extend(bare_savepoints(files, SAVEPOINT_ALLOWED));
    found.extend(deferred_begins(files, DEFERRED_BEGIN_ALLOWED));
    found.extend(occurrences(files, "Connection::open(", FILE_OPEN_ALLOWED));
    found.extend(writable_flag_opens(files, FILE_OPEN_ALLOWED));
    found
}

#[test]
fn every_write_transaction_begins_immediate_in_one_place() {
    let files = production_sources(&source_root());
    let violations = deferred_write_transactions(&files);
    assert!(
        violations.is_empty(),
        "a write transaction can begin DEFERRED (use db::open, a transaction or db::savepoint; D-519):\n{}",
        violations.join("\n")
    );
    // `db::open` and the writer `Db` are where the behaviour is set.
    let db = &files.iter().find(|(f, _)| f == "db.rs").expect("db.rs").1;
    assert!(db.contains("set_transaction_behavior(rusqlite::TransactionBehavior::Immediate)"));
    assert!(db.contains("write_immediately(conn);"), "db::open's pragmas set it");
    let pool = &files.iter().find(|(f, _)| f == "db/pool.rs").expect("db/pool.rs").1;
    assert!(pool.contains("super::write_immediately(&mut conn);"), "the writer Db sets it");
}

/// The scan above is not vacuous: each way back to a deferred write transaction is caught.
#[test]
fn the_immediate_scan_catches_planted_deferred_writes() {
    let planted = [(
        "ingest.rs".to_string(),
        concat!(
            "conn.execute_batch(\"SAVEPOINT accept_op\")?;\n",
            "let sp = conn.savepoint()?;\n",
            "conn.execute_batch(\"BEGIN\")?;\n",
            "conn.execute_batch(\"BEGIN DEFERRED; SELECT 1\")?;\n",
            "conn.execute_batch(\"BEGIN TRANSACTION\")?;\n",
            "let t = Transaction::new_unchecked(conn, TransactionBehavior::Deferred)?;\n",
            "let c = Connection::open(path)?;\n",
            "conn.execute_batch(\"savepoint accept_op\")?;\n",
            "conn.execute_batch(r#\"Savepoint accept_op\"#)?;\n",
            "conn.execute_batch(\"SAVEPOINT\\naccept_op\")?;\n",
            "conn.execute_batch(\"begin\")?;\n",
            "conn.execute_batch(r\"begin deferred\")?;\n",
            "conn.execute_batch(\"PRAGMA foreign_keys = ON;\\nBEGIN\")?;\n",
            "let w = Connection::open_with_flags(\n",
            "    path,\n",
            "    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,\n",
            ")?;\n",
            "conn.execute_batch(\"BEGIN IMMEDIATE\")?;\n",
            "conn.execute_batch(\"BEGIN EXCLUSIVE; COMMIT\")?;\n",
            "conn.execute_batch(\"begin immediate\")?;\n",
            "let BEGINNING = 1; // BEGIN in a comment\n",
            "\"CREATE TRIGGER t BEFORE INSERT ON x BEGIN SELECT 1; END;\"\n",
            "\"-----BEGIN PRIVATE KEY-----\"\n",
            "let r = Connection::open_with_flags(\n",
            "    path,\n",
            "    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,\n",
            ")?;\n",
            "let sp = db::savepoint(conn, \"accept_op\", |c| begin(c))?;\n",
        )
        .to_string(),
    )];
    let files: Vec<(String, String)> = planted.iter().map(|(f, text)| (f.clone(), production_part(text))).collect();
    let found = deferred_write_transactions(&files);
    let lines: std::collections::BTreeSet<&str> =
        found.iter().map(|v| v.split(':').nth(1).expect("file:line: …")).collect();
    let expected = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14"];
    assert_eq!(lines, expected.into_iter().collect(), "{found:#?}");
    // The same lines inside the allowed modules are not violations.
    let pool = vec![("db/pool.rs".to_string(), "conn.execute_batch(\"BEGIN DEFERRED\")?;\n".to_string())];
    assert!(deferred_begins(&pool, DEFERRED_BEGIN_ALLOWED).is_empty());
    let db = vec![("db.rs".to_string(), "conn.execute_batch(&format!(\"SAVEPOINT {name}\"))?;\n".to_string())];
    assert!(bare_savepoints(&db, SAVEPOINT_ALLOWED).is_empty());
}

// ─── what a failure looks like on the wire (D-443, D-519) ───────────────────────────────────

/// `app::failure` alone turns a server-side error into the sync error frame `internal`/`busy` or a
/// `500`/`503` REST answer; every route, socket arm and `From<…>` conversion calls it. The blob
/// routes keep their own `500 internal` (`retry: true`), the exception API.md §1 names.
const FAILURE_ALLOWED: &[&str] = &["app/failure.rs", "blobs.rs"];
/// Each way to answer "is this failure a retry or the server's fault" without `app::failure`.
const FAILURE_NEEDLES: &[&str] = &[
    "StatusCode::INTERNAL_SERVER_ERROR",
    "StatusCode::SERVICE_UNAVAILABLE",
    "StatusCode::from_u16(",
    "code: \"internal\"",
    "code: \"busy\"",
    "\"internal\".into()",
    "\"busy\".into()",
    "\"internal\".to_string()",
    "\"busy\".to_string()",
    "failure::BUSY",
    "db::is_busy(",
];

/// Every needle, and every `ApiError(…)` built with the code `internal` or `busy`.
fn wire_failures(files: &[(String, String)]) -> Vec<String> {
    let mut found: Vec<String> =
        FAILURE_NEEDLES.iter().flat_map(|needle| occurrences(files, needle, FAILURE_ALLOWED)).collect();
    for (file, text) in files {
        if FAILURE_ALLOWED.contains(&file.as_str()) {
            continue;
        }
        for (line, code) in code_lines(text) {
            if code.contains("ApiError(") && (code.contains("\"internal\"") || code.contains("\"busy\"")) {
                found.push(format!("{file}:{line}: ApiError with a failure code"));
            }
        }
    }
    found
}

#[test]
fn a_failure_reaches_the_wire_through_app_failure_only() {
    let files = production_sources(&source_root());
    let violations = wire_failures(&files);
    assert!(
        violations.is_empty(),
        "a failure is told to a device or REST caller outside app::failure (use failure::frame / failure::api; D-519):\n{}",
        violations.join("\n")
    );
    let failure = &files.iter().find(|(f, _)| f == "app/failure.rs").expect("app/failure.rs").1;
    assert!(failure.contains("crate::db::is_busy(error)"), "app::failure classifies with db::is_busy");
    // The REST conversions and the sync socket call it.
    let http = &files.iter().find(|(f, _)| f == "app/http.rs").expect("app/http.rs").1;
    assert!(http.contains("failure::api("), "the REST From<…> conversions route through failure::api");
    let sync = &files.iter().find(|(f, _)| f == "app/sync.rs").expect("app/sync.rs").1;
    assert!(sync.contains("failure::frame("), "the sync socket routes through failure::frame");
}

/// The scan above is not vacuous: each way to map an error onto the wire by hand is caught, and the
/// same text inside `app::failure` or `blobs.rs` is not.
#[test]
fn the_failure_scan_catches_a_planted_bypass() {
    let planted = concat!(
        "Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR, \"oops\", e.to_string()))
",
        "Err(ApiError(StatusCode::SERVICE_UNAVAILABLE, \"later\", m))
",
        "Err(ApiError(StatusCode::from_u16(500).unwrap(), \"oops\", m))
",
        "send(queue, Frame::Error { code: \"internal\".into(), message: e.to_string() });
",
        "send(queue, Frame::Error { code: \"busy\".into(), message: m });
",
        "Err(ApiError(status, \"internal\", m))
",
        "if crate::db::is_busy(&e) { retry() }
",
        "let code = super::failure::BUSY;
",
        "send(queue, Frame::Error { code: \"unauthenticated\".into(), message: e.to_string() });
",
        "Err(ApiError(StatusCode::BAD_REQUEST, \"bad_request\", m))
",
        "send(queue, super::failure::frame(&e));
",
        "Err(super::failure::api(&e))
",
        "json!({\"kind\": \"internal\", \"name\": \"Home\"})
",
    );
    let files = vec![("app/sync.rs".to_string(), production_part(planted))];
    let found = wire_failures(&files);
    let lines: std::collections::BTreeSet<&str> =
        found.iter().map(|v| v.split(':').nth(1).expect("file:line: …")).collect();
    assert_eq!(lines, ["1", "2", "3", "4", "5", "6", "7", "8"].into_iter().collect(), "{found:#?}");
    for allowed in FAILURE_ALLOWED {
        assert!(wire_failures(&[(allowed.to_string(), production_part(planted))]).is_empty());
    }
}
