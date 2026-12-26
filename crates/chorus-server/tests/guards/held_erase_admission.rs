//! D-443 guard for I2a2c step 7 (IDENTITY §8.7): who may delete a held change for good is answered in one
//! place, `ingest::admit_erase_group`, from `Ledger::never_applied`; a device's advisory answer is core's
//! `api::held_answer` (`replica::held`). The scan fails when a shipped source
//! 1. reads `never_applied` anywhere else;
//! 2. makes an `Admitted`, which is what the purge takes, or calls the purge, or the admission, elsewhere;
//! 3. writes the marked tombstone on the server outside that one function of the purge, or uses the registry's
//!    kind for it (`TargetKind::NeverAppliedHeldOp`) elsewhere;
//! 4. asks what the server's own record says was deleted (step 9: `purge::on_record`, the deny-list and
//!    `purge.log`) in a function that is not named here, or spells the deny-list's key or the log's name elsewhere.
//!
//! The matrix over every caller is `app/sync/tests/held_erase.rs`, and of 4 `app/sync/tests/held_restore.rs`.

use crate::common;

use common::source_scan::{blank, block_end, collect_prod_rs_files, is_ident, keyword_at, lex, test_module_ranges};
use std::path::{Path, PathBuf};

const ERASE: &str = "crates/chorus-server/src/ingest/erase.rs";
const INGEST: &str = "crates/chorus-server/src/ingest.rs";
const PURGE: &str = "crates/chorus-server/src/purge/held_change.rs";
const RECORD: &str = "crates/chorus-server/src/purge/on_record.rs";
const PURGES: &str = "crates/chorus-server/src/purge.rs";
const BACKUP: &str = "crates/chorus-server/src/backup.rs";
const REGISTRY: &str = "crates/chorus-server/src/data_locations.rs";
const FOLD: &str = "crates/chorus-core/src/identity/held.rs";
const SERVER_HELD: &str = "crates/chorus-server/src/held.rs";
const DEVICE: &str = "crates/chorus-core/src/replica/held.rs";

/// A word, and the functions (`""`: outside any) whose bodies or signatures may have it.
type Rule = (&'static str, &'static [(&'static str, &'static str)]);

const RULES: &[Rule] = &[
    ("pause_denial", &[(ERASE, "pause_denial"), (INGEST, "judge")]),
    (
        "PAUSE_KEY",
        &[
            (SERVER_HELD, ""),
            (SERVER_HELD, "review_paused"),
            ("crates/chorus-server/src/health.rs", "snapshot_db"),
            (ERASE, "pause_denial"),
            ("crates/chorus-server/src/main.rs", "main"),
        ],
    ),
    (
        "never_applied",
        &[
            // what a push keeps of it: the field, what fills it and the one question
            (ERASE, ""),
            (ERASE, "read"),
            (ERASE, "admits"),
            // what fills it: the field, and the fold of the whole log
            (FOLD, ""),
            (FOLD, "finish"),
            // the frontier's fold, which must not answer it
            (SERVER_HELD, "fold_stored"),
            // `held_answer`: its view's field, what fills it and the one question
            (DEVICE, ""),
            (DEVICE, "view"),
            (DEVICE, "complete"),
            (DEVICE, "can_erase"),
        ],
    ),
    // the answer over the whole log, read once for a push
    ("load_ledger_to_erase", &[(SERVER_HELD, "load_ledger_to_erase"), (ERASE, "read")]),
    // and over the frontier, which says a quarantine without reading the log
    (
        "load_frontier_to_erase",
        &[(SERVER_HELD, "load_frontier_to_erase"), (ERASE, "read_ahead"), (ERASE, "admit_erase_group")],
    ),
    ("admit_erase_group", &[(ERASE, "admit_erase_group"), (INGEST, ""), (INGEST, "judge")]),
    (
        "erase_never_applied_held_op",
        &[
            (PURGE, "erase_never_applied_held_op"),
            (PURGES, ""), // the re-export
            (INGEST, "judge"),
            // a restore, of what is on record
            (RECORD, ""),
            (RECORD, "again"),
        ],
    ),
    ("admit_on_record", &[(ERASE, "admit_on_record"), (INGEST, ""), (RECORD, "again")]),
    // what the server's own record says of an op that the log doesn't have
    (
        "deleted_on_record",
        &[
            (RECORD, "deleted_on_record"),
            (PURGES, ""),
            // a copy of it, an erase of it, a placement for it
            (RECORD, "as_recorded"),
            (ERASE, "standing_target"),
            (ERASE, "replaces_erased"),
            // the door into the log
            ("crates/chorus-server/src/oplog.rs", "insert_with_unproven"),
            (RECORD, "settled"),
        ],
    ),
    // the two ways an op comes in
    (
        "as_recorded",
        &[
            (RECORD, "as_recorded"),
            (PURGES, ""),
            (INGEST, "accept_op"),
            ("crates/chorus-server/src/import.rs", "import_account"),
        ],
    ),
    // the one reader of the log's lines
    ("replay_held_erases", &[(PURGES, ""), (BACKUP, "stage")]),
    ("log_path", &[(PURGES, "log_path"), (PURGES, "copy_log"), (PURGES, "append_once")]),
    ("copy_log", &[(PURGES, "copy_log"), (RECORD, "replay")]),
    ("deny_key", &[(RECORD, "deny_key"), (RECORD, "deleted_on_record"), (RECORD, "again"), (RECORD, "deleted_there")]),
    // the registry's rules for it, and what is run by them
    ("NeverAppliedHeldOp", &[(REGISTRY, ""), (REGISTRY, "erase_table"), (PURGE, "erase_never_applied_held_op")]),
    ("select_held", &[(REGISTRY, "select_held"), (PURGE, "erase_never_applied_held_op")]),
];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The strings of a shipped source, those of its inline test modules left out.
fn strings(text: &str) -> Vec<String> {
    let lexed = lex(text);
    let tests = test_module_ranges(&lexed.code);
    let shipped = lexed.strings.iter().filter(|(at, _)| !tests.iter().any(|(from, to)| (from..to).contains(&at)));
    shipped.map(|&(from, to)| lexed.chars[from..to].iter().collect()).collect()
}

