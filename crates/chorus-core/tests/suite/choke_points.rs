//! D-443: one choke point per question, guarded by a scan of the source.
//!
//! **What does a remapped id read as?** `identity::lineage` answers it: `heirs` turns an entry's
//! mode into heirs (§4.1's table) and `resolve` folds the remaps (§4.2). Every reader asks
//! `lineage::resolve`, and `remap::preview` asks `lineage::heirs` for the ids a remap makes
//! something read as, so the preview and the fold cannot disagree (I3p review). This scan fails
//! when core outside `lineage.rs` matches a remap's mode or folds its `past` itself.
//!
//! Two other columns of §4.1's table are their own questions and have their own one function:
//! the default `past` (`remap::past_default`) and the companions a mode ticks
//! (`remap::member_changes`). Those two may name modes; nothing else may. Test code is not
//! scanned: tests build remaps by naming modes.

use std::path::{Path, PathBuf};

/// The one module that turns modes into heirs.
const LINEAGE: &str = "identity/lineage.rs";

/// (file, function) that may name a mode, each for a column of §4.1 that is not heirs.
const OTHER_COLUMNS: &[(&str, &str)] =
    &[("identity/remap.rs", "past_default"), ("identity/remap.rs", "member_changes")];

const MODES: &[&str] = &["Dormant", "Recreated", "Replaced", "Shared", "Unknown", "Ended"];
const PASTS: &[&str] = &["Keep", "Heirs", "Both"];

#[test]
fn lineage_scan_continues_after_test_helper() {
    let src = "#[cfg(test)]\nfn helper() {}\nfn bypass() { let _ = RemapMode::Ended; }";
    assert_eq!(lineage_answers("other.rs", src).len(), 1);
}

