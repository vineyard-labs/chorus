//! D-443: only identity/condition.rs interprets relationship conditions.
mod common;
use common::source_scan::{blank, collect_rs_files, is_ident, lex, test_module_ranges};
use std::path::Path;

fn scan(path: &str, src: &str) -> Vec<String> {
    let mut parsed = lex(src);
    let ranges = test_module_ranges(&parsed.code);
    for &(a, b) in &ranges {
        blank(&mut parsed.code, a, b);
    }
    // Restore only the field-name literal, so indexing/get reads are recognized
    // without treating comments or example strings as executable source.
    for &(a, b) in &parsed.strings {
        if parsed.chars[a..b].iter().collect::<String>() == "condition" && !ranges.iter().any(|&(x, y)| x <= a && a < y)
        {
            parsed.code[a..b].copy_from_slice(&parsed.chars[a..b]);
        }
    }
    let code: String = parsed.code.iter().filter(|c| !c.is_whitespace()).collect();
    let allowed = path.ends_with("/identity/condition.rs")
        || ["op.rs", "project.rs", "ingest.rs", "preview.rs"].iter().any(|n| path.ends_with(&format!("/{n}")));
    let mut out = Vec::new();
    let direct =
        code.match_indices(".condition").any(|(i, _)| code[i + 10..].chars().next().is_none_or(|c| !is_ident(c)));
    if !allowed
        && (direct
            || ["[\"condition\"]", ".get(\"condition\")", ".get_mut(\"condition\")"].iter().any(|p| code.contains(p)))
    {
        out.push(format!("condition read outside the choke point: {path}"));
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
        "use chrono::Local;",
        "use chrono as c;",
        "let t=std::time::SystemTime::now();",
        "let tz=iana_time_zone::get_timezone();",
    ] {
        assert!(!scan(path, src).is_empty(), "missed {src}");
    }
    assert!(scan(path, "// row.condition\nlet x=1; /* p[\"condition\"] */").is_empty());
    assert!(scan(path, r#"let example = "row.condition";"#).is_empty());
    assert!(scan(path, "#[cfg(test)] mod tests { fn x(){ row.condition; } }").is_empty());
    assert!(!scan(path, "#[cfg(test)] mod tests {}\nfn real(){row.condition;}").is_empty());
    assert!(scan("crates/chorus-core/src/identity/condition.rs", "row.condition;").is_empty());
    assert!(!scan("crates/chorus-core/src/identity/condition.rs", "chrono::Local::now();").is_empty());
}