/// A shipped source without comments, strings and inline test modules.
fn code(text: &str) -> Vec<char> {
    let mut out = lex(text).code;
    for (from, to) in test_module_ranges(&out.clone()) {
        blank(&mut out, from, to);
    }
    out
}

/// Every function of `code`: its name, and from its `fn` to the end of its body.
fn functions(code: &[char]) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    for at in keyword_at(code, "fn") {
        let name: String =
            code[at + 2..].iter().skip_while(|c| c.is_whitespace()).take_while(|c| is_ident(**c)).collect();
        let Some(open) = (at..code.len()).find(|&i| matches!(code[i], '{' | ';')) else { continue };
        if code[open] == '{' && !name.is_empty() {
            out.push((name, at, block_end(code, open)));
        }
    }
    out
}

/// Where `word` stands as a whole word, and in which function (the innermost; `""` outside any).
fn uses(code: &[char], word: &str) -> Vec<String> {
    let word: Vec<char> = word.chars().collect();
    let fns = functions(code);
    (0..code.len().saturating_sub(word.len()))
        .filter(|&i| {
            code[i..].starts_with(&word)
                && !(i > 0 && is_ident(code[i - 1]))
                && !code.get(i + word.len()).copied().is_some_and(is_ident)
        })
        .map(|i| {
            let inner =
                fns.iter().filter(|(_, from, to)| (*from..*to).contains(&i)).min_by_key(|(_, from, to)| to - from);
            inner.map(|(name, ..)| name.clone()).unwrap_or_default()
        })
        .collect()
}

