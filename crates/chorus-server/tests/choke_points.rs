//! The choke points D-443 (a) names for backups: one restore path, and one place that says what a
//! snapshot contains. These tests read the source they guard; a change that answers either question
//! somewhere else fails here, not at the owner's monthly check.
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
    let w: Vec<char> = word.chars().collect();
    code.len() >= i + w.len() && code[i..i + w.len()] == w[..]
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
    let mut violations = Vec::new();
    violations.extend(occurrences(&files, "Scratch::acquire", ACQUIRE_ALLOWED));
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
         let scratch = crate::private_fs::Scratch::acquire(parent, name)?;\n    \
         crate::backup::check_restorable(snapshot, &work)?;\n    Ok(())\n}\n"
            .to_string(),
    )];
    let violations = occurrences(&planted, "Scratch::acquire", ACQUIRE_ALLOWED);
    assert_eq!(violations, vec!["other/verify.rs:2: Scratch::acquire".to_string()]);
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
    assert!(occurrences(&allowed, "Scratch::acquire", ACQUIRE_ALLOWED).is_empty());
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

/// Pool enrollment, capture order, and cleanup acknowledgement belong to backup.rs.
#[test]
fn the_backup_pool_protocol_is_written_down_in_one_module() {
    let files = production_sources(&source_root());
    for literal in [".chorus-pool-id", ".chorus-pool-id-stage-", ".capture-order"] {
        let declarations = occurrences(&files, &format!(r#""{literal}""#), &[]);
        assert_eq!(declarations.len(), 1, "the pool protocol declares {literal} once: {declarations:?}");
        assert!(declarations[0].starts_with("backup.rs:"), "{declarations:?}");
    }
    for (name, allowed) in [
        ("POOL_ID_FILE", &["backup.rs", "data_locations.rs"][..]),
        ("POOL_ID_STAGE", &["backup.rs", "data_locations.rs"][..]),
        ("drop_purged_pool_blobs(", &["backup.rs", "purge.rs"][..]),
        ("pool_references(", &["backup.rs"][..]),
        ("clean_pool_entries(", &["backup.rs"][..]),
        ("reclaim_pool_held(", &["backup.rs"][..]),
        ("sync_cleanup(", &["backup.rs", "private_fs/held.rs"][..]),
    ] {
        let violations = occurrences(&files, name, allowed);
        assert!(violations.is_empty(), "{name} is used outside the pool protocol: {violations:?}");
    }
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

/// The (file, function) pairs that may verify a snapshot: restore's own staging path and the rebuild
/// comparison it calls. A pair, so no other module can answer with a function of the same name.
const VERIFY_ALLOWED: &[(&str, &str)] = &[
    ("backup.rs", "stage"),
    ("backup.rs", "stage_database"),
    ("backup.rs", "rotation_database_evidence"),
    ("backup.rs", "copy_hashed_with"),
    ("backup.rs", "write_captured_database"), // Hashes the writer's output before verification.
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
    ("exports.rs", "sqlite_copy"),
];

/// The (file, function) pairs that may run SQLite's integrity check: the snapshot's staged copy, and
/// the operator's `chorus-server check`, which checks the live database (not a snapshot).
const INTEGRITY_ALLOWED: &[(&str, &str)] = &[("backup.rs", "stage"), ("main.rs", "main")];

/// The (file, function) pairs that may write, clear, or read a snapshot's verified marker: the one
/// writer (`write_marker`) and one clearer (`clear_marker`) `check_restorable` calls, the one
/// reader (`marker_digest`), and `pool_references` (which checks marker presence only to fail
/// closed if a marked snapshot's manifest cannot be parsed or read).
const MARKER_ALLOWED: &[(&str, &str)] = &[
    ("backup.rs", "write_marker"),
    ("backup.rs", "clear_marker"),
    ("backup.rs", "marker_digest"),
    ("backup.rs", "pool_references"),
];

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
fn functions_in_the_sources(files: &[(String, String)]) -> Vec<(String, String, String, String)> {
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

/// The (file, function) pairs that may delete a published snapshot directory: rotation's
/// `remove_doomed`, which asks `may_delete` first (round 6 finding 1, D-466).
const SNAPSHOT_DELETE_ALLOWED: &[(&str, &str)] = &[("backup.rs", "remove_doomed")];

fn find_matching_paren(b: &[char], after_open: usize) -> Option<usize> {
    let mut depth = 1i32;
    let mut j = after_open;
    while j < b.len() && depth > 0 {
        match b[j] {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        j += 1;
    }
    (depth == 0).then_some(j)
}

fn split_call_args(b: &[char], arg_start: usize, arg_end: usize) -> Vec<(usize, usize)> {
    let mut args = Vec::new();
    let (mut parens, mut brackets, mut braces) = (0i32, 0i32, 0i32);
    let mut start = arg_start;
    for (offset, ch) in b[arg_start..arg_end].iter().enumerate() {
        let k = arg_start + offset;
        match ch {
            '(' => parens += 1,
            ')' => parens -= 1,
            '[' => brackets += 1,
            ']' => brackets -= 1,
            '{' => braces += 1,
            '}' => braces -= 1,
            ',' if parens == 0 && brackets == 0 && braces == 0 => {
                args.push((start, k));
                start = k + 1;
            }
            _ => {}
        }
    }
    args.push((start, arg_end));
    args
}

/// True when the last `let prefix = ...;` in `b[..call_start]` binds `prefix` directly to a
/// `format!("{UNFINISHED}...")` expression with no trailing transform (and ignoring string-literal
/// decoys, since `b` has string contents blanked).
fn is_unfinished_prefix_binding(b: &[char], l: &[char], call_start: usize) -> bool {
    let let_tok: Vec<char> = "let".chars().collect();
    let prefix_tok: Vec<char> = "prefix".chars().collect();
    let mut last_rhs: Option<(usize, usize)> = None;
    let mut i = 0;
    while i + let_tok.len() <= call_start {
        let starts_ident = i == 0 || !is_ident(b[i - 1]);
        if starts_ident
            && b[i..i + let_tok.len()] == let_tok[..]
            && i + let_tok.len() < call_start
            && b[i + let_tok.len()].is_ascii_whitespace()
        {
            let mut p = i + let_tok.len();
            while p < call_start && b[p].is_ascii_whitespace() {
                p += 1;
            }
            if p + prefix_tok.len() <= call_start
                && b[p..p + prefix_tok.len()] == prefix_tok[..]
                && (p + prefix_tok.len() == call_start || !is_ident(b[p + prefix_tok.len()]))
            {
                let mut q = p + prefix_tok.len();
                while q < call_start && b[q].is_ascii_whitespace() {
                    q += 1;
                }
                if q < call_start && b[q] == '=' && b.get(q + 1) != Some(&'=') {
                    let rhs_start = q + 1;
                    let mut semi = rhs_start;
                    while semi < call_start && b[semi] != ';' {
                        semi += 1;
                    }
                    last_rhs = Some((rhs_start, semi));
                }
            }
        }
        i += 1;
    }
    let Some((rhs_start, stmt_end)) = last_rhs else {
        return false;
    };
    let compact: String = l[rhs_start..stmt_end].iter().filter(|c| !c.is_ascii_whitespace()).collect();
    if !compact.starts_with("format!(\"{UNFINISHED}") {
        return false;
    }
    // Verify `format!(...)` is the whole RHS expression, with only whitespace before `;`.
    let mut k = rhs_start;
    while k < stmt_end && b[k] != '(' {
        k += 1;
    }
    let Some(close_end) = find_matching_paren(b, k + 1) else {
        return false;
    };
    close_end <= stmt_end && b[close_end..stmt_end].iter().all(|c| c.is_ascii_whitespace())
}

fn contains_word(haystack: &[char], word: &str) -> bool {
    let needle: Vec<char> = word.chars().collect();
    let mut i = 0;
    while i + needle.len() <= haystack.len() {
        let starts = i == 0 || !is_ident(haystack[i - 1]);
        let ends = i + needle.len() == haystack.len() || !is_ident(haystack[i + needle.len()]);
        if starts && ends && haystack[i..i + needle.len()] == needle[..] {
            return true;
        }
        i += 1;
    }
    false
}

/// True when `code` declares `const UNFINISHED` or `static UNFINISHED`.
fn unfinished_definitions_in_code(code: &[char]) -> usize {
    let unfinished: Vec<char> = "UNFINISHED".chars().collect();
    let mut count = 0;
    for kw in ["const", "static"] {
        let kw_chars: Vec<char> = kw.chars().collect();
        let mut i = 0;
        while i + kw_chars.len() <= code.len() {
            let starts = i == 0 || !is_ident(code[i - 1]);
            if starts
                && code[i..i + kw_chars.len()] == kw_chars[..]
                && i + kw_chars.len() < code.len()
                && code[i + kw_chars.len()].is_ascii_whitespace()
            {
                let p = skip_ws(code, i + kw_chars.len());
                if p + unfinished.len() <= code.len()
                    && code[p..p + unfinished.len()] == unfinished[..]
                    && (p + unfinished.len() == code.len() || !is_ident(code[p + unfinished.len()]))
                {
                    count += 1;
                }
            }
            i += 1;
        }
    }
    count
}

/// Reject any `const UNFINISHED` or `static UNFINISHED` outside the single definition in
/// `backup.rs`.
fn unfinished_definition_violations(files: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (file, source) in files {
        let (code, _) = lex_comments_and_literals(source);
        let count = unfinished_definitions_in_code(&code);
        let allowed = usize::from(file == "backup.rs");
        if count > allowed {
            out.push(format!("{file}: {count} definitions of const/static UNFINISHED (expected at most {allowed})"));
        }
    }
    out.sort();
    out
}

/// True when `b` declares a typed or closure parameter named `prefix` (`|...|` binding `prefix`, or
/// `prefix:` parameter/pattern annotation).
fn has_prefix_param_shadow(b: &[char]) -> bool {
    let prefix: Vec<char> = "prefix".chars().collect();
    // Typed parameter or pattern: `prefix:` (single `:`, not `::`).
    let mut i = 0;
    while i + prefix.len() < b.len() {
        let starts = i == 0 || !is_ident(b[i - 1]);
        if starts && b[i..i + prefix.len()] == prefix[..] {
            let after = skip_ws(b, i + prefix.len());
            if after < b.len() && b[after] == ':' && b.get(after + 1) != Some(&':') {
                return true;
            }
        }
        i += 1;
    }
    // Closure parameter list `|...|` (ignoring logical `||` and bitwise `|=`) containing `prefix`.
    let mut k = 0;
    while k < b.len() {
        if b[k] == '|' && b.get(k + 1) != Some(&'|') && b.get(k + 1) != Some(&'=') {
            let mut m = k + 1;
            while m < b.len() && !matches!(b[m], '|' | ';' | '{' | '}') {
                m += 1;
            }
            if m < b.len() && b[m] == '|' && contains_word(&b[k + 1..m], "prefix") {
                return true;
            }
            k = m + 1;
            continue;
        }
        k += 1;
    }
    false
}

/// Reject any top-level/member function whose parameter list binds `prefix` (`fn f(..., prefix: ...)`)
/// and whose body invokes `remove_named(`.
fn fn_sig_prefix_shadow_violations(files: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (file, source) in files {
        let (code, _) = lex_comments_and_literals(source);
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
            let body: String = code[open..end].iter().collect();
            if body.contains("remove_named(") && contains_word(&code[start..open], "prefix") {
                out.push(format!("{file}: fn {name}"));
            }
            i = end;
        }
    }
    out.sort();
    out
}

fn is_allowed_scratch_prefix_arg(b: &[char], l: &[char], call_start: usize, arg_span: (usize, usize)) -> bool {
    if unfinished_definitions_in_code(b) > 0 || has_prefix_param_shadow(b) {
        return false;
    }
    let raw: String = l[arg_span.0..arg_span.1].iter().collect();
    let trimmed = raw.trim();
    match trimmed {
        "UNFINISHED"
        | "RESTORE_SCRATCH"
        | "private_fs::RESTORE_SCRATCH"
        | "crate::private_fs::RESTORE_SCRATCH"
        | "\"chorus-restore-\"" => true,
        "&prefix" => is_unfinished_prefix_binding(b, l, call_start),
        _ => false,
    }
}

fn remove_named_deletes_published(body: &str, literals: &str) -> bool {
    let b: Vec<char> = body.chars().collect();
    let l: Vec<char> = literals.chars().collect();
    assert_eq!(b.len(), l.len(), "remove_named_deletes_published requires aligned body and literals");
    let needle: Vec<char> = "remove_named(".chars().collect();
    let mut i = 0;
    while i + needle.len() <= b.len() {
        let starts_ident = i == 0 || !is_ident(b[i - 1]);
        if starts_ident && b[i..i + needle.len()] == needle[..] {
            let arg_start = i + needle.len();
            let Some(close_end) = find_matching_paren(&b, arg_start) else {
                return true;
            };
            let args = split_call_args(&b, arg_start, close_end - 1);
            if args.len() != 3 || !is_allowed_scratch_prefix_arg(&b, &l, i, args[2]) {
                return true;
            }
            i = close_end;
            continue;
        }
        i += 1;
    }
    false
}

/// A function that deletes a published snapshot directory or bypasses [`safe_remove_snapshot`] via
/// `remove_named(..., "chorus-...")`.
fn deletes_a_snapshot(body: &str, literals: &str) -> bool {
    body.contains("safe_remove_snapshot(") || remove_named_deletes_published(body, literals)
}

/// Round 6 finding 1 (D-466): "may this snapshot be deleted" has one answer, `backup::may_delete`
/// (a verified keeper newer than it passes the restore's check), and the one way to delete a
/// published snapshot directory goes through it: `safe_remove_snapshot` has no production caller but
/// `remove_doomed`, `remove_doomed` asks `may_delete` before it, no function calls
/// `remove_named(..., "chorus-...")` outside `SNAPSHOT_DELETE_ALLOWED`, and `backup.rs` only calls
/// `remove_dir_all` inside `remove_named`.
#[test]
fn a_snapshot_is_deleted_only_after_may_delete_says_so() {
    let files = production_sources(&source_root());
    let found = functions_in_the_sources(&files);
    assert!(
        found.iter().any(|(f, n, body, _)| f == "backup.rs"
            && n == "remove_doomed"
            && body
                .find("may_delete(")
                .is_some_and(|ask| body.find("safe_remove_snapshot(").is_some_and(|rm| ask < rm))),
        "backup.rs: fn remove_doomed must ask may_delete before it calls safe_remove_snapshot"
    );
    let violations = offenders(&found, SNAPSHOT_DELETE_ALLOWED, deletes_a_snapshot);
    assert!(
        violations.is_empty(),
        "a published snapshot is deleted without backup::may_delete (route it through remove_doomed):\n{}",
        violations.join("\n")
    );
    let backup_fns: Vec<_> = found.iter().filter(|(f, _, _, _)| f == "backup.rs").cloned().collect();
    let held_deletes = offenders(
        &found,
        &[
            ("backup.rs", "safe_remove_snapshot"),
            ("backup.rs", "discard_unfinished_snapshot"),
            ("private_fs/held.rs", "remove_scratch_child"),
        ],
        |body, _| body.contains(".remove_flat_files(") || body.contains(".remove_empty_child("),
    );
    assert!(held_deletes.is_empty(), "snapshot handle deletion bypasses retirement: {held_deletes:?}");
    let raw_deletes =
        offenders(&backup_fns, &[("backup.rs", "remove_named")], |body, _| body.contains("remove_dir_all("));
    assert!(
        raw_deletes.is_empty(),
        "backup.rs deletes a directory directly with remove_dir_all instead of remove_named:\n{}",
        raw_deletes.join("\n")
    );
    let unfinished_defs = unfinished_definition_violations(&files);
    assert!(
        unfinished_defs.is_empty(),
        "UNFINISHED must only be defined once in backup.rs:\n{}",
        unfinished_defs.join("\n")
    );
    let fn_prefix_shadows = fn_sig_prefix_shadow_violations(&files);
    assert!(
        fn_prefix_shadows.is_empty(),
        "functions calling remove_named must not accept a `prefix` parameter:\n{}",
        fn_prefix_shadows.join("\n")
    );
    // the scan is not vacuous: a second deleter (or a `remove_named(..., "chorus-")`/raw
    // `remove_dir_all` bypass) is caught
    let planted = [(
        "backup.rs".to_string(),
        "fn prune(root: &Path, old: &Path) {\n    safe_remove_snapshot(root, old).unwrap();\n}\n".to_string(),
    )];
    assert_eq!(
        offenders(&functions_in_the_sources(&planted), SNAPSHOT_DELETE_ALLOWED, deletes_a_snapshot),
        vec!["backup.rs: fn prune".to_string()]
    );
    let planted_named = [(
        "backup.rs".to_string(),
        "fn undo(root: &Path, published: &Path) {\n    remove_named(root, published, \"chorus-\").unwrap();\n}\n"
            .to_string(),
    )];
    assert_eq!(
        offenders(&functions_in_the_sources(&planted_named), SNAPSHOT_DELETE_ALLOWED, deletes_a_snapshot),
        vec!["backup.rs: fn undo".to_string()]
    );
    let planted_raw = [(
        "backup.rs".to_string(),
        "fn undo_raw(published: &Path) {\n    fs::remove_dir_all(published).unwrap();\n}\n".to_string(),
    )];
    assert_eq!(
        offenders(&functions_in_the_sources(&planted_raw), &[("backup.rs", "remove_named")], |body, _| body
            .contains("remove_dir_all(")),
        vec!["backup.rs: fn undo_raw".to_string()]
    );
}

/// A retirement can leave a directory whose references cannot be proved. The common held scan
/// must refuse both cleanup paths, and only the writer staging namespace can reach the age sweep.
#[test]
fn retirement_recovery_fences_pool_cleanup_and_is_not_writer_scratch() {
    let files = production_sources(&source_root());
    let found = functions_in_the_sources(&files);
    for literal in ["\".retiring-\"", "\".unfinished-writer-\""] {
        let declarations = occurrences(&files, literal, &[]);
        assert_eq!(declarations.len(), 1, "declare {literal} once: {declarations:?}");
        assert!(declarations[0].starts_with("backup.rs:"), "{declarations:?}");
    }
    let body = |name: &str| found.iter().find(|(file, f, ..)| file == "backup.rs" && f == name).unwrap().2.as_str();
    assert!(body("require_no_retirement_recovery").contains("is_retirement_recovery_name("));
    for scan in ["pool_references", "rotation_candidates"] {
        let scan = body(scan);
        assert!(
            scan.find("require_no_retirement_recovery(").unwrap() < scan.find("is_snapshot_name(").unwrap(),
            "recovery entries must be seen before filtering for published snapshots"
        );
    }
    for (caller, cleanup) in [("purge_pool_held", "clean_pool_hash("), ("reclaim_pool_held", "clean_pool_entries(")] {
        let body = body(caller);
        assert!(body.find("pool_references(claim)?").unwrap() < body.find(cleanup).unwrap(), "{caller}");
    }
    assert!(body("snapshots_before_purge").contains("is_retirement_recovery_name("));
    // Round 14b L2: the minute retry warns through the one state check, not once per pass.
    assert!(body("drop_purged_pool_blobs").contains("note_pool_warning("));
    let writer_cleaners = [("backup.rs", "sweep_writer_paths"), ("backup.rs", "discard_unfinished_snapshot")];
    for (_, name) in writer_cleaners {
        let body = body(name);
        assert!(body.find("is_unfinished_name").unwrap() < body.find("remove_named(").unwrap(), "{name}");
    }
    let bypasses = offenders(&found, &writer_cleaners, |body, _| body.contains("remove_named("));
    assert!(bypasses.is_empty(), "writer cleanup bypasses stage classification: {bypasses:?}");
    assert!(body("sweep_unfinished_older").contains("sweep_abandoned_children(root, older_than, is_unfinished_name)"));
    let discard = body("discard_unfinished_snapshot");
    assert!(discard.find("is_unfinished_name").unwrap() < discard.find("remove_scratch_child(").unwrap());
}

/// D7 r10 Finding 8: `remove_named_deletes_published` must allow only known scratch-prefix calls
/// (`UNFINISHED`, `RESTORE_SCRATCH`, or `&prefix` bound from `format!("{UNFINISHED}...")` right
/// before the call) and flag every other `remove_named` prefix form (empty, truncated `chorus-`,
/// `const`, unrelated `let`, shadowing `let prefix`, or string-literal decoys).
#[test]
fn the_snapshot_deletion_scan_rejects_remove_named_prefix_bypasses() {
    let bypasses = [(
        "backup.rs".to_string(),
        concat!(
            "fn empty_prefix(root: &Path, p: &Path) { let _ = remove_named(root, p, \"\"); }\n",
            "fn date_prefix(root: &Path, p: &Path) { let _ = remove_named(root, p, \"chorus-2026\"); }\n",
            "fn const_prefix(root: &Path, p: &Path) { const P: &str = \"chorus-\"; let _ = remove_named(root, p, P); }\n",
            "fn wrong_let(root: &Path, p: &Path) { let prefix = \"chorus-\"; let _ = remove_named(root, p, &prefix); }\n",
            "fn shadowed_let(root: &Path, p: &Path) {\n",
            "    let prefix = format!(\"{UNFINISHED}chorus-\");\n",
            "    let prefix = \"chorus-\";\n",
            "    let _ = remove_named(root, p, &prefix);\n",
            "}\n",
            "fn decoy_string(root: &Path, p: &Path) {\n",
            "    let _decoy = \"let prefix = format!(\\\"{UNFINISHED}\\\")\";\n",
            "    let prefix = \"chorus-\";\n",
            "    let _ = remove_named(root, p, &prefix);\n",
            "}\n",
            "fn local_const_unfinished(root: &Path, p: &Path) {\n",
            "    const UNFINISHED: &str = \"chorus-\";\n",
            "    let _ = remove_named(root, p, UNFINISHED);\n",
            "}\n",
            "fn closure_prefix_typed(root: &Path, p: &Path) {\n",
            "    let prefix = format!(\"{UNFINISHED}chorus-\");\n",
            "    let go = |prefix: &str| { let _ = remove_named(root, p, &prefix); };\n",
            "    go(\"chorus-\");\n",
            "}\n",
            "fn closure_prefix_untyped(root: &Path, p: &Path) {\n",
            "    let prefix = format!(\"{UNFINISHED}chorus-\");\n",
            "    let go = |prefix| { let _ = remove_named(root, p, &prefix); };\n",
            "    go(\"chorus-\");\n",
            "}\n",
            "fn closure_prefix_mut(root: &Path, p: &Path) {\n",
            "    let prefix = format!(\"{UNFINISHED}chorus-\");\n",
            "    let go = |mut prefix| { prefix = \"chorus-\"; let _ = remove_named(root, p, &prefix); };\n",
            "    go(prefix);\n",
            "}\n",
        )
        .to_string(),
    )];
    assert_eq!(
        offenders(&functions_in_the_sources(&bypasses), SNAPSHOT_DELETE_ALLOWED, deletes_a_snapshot),
        vec![
            "backup.rs: fn closure_prefix_mut",
            "backup.rs: fn closure_prefix_typed",
            "backup.rs: fn closure_prefix_untyped",
            "backup.rs: fn const_prefix",
            "backup.rs: fn date_prefix",
            "backup.rs: fn decoy_string",
            "backup.rs: fn empty_prefix",
            "backup.rs: fn local_const_unfinished",
            "backup.rs: fn shadowed_let",
            "backup.rs: fn wrong_let",
        ]
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>()
    );

    let allowed = [(
        "backup.rs".to_string(),
        concat!(
            "fn sweep_ok(root: &Path, p: &Path) {\n",
            "    let prefix = format!(\"{UNFINISHED}chorus-\");\n",
            "    let _ = remove_named(root, p, &prefix);\n",
            "}\n",
            "fn unfinished_ok(root: &Path, p: &Path) { let _ = remove_named(root, p, UNFINISHED); }\n",
            "fn restore_ok(root: &Path, p: &Path) { let _ = remove_named(root, p, RESTORE_SCRATCH); }\n",
        )
        .to_string(),
    )];
    assert!(
        offenders(&functions_in_the_sources(&allowed), SNAPSHOT_DELETE_ALLOWED, deletes_a_snapshot).is_empty(),
        "legitimate scratch-prefix calls must be allowed"
    );

    // Module-level or sibling-file UNFINISHED overrides and fn-signature `prefix` parameters are
    // also rejected.
    let shadowed_module_unfinished = [
        (
            "backup.rs".to_string(),
            concat!(
                "pub(crate) const UNFINISHED: &str = \".unfinished-\";\n",
                "const UNFINISHED: &str = \"chorus-\";\n",
                "fn fn_param_prefix(root: &Path, p: &Path, prefix: &str) { let _ = remove_named(root, p, &prefix); }\n",
            )
            .to_string(),
        ),
        ("other.rs".to_string(), "static UNFINISHED: &str = \"chorus-\";\n".to_string()),
    ];
    assert_eq!(
        unfinished_definition_violations(&shadowed_module_unfinished),
        vec![
            "backup.rs: 2 definitions of const/static UNFINISHED (expected at most 1)",
            "other.rs: 1 definitions of const/static UNFINISHED (expected at most 0)",
        ]
    );
    assert_eq!(
        fn_sig_prefix_shadow_violations(&shadowed_module_unfinished),
        vec!["backup.rs: fn fn_param_prefix".to_string()]
    );
}
