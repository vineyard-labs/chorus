//! Conformance fixtures (SYNC.md §9.1): `fixtures/<area>/<case>.json`.
//!
//! ```json
//! { "description": "…", "fn": "parse_markup", "args": ["**hi**", ""], "expect": { … } }
//! ```
//!
//! `fn` names a `chorus_core::api` function (or a test-only poll adapter below);
//! `args` are its string/number/bool arguments;
//! `expect` is the parsed JSON result, or `{"error": true}` when the call must fail. These files
//! are the cross-language contract: any Kotlin/TypeScript reimplementation must pass them too.
//!
//! `CHORUS_FIXTURES_BLESS=1` rewrites `expect` from the current output (review the diff!).

use std::path::{Path, PathBuf};

use chorus_core::{api, member_state, poll};
use serde_json::{Value, json};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn s(args: &[Value], i: usize) -> String {
    match &args[i] {
        Value::String(x) => x.clone(),
        other => other.to_string(), // JSON args may be given inline as objects/arrays
    }
}

/// A `u32` argument; a wrong type or a value over `u32::MAX` is `bad_input`, never a panic.
fn u32_arg(args: &[Value], i: usize) -> Result<u32, String> {
    let n = args.get(i).and_then(Value::as_u64).ok_or("bad_input")?;
    u32::try_from(n).map_err(|_| "bad_input".to_string())
}

/// The `api` entry points that only exist with the `seal` feature: `fixtures/crypto` cases naming
/// one are skipped, not run or blessed, when the feature is off.
const SEAL_ONLY: &[&str] = &[
    "seal_hkdf",
    "seal_kid",
    "seal_keypair",
    "seal_seal",
    "seal_seal_multi",
    "seal_open",
    "seal_wrap",
    "seal_unwrap",
    "seal_ecies_wrap",
    "seal_ecies_unwrap",
    "seal_mac",
    "seal_mac_verify",
    "seal_sign",
    "seal_verify",
    "seal_file_seal",
    "seal_file_open",
    "seal_op_open",
    "seal_root_mac",
    "seal_root_mac_check",
    "seal_root_sig",
    "seal_root_sig_check",
    "seal_device_mac",
    "seal_device_mac_check",
    "seal_linked",
    "seal_linked_check",
    "seal_seal_sig",
    "seal_seal_sig_check",
    "seal_token_mac",
    "seal_token_mac_check",
    "seal_recovery_mac",
    "seal_recovery_mac_check",
    "seal_approve",
    "seal_approve_check",
    "seal_request",
    "seal_request_check",
    "seal_proof",
    "seal_proof_check",
];