fn violations(rel: &str, text: &str) -> Vec<String> {
    if !rel.ends_with(".rs") {
        let asks = text.contains("never_applied") || text.contains("neverApplied");
        return if asks { vec![format!("{rel} reads `never_applied`")] } else { Vec::new() };
    }
    let code = code(text);
    let mut out = Vec::new();
    for (word, allowed) in RULES {
        for f in uses(&code, word) {
            if !allowed.contains(&(rel, f.as_str())) {
                out.push(format!("{rel}: `{word}` in fn `{f}`"));
            }
        }
    }
    let server = rel.starts_with("crates/chorus-server/");
    // the deny-list's key, and the log's path (`main.rs` prints it)
    for s in strings(text).iter().filter(|_| server) {
        let deny = s.contains("held_erase_deny") && ![RECORD, REGISTRY].contains(&rel);
        if (s == "held_paused" && rel != SERVER_HELD)
            || deny
            || (s == "purge.log" && ![PURGES, REGISTRY, "crates/chorus-server/src/main.rs"].contains(&rel))
        {
            out.push(format!("{rel} names `{s}`"));
        }
    }
    let eraser =
        |f: &String| (rel == PURGE && f == "erase_never_applied_held_op") || (rel == RECORD && f == "as_recorded");
    if server && !uses(&code, "held_erased_payload").iter().all(eraser) {
        out.push(format!("{rel} writes a held change's tombstone"));
    }
    // `Admitted { .. }` as an expression; the type's own item and its `impl` are no maker
    let tight: String = code.iter().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    let made = tight.matches("Admitted {").count()
        - tight.matches("struct Admitted {").count()
        - tight.matches("impl Admitted {").count();
    // for a push, and for a restore
    if server && made != if rel == ERASE { 2 } else { 0 } {
        out.push(format!("{rel} makes an `Admitted` {made} times"));
    }
    out
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            collect(&path, out);
        } else if [".ts", ".js", ".svelte", ".kt"].iter().any(|x| name.ends_with(x)) && !name.contains(".test.") {
            out.push(path);
        }
    }
}

