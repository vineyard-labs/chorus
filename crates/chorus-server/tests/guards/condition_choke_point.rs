//! D-443: only identity/condition.rs interprets relationship conditions.
use crate::common;
use common::source_scan::{blank, collect_rs_files, is_ident, lex, test_module_ranges};
use std::path::Path;

fn allowed_reader(path: &str) -> bool {
    matches!(
        path,
        "crates/chorus-core/src/identity/condition.rs"
            | "crates/chorus-core/src/op.rs"
            | "crates/chorus-server/src/project.rs"
            | "crates/chorus-server/src/access/write/owner.rs"
            | "crates/chorus-core/src/identity/preview.rs"
    )
}

fn tokens(code: &[char]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < code.len() {
        let c = code[i];
        if c.is_whitespace() {
            i += 1;
        } else if is_ident(c) {
            let start = i;
            while i < code.len() && is_ident(code[i]) {
                i += 1;
            }
            out.push(code[start..i].iter().collect());
        } else if c == ':' && code.get(i + 1) == Some(&':') {
            out.push("::".into());
            i += 2;
        } else {
            out.push(c.to_string());
            i += 1;
        }
    }
    out
}

fn scan(path: &str, src: &str) -> Vec<String> {
    let mut parsed = lex(src);
    let ranges = test_module_ranges(&parsed.code);
    for &(a, b) in &ranges {
        blank(&mut parsed.code, a, b);
    }
    // Identifier tokens come from code with every string content blanked: a string literal
    // `"condition"` is handled by the literal check below, not as an identifier.
    let toks = tokens(&parsed.code);
    // Restore only the field-name literal, so indexing/get reads are recognized
    // without treating comments or example strings as executable source.
    for &(a, b) in &parsed.strings {
        if parsed.chars[a..b].iter().collect::<String>() == "condition" && !ranges.iter().any(|&(x, y)| x <= a && a < y)
        {
            parsed.code[a..b].copy_from_slice(&parsed.chars[a..b]);
        }
    }
    let code: String = parsed.code.iter().filter(|c| !c.is_whitespace()).collect();
    let allowed = allowed_reader(path);
    let mut out = Vec::new();
    // D-531: a second copy of the waiting-state or delay calculation can make
    // the server show a change before the planner releases it.
    if path != "crates/chorus-core/src/notify.rs"
        && (code.contains("fnnarrow_states(")
            || code.contains("fnstates_in(")
            || code.contains("fndelay_parts(")
            || (code.contains(".tags.iter().all(") && code.contains(".tags.contains(")))
    {
        out.push(format!("waiting state or delay rule outside notify.rs: {path}"));
    }
    if path != "crates/chorus-core/src/identity/expand.rs" && code.contains("fnone_shown_external(") {
        out.push(format!("external suppression outside expand.rs: {path}"));
    }
    let direct =
        code.match_indices(".condition").any(|(i, _)| code[i + 10..].chars().next().is_none_or(|c| !is_ident(c)));
    if !allowed
        && (direct
            || ["[\"condition\"]", ".get(\"condition\")", ".get_mut(\"condition\")"].iter().any(|p| code.contains(p)))
    {
        out.push(format!("condition read outside the choke point: {path}"));
    }
    // Destructuring/pattern bindings and bound reads use the identifier directly (F5):
    // `Relation { condition, .. }`, `Relation { condition: c, .. }`, `let condition = ...`.
    // Path segments (`condition::...`), module declarations, field declarations and the
    // default initializer in the type definition are not reads.
    for (i, t) in toks.iter().enumerate() {
        if t != "condition" {
            continue;
        }
        let prev = i.checked_sub(1).and_then(|k| toks.get(k)).map(String::as_str);
        let next = toks.get(i + 1).map(String::as_str);
        let next2 = toks.get(i + 2).map(String::as_str);
        let benign = matches!(prev, Some("." | "::" | "mod"))
            || next == Some("::")
            || (prev == Some("pub") && next == Some(":"))
            || (path == "crates/chorus-core/src/identity/mod.rs"
                && next == Some(":")
                && next2 == Some("None")
                && toks[..i].iter().rposition(|token| matches!(token.as_str(), "{" | "}")).is_some_and(|brace| {
                    let initializer = ["fn", "default", "(", ")", "-", ">", "Self", "{", "Relation", "{"];
                    toks[(brace + 1).saturating_sub(initializer.len())..=brace]
                        .iter()
                        .map(String::as_str)
                        .eq(initializer)
                }));
        if !allowed && !benign {
            out.push(format!("condition identifier read outside the choke point: {path}"));
            break;
        }
    }
    // A dynamic key (`let key = "condition"; p.get(key)`) hides the field name from the
    // syntax checks. Only the catalogue/type metadata files may spell it as a bare literal.
    let metadata = match path {
        "crates/chorus-core/src/sync.rs" => Some(r#"["since_at", "until_at", "condition", "priority", "supersedes"]"#),
        "crates/chorus-core/src/seal/classes.rs" => Some(r#"("relationship.set", "condition")"#),
        _ => None,
    };
    let literal = parsed.strings.iter().any(|&(a, b)| {
        if parsed.chars[a..b].iter().collect::<String>() != "condition" || ranges.iter().any(|&(x, y)| x <= a && a < y)
        {
            return false;
        }
        !metadata.is_some_and(|entry| {
            let Some(start) = a.checked_sub(entry.find("condition").unwrap()) else { return false };
            parsed.chars[start..].iter().copied().take(entry.len()).eq(entry.chars())
        })
    });
    if !allowed && literal {
        out.push(format!("dynamic condition field literal outside the choke point: {path}"));
    }
    // Time-rule arithmetic is part of the same choke point: only condition.rs reads schedule
    // transitions/coverage/binding clocks.
    if path != "crates/chorus-core/src/identity/condition.rs"
        && toks.iter().enumerate().any(|(i, token)| {
            matches!(token.as_str(), "transitions" | "covered_until" | "tz_clock")
                && !(i > 0 && toks[i - 1] == "pub" && toks.get(i + 1).is_some_and(|t| t == ":"))
        })
    {
        out.push(format!("time-rule arithmetic outside the choke point: {path}"));
    }
    if path.starts_with("crates/chorus-core/") {
        if parsed.code.iter().collect::<String>().split(|c: char| !is_ident(c)).any(|t| {
            matches!(
                t,
                "chrono"
                    | "chrono_tz"
                    | "iana_time_zone"
                    | "jiff"
                    | "tzdb"
                    | "tzset"
                    | "localtime"
                    | "localtime_r"
                    | "GetTimeZoneInformation"
                    | "GetDynamicTimeZoneInformation"
            )
        }) {
            out.push(format!("timezone library or OS timezone lookup in pure core: {path}"));
        }
        for token in [
            "chrono::",
            "chrono_tz",
            "iana_time_zone",
            "SystemTime::now(",
            "OffsetDateTime::now_local(",
            "get_timezone(",
            "GetTimeZoneInformation(",
            "localtime(",
            "localtime_r(",
            "tzset(",
        ] {
            if code.contains(token) {
                out.push(format!("OS time/zone in pure core: {path}: {token}"));
            }
        }
    }
    out
}

#[test]
fn conditions_have_one_choke_point_and_core_has_no_timezone_database() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in ["crates/chorus-core/src", "crates/chorus-server/src"] {
        collect_rs_files(&root.join(dir), &mut files);
    }
    let mut errors = Vec::new();
    for path in files {
        let name = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
        // Standalone test modules under `src` (e.g. identity/tests.rs) are cfg(test)-only,
        // like the inline `#[cfg(test)] mod` blocks the scanner already blanks.
        if name.ends_with("/tests.rs") {
            continue;
        }
        errors.extend(scan(&name, &std::fs::read_to_string(path).unwrap()));
    }
    let cargo = std::fs::read_to_string(root.join("crates/chorus-core/Cargo.toml")).unwrap();
    assert!(!cargo.lines().filter(|l| !l.trim_start().starts_with('#')).any(|l| {
        ["chrono", "chrono-tz", "iana-time-zone", "jiff", "tz-rs"].iter().any(|d| l.trim_start().starts_with(d))
    }));
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn guard_catches_planted_condition_and_timezone_bypasses() {
    let path = "crates/chorus-core/src/identity/expand.rs";
    for src in [
        "if row.condition.is_some() {}",
        "if row . condition == true {}",
        r#"if p["condition"] == true {}"#,
        r#"if p.get("condition").is_some() {}"#,
        "fn leak(r: Relation) { let Relation { condition, .. } = r; let _ = condition.is_some(); }",
        "fn leak(r: Relation) { let Relation { condition: c, .. } = r; let _ = c.is_some(); }",
        "fn leak(r: Relation) { let Relation { mut condition, .. } = r; let _ = condition; }",
        r#"let key = "condition"; if p.get(key).is_some() {}"#,
        "let t = rules.transitions.last().map(|x| x.0);",
        "let u = rules.covered_until;",
        "let c = rules.tz_clock;",
        "let TimeRules { transitions, .. } = rules;",
        "let TimeRules { covered_until: end, .. } = rules;",
        "if let TimeRules { tz_clock: Some(clock), .. } = rules {}",
        "use chrono::Local;",
        "use chrono as c;",
        "let t=std::time::SystemTime::now();",
        "let tz=iana_time_zone::get_timezone();",
    ] {
        assert!(!scan(path, src).is_empty(), "missed {src}");
    }
    assert!(scan(path, "// row.condition\nlet x=1; /* p[\"condition\"] */").is_empty());
    assert!(scan(path, r#"let example = "row.condition";"#).is_empty());
    assert!(scan(path, "#[cfg(test)] mod tests { fn x(){ let key = \"condition\"; row.condition; } }").is_empty());
    assert!(!scan(path, "#[cfg(test)] mod tests {}\nfn real(){row.condition;}").is_empty());
    assert!(scan("crates/chorus-core/src/identity/condition.rs", "row.condition;").is_empty());
    assert!(scan("crates/chorus-core/src/identity/condition.rs", "rules.transitions[0];").is_empty());
    assert!(!scan("crates/chorus-core/src/identity/condition.rs", "chrono::Local::now();").is_empty());
    let nested = "fn default() -> Self { if let Relation { condition: None, .. } = r {} }";
    assert!(!scan("crates/chorus-core/src/identity/mod.rs", nested).is_empty());
    for file in [path, "crates/chorus-core/src/identity/mod.rs"] {
        assert!(!scan(file, "if let Relation { condition: None, .. } = r {}").is_empty());
    }
    for file in ["crates/chorus-core/src/sync.rs", "crates/chorus-core/src/seal/classes.rs"] {
        assert!(!scan(file, r#"let key = "condition"; p.get(key);"#).is_empty());
    }
    // Allow-list entries are exact files, never any nested file with the same basename (F5).
    for allowed in [
        "crates/chorus-core/src/identity/condition.rs",
        "crates/chorus-core/src/op.rs",
        "crates/chorus-server/src/project.rs",
        "crates/chorus-server/src/access/write/owner.rs",
        "crates/chorus-core/src/identity/preview.rs",
    ] {
        assert!(scan(allowed, "row.condition;").is_empty(), "{allowed} is the allow-listed path");
    }
    for nested in [
        "crates/chorus-core/src/nested/project.rs",
        "crates/chorus-server/src/nested/owner.rs",
        "crates/chorus-core/src/identity/nested/op.rs",
        "crates/chorus-core/src/nested/preview.rs",
        "crates/chorus-core/src/identity/nested/condition.rs",
    ] {
        assert!(!scan(nested, "row.condition;").is_empty(), "nested lookalike {nested} must be scanned");
    }
}

#[test]
fn release_callers_share_the_notification_rules() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for caller in ["crates/chorus-core/src/identity/release.rs", "crates/chorus-server/src/notifier.rs"] {
        let src = std::fs::read_to_string(root.join(caller)).unwrap();
        let parsed = lex(&src);
        let code: String = parsed.code.iter().filter(|c| !c.is_whitespace()).collect();
        assert!(code.contains("notify::narrow_states("), "{caller} must use the shared state recheck");
        for planted in [
            "fn states_in() {}",
            "fn delay_parts() {}",
            "fn one_shown_external() {}",
            "let same = now.tags.iter().all(|tag| old.tags.contains(tag));",
        ] {
            assert!(!scan(caller, planted).is_empty(), "{caller}: missed {planted}");
        }
    }
}
