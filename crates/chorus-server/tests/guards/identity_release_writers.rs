fn copied_policy(source: &str) -> bool {
    source.contains("bucket.unassign")
        || source.contains("bucket.*")
        || source.contains("bucket.%")
        || source.contains("fn changes_policy(")
}

// Only the membership dispatcher needs the assignee id for both changes. Keep
// scanning the rest of the file, including a second copy of the same match.
fn copied_release_policy(source: &str) -> bool {
    let Some((before, rest)) = source.split_once("fn rejudge_bucket(") else {
        return copied_policy(source);
    };
    let Some((body, after)) = rest.split_once("fn rejudge_membership(") else {
        return copied_policy(source);
    };
    copied_policy(before)
        || copied_policy(&body.replacen(r#""bucket.assign" | "bucket.unassign" => {"#, "", 1))
        || copied_policy(after)
}

// Parking asks the notifier's policy_edit and access::identity's classifier, and keeps no pref list.
fn routes_through_choke_points(source: &str) -> bool {
    // Pin the decision through its return and the complete access-only allow-list.
    // Checking only for call names lets an extra condition silently veto either call.
    let compact = |s: &str| s.split_whitespace().collect::<String>();
    let code = compact(source);
    let decision = r#"let mut st = c.prepare_cached(
        "SELECT kind,payload FROM op WHERE scope=?1 AND seq>?2 AND status='applied' AND kind NOT GLOB 'message.*'",
    )?;
    for scope in scopes {
        let mut rows = st.query(params![scope, self.seq])?;
        while let Some(row) = rows.next()? {
            let (kind, payload) = (row.get::<_, String>(0)?, serde_json::from_str(&row.get::<_, String>(1)?)?);
            if crate::notifier::policy_edit(&kind, &payload)
        || (kind != "member.set" && crate::access::identity::changes_config(&kind, &payload))
        || extra_access_edit(&kind, &payload) { return Ok(false); }
        }
    }
    Ok(true)"#;
    let extra = r#"fn extra_access_edit(kind: &str, payload: &serde_json::Value) -> bool {
        match kind {
            "member.set" => ["visibility", "field_visibility", "is_locked"].iter().any(|key| payload.get(key).is_some()),
            "account.set" | "front.define" | "front.layer" | "admin.purge" => true,
            _ => matches!(kind.split_once('.'), Some(("follow" | "space" | "identity" | "policy" | "time_rules" | "blend", _))),
        }
    }"#;
    // Purge has a separate historical selector. No Config family belongs in parking SQL or Rust.
    let parking = source.split_once("pub(crate) const PURGE_VIEWER").map_or(source, |(_, rest)| rest);
    code.contains(&compact(decision))
        && code.contains(&compact(extra))
        && ![
            "identity_pref",
            "pref.",
            "follow_ceiling",
            "fronting_layers",
            "relationship.",
            "reltype.",
            "remap.",
            "group.",
            "state.",
            "system.set",
            "member.create",
            "member.archive",
            "member.unarchive",
            "member.delete",
            "member.restore",
        ]
        .iter()
        .any(|s| parking.contains(s))
}

fn bypass(source: &str) -> bool {
    let sql = source.to_ascii_lowercase().replace(['"', '\u{60}', '[', ']', '\\'], "");
    // Ban references themselves, including consts used in formatted SQL.
    sql.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|w| {
        matches!(
            w,
            "identity_baseline_hidden"
                | "identity_release_viewer"
                | "identity_release_space"
                | "identity_companion_stage"
        )
    })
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
                if path.ends_with("src/identity_release.rs") {
                    assert!(!copied_release_policy(&source));
                } else if !path.ends_with("src/notifier.rs") && !path.ends_with("src/access/identity.rs") {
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
    let good = include_str!("../../src/identity_release.rs");
    assert!(routes_through_choke_points(good));
    assert!(copied_release_policy(&format!(r#"{good} "bucket.assign" | "bucket.unassign" => {{"#)));
    assert!(!routes_through_choke_points("notifier::policy_edit(a)"));
    assert!(!routes_through_choke_points(&format!("{good} kind GLOB 'pref.*'")));
    assert!(!routes_through_choke_points(&format!("{good} key == \"identity.fronting_layers\"")));
    for (needle, replacement) in [
        ("WHERE scope=?1", "WHERE json_extract(payload,'$.key') != 'identity.limit' AND scope=?1"),
        ("WHERE scope=?1", "WHERE kind NOT GLOB 'relation*' AND scope=?1"),
        (
            "if crate::notifier::policy_edit",
            "if kind.starts_with(\"rel\") { continue; } if crate::notifier::policy_edit",
        ),
        ("WHERE scope=?1", "WHERE kind GLOB 'relationship.*' OR scope=?1"),
        (r#""is_locked""#, r#""is_locked", "name""#),
        ("if crate::notifier::policy_edit", "if false && crate::notifier::policy_edit"),
        (
            r#"kind != "member.set""#,
            r#"kind != "member.set" && payload.get("key").and_then(serde_json::Value::as_str) != Some("identity.limit")"#,
        ),
    ] {
        let planted = good.replace(needle, replacement);
        assert_ne!(planted, good);
        assert!(!routes_through_choke_points(&planted), "accepted {replacement}");
    }
    for sql in [
        "DELETE FROM identity_baseline_hidden",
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