/// A word of the rules, the file and the function it is in.
type Seen = (&'static str, String, String);

/// What is wrong in the shipped sources of the repository at `root`, how many files that is (Rust, all), and
/// where each word of the rules is.
fn scan(root: &Path) -> (Vec<String>, [usize; 2], Vec<Seen>) {
    let mut files = Vec::new();
    for krate in ["chorus-core", "chorus-server", "chorus-wasm", "chorus-ffi"] {
        collect_prod_rs_files(&root.join("crates").join(krate).join("src"), &mut files);
    }
    let rust = files.len();
    collect(&root.join("web/src"), &mut files);
    collect(&root.join("android/app/src/main"), &mut files);
    let count = [rust, files.len()];
    let (mut found, mut seen) = (Vec::new(), Vec::new());
    for path in files {
        let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        let text = std::fs::read_to_string(&path).unwrap();
        found.extend(violations(&rel, &text));
        if rel.ends_with(".rs") {
            let code = code(&text);
            for (word, _) in RULES {
                seen.extend(uses(&code, word).into_iter().map(|f| (*word, rel.clone(), f)));
            }
        }
    }
    (found, count, seen)
}

#[test]
fn a_held_erase_is_admitted_in_one_place() {
    let (found, [rust, all], seen) = scan(&repo());
    assert!(rust > 100 && all > rust + 70, "{rust} {all}");
    assert_eq!(found, Vec::<String>::new());
    // each place the rules name is still there, so none is a door left open; each is asked once
    for (word, allowed) in RULES {
        for (file, f) in *allowed {
            assert!(seen.iter().any(|(w, r, g)| w == word && r == file && g == f), "no `{word}` in {file} `{f}`");
        }
    }
    for word in ["pause_denial", "admit_erase_group", "erase_never_applied_held_op"] {
        let calls = seen.iter().filter(|(w, r, f)| *w == word && r == INGEST && f == "judge").count();
        assert_eq!(calls, 1, "`judge` asks `{word}` once");
    }
}

/// A shipped module is scanned wherever it lies: that a folder is called `tests` makes it no test.
#[test]
fn planted_bypass_in_a_folder_called_tests() {
    let dir = common::TestDir::new("held-erase-scan");
    for krate in ["chorus-core", "chorus-server", "chorus-wasm", "chorus-ffi"] {
        std::fs::create_dir_all(dir.join("crates").join(krate).join("src/ingest/tests")).unwrap();
    }
    for other in ["web/src", "android/app/src/main"] {
        std::fs::create_dir_all(dir.join(other)).unwrap();
    }
    let src = dir.join("crates/chorus-server/src");
    let bypass = "fn f(l: &Ledger, op: &str) -> bool { l.never_applied.contains(op) }";
    std::fs::write(src.join("ingest/tests/x.rs"), bypass).unwrap();
    std::fs::write(src.join("ingest/tests.rs"), "mod x;").unwrap();
    std::fs::write(src.join("ingest.rs"), "mod tests;").unwrap();
    assert_eq!(scan(dir.path()).0.len(), 1, "shipped");
    std::fs::write(src.join("ingest.rs"), "#[cfg(test)]\nmod tests;").unwrap();
    assert_eq!(scan(dir.path()).0, Vec::<String>::new(), "a test's");
}

#[test]
fn planted_bypass() {
    let erase = std::fs::read_to_string(repo().join(ERASE)).unwrap();
    assert_eq!(violations(ERASE, &erase), Vec::<String>::new());
    for file in [PURGE, RECORD, PURGES] {
        let text = std::fs::read_to_string(repo().join(file)).unwrap();
        assert_eq!(violations(file, &text), Vec::<String>::new());
    }
    let again = "fn f() -> Admitted { let it = Admitted { account, op_id }; it }";
    for (rel, planted) in [
        (INGEST, "fn early() { push.erases.pause_denial(conn, o, false); }"),
        (ERASE, r#"fn ahead() { meta(conn, "held_paused"); }"#),
        ("crates/chorus-server/src/purge.rs", "fn may(l: &Ledger, op: &str) -> bool { l.never_applied.contains(op) }"),
        (
            "crates/chorus-server/src/ingest.rs",
            "fn judge(l: &Ledger) -> bool { l\n    .never_applied\n    .is_empty() }",
        ),
        (ERASE, "fn other(l: &Ledger) -> bool { l.never_applied.is_empty() }"),
        ("crates/chorus-core/src/api.rs", "fn f(l: Ledger) { let Ledger { never_applied, .. } = l; }"),
        (
            "crates/chorus-server/src/app/http.rs",
            "fn erase(c: &Connection) { purge::erase_never_applied_held_op(c, &a); }",
        ),
        ("crates/chorus-server/src/ingest.rs", "fn store() { crate::purge::erase_never_applied_held_op(conn, &a); }"),
        ("crates/chorus-server/src/app/sync.rs", "fn push() { ingest::admit_erase_group(conn, &o, None, false); }"),
        ("crates/chorus-server/src/ingest.rs", again),
        ("crates/chorus-server/src/import.rs", "fn f(o: &mut Op) { o.payload = op::held_erased_payload(); }"),
        (PURGE, "fn finish(c: &Connection) { write(c, chorus_core::op::held_erased_payload()); }"),
        ("crates/chorus-server/src/purge.rs", "fn run(c: &Connection) { write(c, op::held_erased_payload()); }"),
        (
            "crates/chorus-server/src/purge.rs",
            "fn kind(&self) -> TargetKind { match self { Target::Op(_) => TargetKind::NeverAppliedHeldOp } }",
        ),
        ("crates/chorus-server/src/app/http.rs", "fn erase(c: &Connection) { data_locations::select_held(c, op, a); }"),
        // what the record says, asked or answered elsewhere
        (INGEST, "fn judge(c: &Connection) { if purge::deleted_on_record(c, &o.scope, &o.id)? { return ok(o); } }"),
        (INGEST, "fn judge(c: &Connection) { purge::as_recorded(c, &mut o)?; }"),
        ("crates/chorus-server/src/app/http.rs", "fn f(c: &Connection) { purge::as_recorded(c, &mut o)?; }"),
        ("crates/chorus-server/src/ingest.rs", "fn accept_op() { crate::ingest::admit_on_record(c, a, &o, &p)?; }"),
        (
            "crates/chorus-server/src/project.rs",
            "fn f(c: &Connection) { meta(c, &format!(\"held_erase_deny:{id}\")); }",
        ),
        ("crates/chorus-server/src/ingest.rs", "fn f(d: &Path) { std::fs::read(d.join(\"purge.log\")); }"),
        (RECORD, "fn again(c: &Connection) { write(c, op::held_erased_payload()); }"),
        (BACKUP, "fn restore() { crate::purge::replay_held_erases(&conn, old, into)?; }"),
        (PURGES, "fn state(c: &Config) { std::fs::read(log_path(c)); }"),
        ("web/src/lib/held.ts", "if (ledger.never_applied.has(op)) erase(op)"),
        ("android/app/src/main/kotlin/X.kt", "ledger.neverApplied.contains(op)"),
    ] {
        assert!(!violations(rel, planted).is_empty(), "accepted in {rel}: {planted}");
    }
    assert!(!violations(ERASE, &format!("{erase}\n{again}\n")).is_empty(), "a second maker beside the first");
    // comments, strings, tests and longer names ask nothing
    let quiet = "// never_applied\nfn f() { let s = \"never_applied\"; my_never_applied(); }\n#[cfg(test)]\nmod tests { fn f(l: Ledger) { l.never_applied; } }\n";
    assert_eq!(violations("crates/chorus-server/src/purge.rs", quiet), Vec::<String>::new());
}