/// Every line that answers the lineage question outside the allowed functions.
fn lineage_answers(file: &str, source: &str) -> Vec<String> {
    if file == LINEAGE {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut function = String::new();
    for (number, line) in production_lines(source) {
        let code = line.split("//").next().unwrap_or_default();
        if let Some(name) = fn_name(code) {
            function = name;
        }
        let allowed = OTHER_COLUMNS.iter().any(|(f, name)| *f == file && *name == function);
        let names_mode = MODES.iter().any(|m| code.contains(&format!("RemapMode::{m}")));
        // `past` is folded where a `Past` value is tested (a pattern or a comparison); naming one
        // as a value, as `past_default` returns it, answers nothing.
        let tests_past = PASTS.iter().any(|p| {
            let v = format!("Past::{p}");
            code.contains(&format!("{v} =>"))
                || code.contains(&format!("{v} |"))
                || code.contains(&format!("| {v}"))
                || code.contains(&format!("== {v}"))
                || code.contains(&format!("!= {v}"))
                || (code.contains("matches!") && code.contains(&v))
        });
        if (names_mode && !allowed) || tests_past {
            found.push(format!("{}: {}", number + 1, line.trim()));
        }
    }
    found
}

/// The function a line declares, if it declares one.
fn fn_name(code: &str) -> Option<String> {
    let at = code.find("fn ")?;
    if at > 0 && code.as_bytes()[at - 1].is_ascii_alphanumeric() {
        return None;
    }
    let name: String = code[at + 3..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    (!name.is_empty()).then_some(name)
}

fn sources(at: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(at).expect("module dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn only_lineage_turns_remap_modes_into_heirs() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    files.sort();
    let mut seen_lineage = false;
    let mut offenders = Vec::new();
    for path in &files {
        let rel = path.strip_prefix(&src).expect("under src").to_string_lossy().replace('\\', "/");
        // a module's test file is test code, like a `#[cfg(test)]` block
        if rel.ends_with("/tests.rs") {
            continue;
        }
        seen_lineage |= rel == LINEAGE;
        let text = std::fs::read_to_string(path).expect("read");
        for site in lineage_answers(&rel, &text) {
            offenders.push(format!("src/{rel}:{site}"));
        }
    }
    assert!(seen_lineage, "the scan did not find {LINEAGE}");
    assert!(
        offenders.is_empty(),
        "these answer what a remapped id reads as outside identity::lineage; ask lineage::heirs or \
         lineage::resolve instead (D-443):\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_lineage_scan_catches_each_way_the_rule_is_broken() {
    let file = "identity/remap.rs";
    for source in [
        // the hand copy the I3p review found
        "fn converging() {\n    RemapMode::Recreated | RemapMode::Replaced => e.to.iter().collect(),\n}",
        "fn heirs_of(e: &RemapEntry) {\n    if e.mode == RemapMode::Shared { out.extend(&e.from) }\n}",
        "fn fold() {\n    match e.past {\n        Past::Heirs => next.extend(to),\n    }\n}",
        "fn fold() {\n    if e.past == Past::Both { next.push(x) }\n}",
        "fn fold() {\n    if matches!(e.past, Past::Keep) { next.push(x) }\n}",
        // the allowed functions answer their own column only
        "fn past_default(mode: RemapMode) -> Past {\n    match e.past { Past::Heirs | Past::Both => 1 }\n}",
    ] {
        assert!(!lineage_answers(file, source).is_empty(), "{source} was not caught");
    }
    for source in [
        "fn past_default(mode: RemapMode) -> Past {\n    match mode {\n        RemapMode::Shared => Past::Both,\n    }\n}",
        "fn member_changes() {\n    let archive = match e.mode {\n        RemapMode::Dormant => archive(),\n    };\n}",
        "fn converging() {\n    let heirs = e.from.iter().flat_map(|x| lineage::heirs(e, x));\n}",
        "// RemapMode::Shared is lineage's question\nfn f() {}",
        "fn f() {}\n#[cfg(test)]\nmod tests {\n    fn g() { let m = RemapMode::Replaced; }\n}",
    ] {
        assert!(lineage_answers(file, source).is_empty(), "{source} was caught");
    }
    // the same mode match is lineage's own answer inside lineage.rs
    assert!(lineage_answers(LINEAGE, "fn heirs() {\n    RemapMode::Shared => from,\n}").is_empty());
    // and is not allowed in another file under an allowed function's name
    assert!(!lineage_answers("api.rs", "fn past_default() {\n    RemapMode::Shared => 1,\n}").is_empty());
}

// ---- the ordered maps of core come from `chorus_core::map` -------------------------------------
//
// On wasm the standard library's B-tree costs several KB per key and value type, so core's ordered
// maps and sets are `crate::map`'s: compact there, the standard ones everywhere else (D-524,
// NOTES.md). Native builds cannot tell the two apart; this scan does. Test code is scanned too, or
// it would stop compiling where a test is ever built for wasm.

/// Where the standard collections may be named: the module that chooses, and the access reference,
/// which is never in the web core.
const STANDARD_MAPS: &[&str] = &["map.rs", "map/", "access/reference/"];

/// Every path in `source` to a standard ordered collection, as `line: path`.
fn standard_maps(file: &str, source: &str) -> Vec<String> {
    if STANDARD_MAPS.iter().any(|allowed| file.starts_with(allowed)) {
        return Vec::new();
    }
    let code: String = source.lines().map(|l| l.split("//").next().unwrap_or_default().to_string() + "\n").collect();
    let mut found = Vec::new();
    // another name for the whole module would hide every later use from the scan below
    for (at, alias) in code.match_indices("collections as ") {
        found.push(format!("{}: {alias}", code[..at].matches('\n').count() + 1));
    }
    for (at, module) in code.match_indices("collections::") {
        let rest = &code[at + module.len()..];
        // the whole list of a `use`, or the one path that follows
        let path = match rest.strip_prefix('{') {
            Some(list) => list.split('}').next().unwrap_or_default(),
            None => rest.split(|c: char| !(c.is_alphanumeric() || "_:*".contains(c))).next().unwrap_or_default(),
        };
        if ["BTreeMap", "BTreeSet", "btree_map", "btree_set", "*"].iter().any(|name| path.contains(name)) {
            found.push(format!("{}: {module}{}", code[..at].matches('\n').count() + 1, path.trim()));
        }
    }
    found
}

#[test]
fn core_names_no_standard_ordered_collection() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    files.sort();
    assert!(files.iter().any(|f| f.ends_with("map.rs")), "the scan did not find map.rs");
    let mut offenders = Vec::new();
    for path in &files {
        let rel = path.strip_prefix(&src).expect("under src").to_string_lossy().replace('\\', "/");
        let text = std::fs::read_to_string(path).expect("read");
        offenders.extend(standard_maps(&rel, &text).into_iter().map(|site| format!("src/{rel}:{site}")));
    }
    assert!(
        offenders.is_empty(),
        "these name the standard BTreeMap/BTreeSet, which cost the web core its size budget; write \
         `use crate::map::{{Map as BTreeMap, Set as BTreeSet}};` (or `crate::map::Map` inline) instead:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_map_scan_catches_each_way_the_rule_is_broken() {
    for source in [
        "use std::collections::BTreeMap;",
        "use std::collections::{BTreeMap, BTreeSet, HashMap};",
        "use std::collections::{\n    HashMap,\n    BTreeSet,\n};",
        "use std::collections::btree_map::Entry;",
        "use std::collections::*;",
        "    let mut seen = std::collections::BTreeSet::new();",
        "pub struct Clocks(pub std::collections::BTreeMap<String, Hlc>);",
        "use std::{collections::BTreeMap, fmt};",
        "use alloc::collections::BTreeMap;",
        "use std::collections as c;\nfn f() { let m = c::BTreeMap::<u8, u8>::new(); }",
    ] {
        assert!(!standard_maps("sync.rs", source).is_empty(), "{source} was not caught");
        assert!(standard_maps("access/reference/world.rs", source).is_empty(), "{source} in the reference");
    }
    for source in [
        "use crate::map::{Map as BTreeMap, Set as BTreeSet};\nlet m: BTreeMap<String, i64> = BTreeMap::new();",
        "use std::collections::{HashMap, HashSet};\nlet m: BTreeMap<String, i64> = BTreeMap::new();",
        "let mut q: std::collections::VecDeque<String> =\n    BTreeSet::new().into_iter().collect();",
        "// std::collections::BTreeMap is what this was",
    ] {
        assert!(standard_maps("sync.rs", source).is_empty(), "{source} was caught");
    }
}

// ---- the held item grammar lives in `identity::held` -------------------------------------------
//
// D-443, IDENTITY §8.1: what a `held:` review id names (`held:<op>`, `#lineage`, `#unsettled`, a
// locked key) is `identity::held::parse_item`'s and `item_id`'s answer. `op::validate_new`, the
// D-037 card store (`front::review_resolution`), the front fold and the ledger ask it; a second
// parser would let one of them read an item another refuses. Test code is not scanned.

const HELD: &str = "identity/held.rs";

/// Every line of `source` outside `identity/held.rs` that spells the held item grammar itself.
fn held_grammar(file: &str, source: &str) -> Vec<String> {
    if file == HELD {
        return Vec::new();
    }
    let mut found = Vec::new();
    for (number, line) in production_lines(source) {
        let code = line.split("//").next().unwrap_or_default();
        if [
            "\"held:",
            "held:{",
            "\"#lineage",
            "\"#unsettled",
            "\"#restored",
            "#lineage\"",
            "#unsettled\"",
            "#restored\"",
        ]
        .iter()
        .any(|p| code.contains(p))
        {
            found.push(format!("{}: {}", number + 1, line.trim()));
        }
    }
    found
}

/// `source`'s lines (numbered from 0) without its `#[cfg(test)]` items: each one ends at its `;`
/// or at the brace that closes it, and the code after it is scanned again (Astra r2 L8).
fn production_lines(source: &str) -> Vec<(usize, &str)> {
    let mut lines = Vec::new();
    // inside a test item: its brace depth, and whether its body has opened yet
    let mut test_item: Option<(i32, bool)> = None;
    for (number, line) in source.lines().enumerate() {
        let code = line.split("//").next().unwrap_or_default();
        let mut rest = code;
        if test_item.is_none() {
            let Some(at) = code.find("#[cfg(test)]") else {
                lines.push((number, line));
                continue;
            };
            lines.push((number, &line[..at]));
            rest = &code[at + "#[cfg(test)]".len()..];
            test_item = Some((0, false));
        }
        let Some((depth, opened)) = test_item.as_mut() else { continue };
        for c in rest.chars() {
            match c {
                '{' => {
                    *depth += 1;
                    *opened = true;
                }
                '}' => *depth -= 1,
                ';' if !*opened && *depth == 0 => *opened = true,
                _ => {}
            }
        }
        if *opened && *depth <= 0 {
            test_item = None;
        }
    }
    lines
}

#[test]
fn only_identity_held_spells_held_item_ids() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    files.sort();
    let mut seen = false;
    let mut offenders = Vec::new();
    for path in &files {
        let rel = path.strip_prefix(&src).expect("under src").to_string_lossy().replace('\\', "/");
        if rel.ends_with("/tests.rs") {
            continue;
        }
        seen |= rel == HELD;
        let text = std::fs::read_to_string(path).expect("read");
        for site in held_grammar(&rel, &text) {
            offenders.push(format!("src/{rel}:{site}"));
        }
    }
    assert!(seen, "the scan did not find {HELD}");
    assert!(
        offenders.is_empty(),
        "these spell held item ids outside identity::held; ask held::parse_item / held::item_id / \
         held::is_item instead (D-443):\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_held_grammar_scan_catches_each_way_the_rule_is_broken() {
    for source in [
        "fn f(id: &str) -> bool { id.starts_with(\"held:\") }",
        "let item = format!(\"held:{op}\");",
        "let lineage = format!(\"{item}#lineage\");",
        "if part == \"#unsettled\" { }",
        "if part == \"#restored\" { }",
        // production code after a test helper or module is still production code (Astra r2 L8)
        "#[cfg(test)]\nfn helper() -> &'static str { \"held:op_1\" }\nfn f(id: &str) -> bool { id.starts_with(\"held:\") }",
        "#[cfg(test)]\nmod tests {\n    fn g() {\n        let _ = \"held:op_1\";\n    }\n}\n\nfn f(id: &str) -> bool { id.starts_with(\"held:\") }",
        "#[cfg(test)]\nuse std::fmt;\nfn f(id: &str) -> bool { id.starts_with(\"held:\") }",
    ] {
        assert!(!held_grammar("op.rs", source).is_empty(), "{source} was not caught");
    }
    for source in [
        "fn f(id: &str) -> bool { crate::identity::held::is_item(id) }",
        "// a \"held:\" review id is held::parse_item's",
        "fn f() {}\n#[cfg(test)]\nmod tests {\n    const X: &str = \"held:op_1\";\n}",
        "#[cfg(test)]\nmod tests {\n    fn g(x: bool) {\n        if x {\n            let _ = \"held:op_1\";\n        }\n    }\n}\nfn f() {}",
        "#[cfg(test)]\nuse std::fmt;\n#[cfg(test)]\nfn helper() -> &'static str { \"held:op_1\" }\nfn f() {}",
    ] {
        assert!(held_grammar("op.rs", source).is_empty(), "{source} was caught");
    }
    assert!(held_grammar(HELD, "pub const ITEM_PREFIX: &str = \"held:\";").is_empty());
}

// ---- which row is §3.6's bridge, and which write is a pref copy --------------------------------
//
// IDENTITY §3.6: the `member_subsystem:` pref competes only with the stable bridge, the Contains row
// with exactly the `from` member → `to` group pair at `legacy_contains_id(m)`, and only a sourced
// write that is the whole bridge is a pref copy. `identity::is_stable_bridge` and
// `identity::is_pref_copy` answer that for projection, the gate and the resolver (R2a1 r5, Astra
// High). A second site that finds the stable id, or reads `migration_source`, is re-deriving the
// answer. Every crate's `src` is scanned, up to its `#[cfg(test)] mod`: a `#[cfg(test)]` on one
// item mid-file does not end the scan.

/// (file under `crates/`, function) that may ask the question. The id's own definition, the
/// predicate, the resolver's pref competition (which asks the predicate for the row at that id), what
/// a switch would act on (likewise), and the client export writers use to name the row they write.
const BRIDGE_SITES: &[(&str, &str)] = &[
    ("chorus-core/src/identity/mod.rs", "legacy_contains_id"),
    ("chorus-core/src/identity/relations.rs", "is_stable_bridge"),
    ("chorus-core/src/identity/relations.rs", "is_sourced"),
    ("chorus-core/src/identity/expand.rs", "containment_links"),
    ("chorus-core/src/identity/expand.rs", "subsystem_link"),
    ("chorus-core/src/api.rs", "contains_row_id"),
];

/// Every line of `source` outside [`BRIDGE_SITES`] that finds the stable id or reads a write's
/// `migration_source`, as `line: text`.
fn bridge_answers(file: &str, source: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut function = String::new();
    let mut after_cfg_test = false;
    for (number, line) in source.lines().enumerate() {
        if after_cfg_test && line.trim_start().starts_with("mod ") {
            break;
        }
        after_cfg_test = line.trim_start().starts_with("#[cfg(test)]");
        let code = line.split("//").next().unwrap_or_default();
        if let Some(name) = fn_name(code) {
            function = name;
        }
        let asks = code.contains("legacy_contains_id(") || code.contains("get(\"migration_source\")");
        if asks && !BRIDGE_SITES.iter().any(|(f, name)| *f == file && *name == function) {
            found.push(format!("{}: {}", number + 1, line.trim()));
        }
    }
    found
}

#[test]
fn only_the_bridge_predicate_finds_the_stable_contains_row() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for krate in ["chorus-core", "chorus-server", "chorus-wasm", "chorus-ffi"] {
        sources(&crates.join(krate).join("src"), &mut files);
    }
    files.sort();
    let mut offenders = Vec::new();
    let mut seen = Vec::new();
    for path in &files {
        let rel = path.strip_prefix(&crates).expect("under crates").to_string_lossy().replace('\\', "/");
        // a module's test file is test code, like a `#[cfg(test)] mod`
        if rel.ends_with("/tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(path).expect("read");
        for (file, name) in BRIDGE_SITES {
            if *file == rel && text.contains(&format!("fn {name}(")) {
                seen.push(*name);
            }
        }
        offenders.extend(bridge_answers(&rel, &text).into_iter().map(|site| format!("crates/{rel}:{site}")));
    }
    for (_, name) in BRIDGE_SITES {
        assert!(seen.contains(name), "the scan did not find fn {name}: update BRIDGE_SITES");
    }
    assert!(
        offenders.is_empty(),
        "these decide which row is §3.6's bridge, or which write is a pref copy, outside \
         identity::is_stable_bridge / is_pref_copy; ask those instead (D-443):\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_bridge_scan_catches_each_way_the_rule_is_broken() {
    for (file, source) in [
        // the resolver's r4 lookup: any row at the stable id
        ("chorus-core/src/identity/expand.rs", "fn live_rows() {\n    by_id.get(legacy_contains_id(a, m).as_str())\n}"),
        ("chorus-core/src/sync.rs", "fn needs_for() {\n    if p.get(\"migration_source\").is_some() {}\n}"),
        ("chorus-server/src/project.rs", "fn apply() {\n    let id = identity::legacy_contains_id(a, m);\n}"),
        // an allowed name in another file
        ("chorus-core/src/sync.rs", "fn is_stable_bridge() {\n    legacy_contains_id(a, m)\n}"),
        // a test attribute on one item does not end the scan
        ("chorus-core/src/sync.rs", "#[cfg(test)]\nfn helper() {}\nfn f() {\n    legacy_contains_id(a, m)\n}"),
    ] {
        assert!(!bridge_answers(file, source).is_empty(), "{source} was not caught");
    }
    for (file, source) in [
        ("chorus-core/src/identity/relations.rs", "fn is_stable_bridge() {\n    row_id == legacy_contains_id(a, m)\n}"),
        ("chorus-core/src/identity/expand.rs", "fn containment_links() {\n    let r = legacy_contains_id(a, m);\n}"),
        ("chorus-core/src/sync.rs", "fn needs_for() {\n    if identity::is_sourced_link_control(o) {}\n}"),
        ("chorus-core/src/sync.rs", "/// at `legacy_contains_id(m)`\nfn f() {}"),
        ("chorus-core/src/op.rs", "const KEYS: &[&str] = &[\"migration_source\"];"),
        (
            "chorus-server/src/project.rs",
            "fn f() {}\n#[cfg(test)]\nmod tests {\n    fn g() { legacy_contains_id(a, m); }\n}",
        ),
    ] {
        assert!(bridge_answers(file, source).is_empty(), "{source} was caught");
    }
}

// ─── one reader of JSON values (`chorus_core::json`) ───

/// Where core may read a type from a `Value` other than through `json::from_value`: the signed op's strict body,
/// whose reader stays serde's own.
const OTHER_READERS: &[&str] = &["json.rs", "server_auth.rs"];

/// Where a source breaks what `json` relies on: its reader sees a type's name, its fields' names in order and each
/// field's type, and nothing else of what serde's own reader of objects knows.
fn reader_faults(file: &str, source: &str) -> Vec<String> {
    let mut faults = Vec::new();
    let mut fault = |number: usize, what: String| faults.push(format!("{}: {what}", number + 1));
    // the attributes above this line, whether one of them goes on, and the type they are in: its name, its own
    // attributes, and how deep in it we are
    let (mut above, mut open) = (String::new(), false);
    let (mut inside, mut depth) = (None::<(String, String)>, 0i32);
    for (number, line) in production_lines(source) {
        let code = line.split("//").next().unwrap_or_default().trim();
        if code.contains("serde_json::from_value") && !OTHER_READERS.contains(&file) {
            fault(number, "reads a value past json::from_value".into());
        }
        if open || code.starts_with("#[") {
            above.push_str(code);
            open = above.matches('[').count() > above.matches(']').count();
            continue;
        }
        let kind = ["struct ", "enum "].into_iter().find(|k| code.starts_with(k) || code.contains(&format!(" {k}")));
        if let (None, Some(kind), true) = (&inside, kind, above.contains("Deserialize")) {
            let name = code.split(kind).nth(1).unwrap_or_default();
            let name: String = name.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            let (refuses, says) = (above.contains("deny_unknown_fields"), above.contains("rename = \"strict\""));
            if refuses && (!says || kind == "enum ") {
                fault(number, format!("`{name}`: deny_unknown_fields needs a struct with rename = \"strict\""));
            }
            if !refuses && (says || name == "strict") {
                fault(number, format!("`{name}` goes by \"strict\" and does not deny_unknown_fields"));
            }
            depth = 0;
            inside = Some((name, std::mem::take(&mut above)));
        }
        if let Some((name, own)) = &inside {
            if above.contains("alias = ") {
                fault(number, "an alias is a name of its own to the reader".into());
            }
            for field in code.split(['{', ',']).filter_map(|f| f.split_once(": Option<")).map(|(f, _)| f.trim()) {
                let field = field.trim_start_matches("pub ").trim_start_matches("pub(crate) ");
                // the reader makes an absent Option None, so None must be what its default says
                if above.contains("default = ") && !above.contains("with = ") {
                    fault(number, format!("`{field}` has a default of its own: add deserialize_with"));
                }
                let written = source.split(&format!("impl Default for {name} {{")).nth(1);
                let written = written.and_then(|w| w.split("\n}").next()).unwrap_or_default();
                if own.contains("serde(default)")
                    && !own.contains("Default,")
                    && !own.contains("Default)")
                    && !written.contains(&format!(" {field}: None"))
                {
                    fault(number, format!("`{field}`: the Default of `{name}` must make it None"));
                }
            }
            depth += code.matches('{').count() as i32 - code.matches('}').count() as i32;
            if depth == 0 && (code.ends_with('}') || code.ends_with(';')) {
                inside = None;
            }
        }
        if !code.is_empty() {
            above.clear();
        }
    }
    faults
}

#[test]
fn what_the_json_reader_relies_on_holds_in_every_type() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    let (mut faults, mut strict) = (Vec::new(), 0);
    for path in &files {
        let rel = path.strip_prefix(&src).expect("under src").to_string_lossy().replace('\\', "/");
        if rel.ends_with("tests.rs")
            || rel.contains("/tests/")
            || rel.starts_with("access/")
            || rel.contains("conformance")
            || OTHER_READERS.contains(&rel.as_str())
        {
            continue;
        }
        let source = std::fs::read_to_string(path).expect("read");
        strict += source.matches("rename = \"strict\"").count();
        faults.extend(reader_faults(&rel, &source).into_iter().map(|f| format!("src/{rel}:{f}")));
    }
    assert!(faults.is_empty(), "see chorus_core::json:\n{}", faults.join("\n"));
    assert!(strict >= 5, "the scan no longer finds the strict types");
}

#[test]
fn the_json_reader_scan_catches_each_way_it_is_broken() {
    let faults = |s: &str| reader_faults("other.rs", s).len();
    assert_eq!(faults("let a = serde_json::from_value(v);"), 1);
    // strict and permissive types of one name: each is judged by what it says itself
    let strict = "#[derive(Deserialize)]\n#[serde(rename = \"strict\", deny_unknown_fields)]\npub struct Definition {\n    a: u8,\n}\n";
    let permissive = "#[derive(Deserialize)]\npub struct Definition {\n    a: u8,\n}\n";
    assert_eq!(faults(&format!("{strict}{permissive}")), 0);
    assert_eq!(faults(&strict.replace("rename = \"strict\", ", "")), 1, "refused nowhere");
    assert_eq!(faults(&strict.replace(", deny_unknown_fields", "")), 1, "a permissive type by the strict name");
    assert_eq!(faults(&permissive.replace("Definition", "strict")), 1, "or by its own");
    assert_eq!(faults(&strict.replace("pub struct", "pub enum")), 1, "a variant has no name to go by");
    assert_eq!(
        faults(&strict.replace("(rename = \"strict\", deny", "(\n    deny").replace("fields)]", "fields\n)]")),
        1
    );
    // an absent Option is None
    let field = |own: &str, at: &str| {
        format!("#[derive({own}Deserialize)]\n#[serde(default)]\nstruct A {{\n    {at}a: Option<u8>,\n}}\n")
    };
    assert_eq!(faults(&field("Default, ", "")), 0);
    assert_eq!(faults(&field("Default, ", "#[serde(default = \"one\")]\n")), 1);
    assert_eq!(faults(&field("Default, ", "#[serde(default = \"one\", deserialize_with = \"f\")]\n")), 0);
    let written = |v: &str| {
        format!(
            "{}impl Default for A {{\n    fn default() -> Self {{\n        A {{ a: {v} }}\n    }}\n}}\n",
            field("", "")
        )
    };
    assert_eq!((faults(&written("None")), faults(&written("Some(1)"))), (0, 1));
    assert_eq!(faults("#[derive(Deserialize)]\nstruct A {\n    #[serde(alias = \"b\")]\n    a: u8,\n}"), 1);
}