fn call(f: &str, a: &[Value]) -> Result<String, String> {
    match f {
        // Poll helpers without bridge exports stay test-only: no wasm size cost. See
        // fixtures/poll/README.md for the portable inputs and results.
        "poll_definition" => Ok(json!(poll::definition(&a[0]).map(|p| {
            let mut out = json!({"options": p.options, "multiple": p.multiple});
            if let Some(t) = p.closes_at {
                out["closes_at"] = json!(t);
            }
            out
        }))
        .to_string()),
        // D-136: `[definition, [early close or null, …], now]` → when each closes, and whether it is open at `now`
        "poll_closed_at" => {
            let p = poll::definition(&a[0]).ok_or("invalid poll definition")?;
            let early: Vec<Option<i64>> =
                a[1].as_array().ok_or("early closes must be an array")?.iter().map(Value::as_i64).collect();
            let now = a[2].as_i64().ok_or("now must be a number")?;
            let closed: Vec<_> = early.iter().map(|e| poll::closed_at(&p, *e)).collect();
            let open: Vec<_> = early.iter().map(|e| poll::is_open(&p, *e, now)).collect();
            Ok(json!({"closed_at": closed, "open_at": open}).to_string())
        }
        "poll_vote" => {
            let p = poll::definition(&a[0]).ok_or("invalid poll definition")?;
            let choices = poll::choices(&a[1]).ok_or("invalid choices")?;
            poll::check_vote(&p, &choices).map_err(str::to_string)?;
            Ok(json!(choices).to_string())
        }
        "poll_tally" => {
            let p = poll::definition(&a[0]).ok_or("invalid poll definition")?;
            let votes: Vec<_> =
                a[1].as_array().ok_or("votes must be an array")?.iter().filter_map(poll::choices).collect();
            let t = poll::tally(&p, votes.iter().map(Vec::as_slice));
            Ok(poll::tally_payload(&t, a[2].as_str()).to_string())
        }
        // D-138 member states, test-only like the poll adapters (fixtures/member_state/README.md)
        "member_state_parse" => Ok(json!(member_state::parse(&a[0])).to_string()),
        "member_state_shown" => {
            let st = member_state::parse(&a[0]).ok_or("no state")?;
            let left = member_state::last_leave(
                a[1].as_array()
                    .ok_or("intervals must be an array")?
                    .iter()
                    .map(|i| (i[0].as_i64().unwrap_or(0), i[1].as_i64())),
            );
            Ok(json!({"left": left, "shown": member_state::shown_own(&st, left)}).to_string())
        }
        "front_last_leaves" => {
            let ops: Vec<chorus_core::op::Op> = serde_json::from_value(a[1].clone()).map_err(|e| e.to_string())?;
            Ok(json!(chorus_core::front_effective::last_leaves(a[0].as_str().unwrap(), &ops)).to_string())
        }
        "member_state_shared" => {
            Ok(json!(member_state::parse(&a[0]).map(|st| member_state::shared_part(&st))).to_string())
        }
        "parse_markup" => api::parse_markup(&s(a, 0), &s(a, 1)),
        "to_markup" => api::to_markup(&s(a, 0)),
        "compose" => api::compose(&s(a, 0), &s(a, 1), &s(a, 2), &s(a, 3), &s(a, 4)),
        "fold_front" => api::fold_front(&s(a, 0)),
        "resolve_front_system" => api::resolve_front_system(&s(a, 0)),
        "fold_front_system" => api::fold_front_system(&s(a, 0), &s(a, 1)),
        "front_effective_history" => api::front_effective_history(&s(a, 0), &s(a, 1), &s(a, 2)),
        "named_front_daily" => api::named_front_daily(&s(a, 0), a[1].as_i64().unwrap(), &s(a, 2)),
        "read_readers_for_front" => api::read_readers_for_front(a[0].as_bool().unwrap(), &s(a, 1), &s(a, 2)),
        "project" => api::project(&s(a, 0)),
        "validate_op" => api::validate_op(&s(a, 0)).map(|k| json!(k).to_string()),
        "feed_parse" => api::feed_parse(&s(a, 0)),
        "search_parse" => api::search_parse(&s(a, 0)),
        "default_speaker" => api::default_speaker(&s(a, 0)),
        "default_speaker_for_front" => api::default_speaker_for_front(&s(a, 0), &s(a, 1), &s(a, 2), &s(a, 3)),
        "ticks_for" => api::ticks_for(&s(a, 0), &s(a, 1), &s(a, 2)),
        "ticks_upto" => api::ticks_upto(&s(a, 0), &s(a, 1)),
        "space_perms" => api::space_perms(&s(a, 0)),
        "handover_view" => api::handover_view(&s(a, 0)),
        "note_tags" => api::note_tags(&s(a, 0)),
        "search_filter" => api::search_filter(&s(a, 0), &s(a, 1), &s(a, 2)),
        "stage_plan" => api::stage_plan(&s(a, 0), &s(a, 1)),
        "adapt_color" => Ok(api::adapt_color(&s(a, 0), a[1].as_bool().unwrap_or(false), &s(a, 2))),
        "hlc_tick" => api::hlc_tick(&s(a, 0), a[1].as_u64().unwrap_or(0) as u32, a[2].as_u64().unwrap_or(0))
            .map(|h| json!(h).to_string()),
        "hlc_observe" => {
            api::hlc_observe(&s(a, 0), a[1].as_u64().unwrap_or(0) as u32, &s(a, 2), a[3].as_u64().unwrap_or(0))
                .map(|h| json!(h).to_string())
        }
        "seal_padded_len" => Ok(api::seal_padded_len(u32_arg(a, 0)?)),
        "seal_is_padded_len" => Ok(api::seal_is_padded_len(u32_arg(a, 0)?)),
        "seal_pad" => api::seal_pad(&s(a, 0)),
        "seal_unpad" => api::seal_unpad(&s(a, 0)),
        "seal_ad" => api::seal_ad(&s(a, 0)),
        "seal_classes" => api::seal_classes(&s(a, 0)),
        "seal_op_plan" => api::seal_op_plan(&s(a, 0), &s(a, 1)),
        "seal_op_reseal" => api::seal_op_reseal(&s(a, 0), &s(a, 1)),
        "seal_op_finish" => api::seal_op_finish(&s(a, 0), &s(a, 1), &s(a, 2)),
        // keyless, so it exists with or without the `seal` feature: the two refill vectors must run
        // under the default features too, not only in the gate's feature-enabled pass (fix-r4 F3)
        "seal_op_open_finish" => api::seal_op_open_finish(&s(a, 0), &s(a, 1), &s(a, 2)),
        #[cfg(feature = "seal")]
        "seal_op_open" => api::seal_op_open(&s(a, 0), &s(a, 1), &s(a, 2)),
        "seal_op_check" => api::seal_op_check(&s(a, 0)),
        "seal_classify" => api::seal_classify(&s(a, 0)),
        "seal_coordinates" => api::seal_coordinates(&s(a, 0), &s(a, 1)),
        "seal_bound" => api::seal_bound(&s(a, 0), &s(a, 1), &s(a, 2)),
        "seal_envelope_check" => api::seal_envelope_check(&s(a, 0)),
        "seal_wrap_ad" => api::seal_wrap_ad(&s(a, 0), &s(a, 1), &s(a, 2)),
        "seal_mac_statement" => api::seal_mac_statement(&s(a, 0), &s(a, 1), &s(a, 2)),
        "seal_sig_statement" => api::seal_sig_statement(&s(a, 0), &s(a, 1), u32_arg(a, 2)?, &s(a, 3)),
        "seal_kid_public" => api::seal_kid_public(&s(a, 0)),
        "seal_recovery_code" => api::seal_recovery_code(&s(a, 0)),
        "seal_recovery_code_decode" => api::seal_recovery_code_decode(&s(a, 0)),
        "seal_shamir_split" => api::seal_shamir_split(&s(a, 0), u32_arg(a, 1)?, u32_arg(a, 2)?, &s(a, 3)),
        "seal_shamir_combine" => api::seal_shamir_combine(&s(a, 0)),
        "seal_file_plan" => api::seal_file_plan(u32_arg(a, 0)?, &s(a, 1)),
        // stage 1's records: statements always, MACs, signatures and tags with the ciphers
        "seal_root_fields" => api::seal_root_fields(&s(a, 0)),
        "seal_linked_statement" => api::seal_linked_statement(&s(a, 0)),
        "seal_seal_sig_input" => api::seal_seal_sig_input(&s(a, 0)),
        "seal_recovery_secret" => api::seal_recovery_secret(&s(a, 0)),
        "seal_recovery_secret_decode" => api::seal_recovery_secret_decode(&s(a, 0)),
        "seal_approve_code" => api::seal_approve_code(&s(a, 0)),
        "seal_approve_code_decode" => api::seal_approve_code_decode(&s(a, 0)),
        "seal_fingerprint" => api::seal_fingerprint(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_root_mac" => api::seal_root_mac(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_root_mac_check" => api::seal_root_mac_check(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_root_sig" => api::seal_root_sig(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_root_sig_check" => api::seal_root_sig_check(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_device_mac" => api::seal_device_mac(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_device_mac_check" => api::seal_device_mac_check(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_linked" => api::seal_linked(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_linked_check" => api::seal_linked_check(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_seal_sig" => api::seal_seal_sig(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_seal_sig_check" => api::seal_seal_sig_check(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_token_mac" => api::seal_token_mac(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_token_mac_check" => api::seal_token_mac_check(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_recovery_mac" => api::seal_recovery_mac(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_recovery_mac_check" => api::seal_recovery_mac_check(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_approve" => api::seal_approve(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_approve_check" => api::seal_approve_check(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_request" => api::seal_request(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_request_check" => api::seal_request_check(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_proof" => api::seal_proof(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_proof_check" => api::seal_proof_check(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_hkdf" => api::seal_hkdf(&s(a, 0), &s(a, 1)),
        #[cfg(feature = "seal")]
        "seal_kid" => api::seal_kid(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_keypair" => api::seal_keypair(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_seal" => api::seal_seal(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_seal_multi" => api::seal_seal_multi(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_open" => api::seal_open(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_wrap" => api::seal_wrap(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_unwrap" => api::seal_unwrap(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_ecies_wrap" => api::seal_ecies_wrap(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_ecies_unwrap" => api::seal_ecies_unwrap(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_mac" => api::seal_mac(&s(a, 0), &s(a, 1)),
        #[cfg(feature = "seal")]
        "seal_mac_verify" => api::seal_mac_verify(&s(a, 0), &s(a, 1), &s(a, 2)),
        #[cfg(feature = "seal")]
        "seal_sign" => api::seal_sign(&s(a, 0), &s(a, 1)),
        #[cfg(feature = "seal")]
        "seal_verify" => api::seal_verify(&s(a, 0), &s(a, 1), &s(a, 2)),
        #[cfg(feature = "seal")]
        "seal_file_seal" => api::seal_file_seal(&s(a, 0)),
        #[cfg(feature = "seal")]
        "seal_file_open" => api::seal_file_open(&s(a, 0)),
        other => Err(format!("unknown fn {other}")),
    }
}

fn is_json(s: &str) -> Option<Value> {
    unbounded(s).ok()
}

/// A JSON text read without serde's 128-container recursion limit: a depth vector holds a value
/// nested exactly as deep as §3.4 allows (128) inside its own file and answer.
fn unbounded(s: &str) -> serde_json::Result<Value> {
    use serde::Deserialize;
    let mut parser = serde_json::Deserializer::from_str(s);
    parser.disable_recursion_limit();
    let value = Value::deserialize(&mut parser)?;
    parser.end()?;
    Ok(value)
}

#[test]
fn fixtures_pass() {
    let bless = std::env::var("CHORUS_FIXTURES_BLESS").is_ok();
    let mut files = Vec::new();
    for area in std::fs::read_dir(root()).expect("fixtures dir") {
        let area = area.expect("entry").path();
        // `access` has its own runner; `remap_batch` and `remap_batch_v2` are what the apps' remap sheets write
        // (`tests/remap_batch.rs` gives its batches to core); `upgrade_recovery` is an older build's
        // saved state (`tests/upgrade_recovery.rs`); `schedule` holds time_rules renewal vectors run
        // by `schedule`'s `shared_renewal_contract` and the web/Android conformance suites;
        // `identity_preview` is run by `tests/suite/identity_preview.rs` and both clients' bridge matrices;
        // `subsystem_switches` is what the apps' switches write (`tests/suite/subsystem_switches.rs`);
        // `sync` is a device's steps through a lost chat (`src/sync/kept/tests/shared.rs`, and both clients)
        let own_runner = matches!(
            area.file_name().and_then(|n| n.to_str()),
            Some(
                "access"
                    | "identity_preview"
                    | "remap_batch"
                    | "remap_batch_v2"
                    | "schedule"
                    | "subsystem_switches"
                    | "sync"
                    | "upgrade_recovery"
            )
        );
        if area.is_dir() && !own_runner {
            for f in std::fs::read_dir(&area).expect("area dir") {
                let f = f.expect("entry").path();
                // `fixtures/keys/alg.json` (D-504) and `root.json` (D-508, D-511; ENCRYPTION §11.2) are
                // tables of cases over base records, not one `fn` call: `keys::records`' tests and the
                // server's `keys_ops` run them
                if f.extension().is_some_and(|e| e == "json")
                    && !f.ends_with("keys/alg.json")
                    && !f.ends_with("keys/root.json")
                    // Multi-case protocol and resolver vectors have dedicated runners in
                    // tests/suite/welcome_caps.rs and api::tests::r2r_tests::device_chat_vectors.
                    && !f.ends_with("welcome_caps/cases.json")
                    && !f.ends_with("device_chat/cases.json")
                {
                    files.push(f);
                }
            }
        }
    }
    files.sort();
    assert!(!files.is_empty(), "no fixtures found");
    let mut failures = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path).expect("read");
        let mut case: Value = unbounded(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let f = case["fn"].as_str().unwrap_or_default().to_string();
        if !cfg!(feature = "seal") && SEAL_ONLY.contains(&f.as_str()) {
            continue; // not compiled without the feature: not run, not blessed, not failed
        }
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let got = match call(&f, &args) {
            Ok(out) => is_json(&out).unwrap_or(Value::String(out)),
            Err(e) => json!({"error": true, "message": e}),
        };
        if bless {
            case["expect"] = got;
            let pretty = serde_json::to_string_pretty(&case).expect("json") + "\n";
            std::fs::write(path, pretty).expect("write");
            continue;
        }
        // `fixtures/crypto` pins the stable error code too; the other folders accept any error.
        let code_exact = path.parent().and_then(Path::file_name).and_then(|area| area.to_str()) == Some("crypto");
        let expect = &case["expect"];
        let ok = if expect.get("error") == Some(&Value::Bool(true)) {
            got.get("error").is_some() && (!code_exact || got.get("message") == expect.get("message"))
        } else {
            &got == expect
        };
        if !ok {
            failures.push(format!("{}\n  expected {expect}\n  got      {got}", path.display()));
        }
    }
    assert!(failures.is_empty(), "{} fixture(s) failed:\n{}", failures.len(), failures.join("\n"));
}
