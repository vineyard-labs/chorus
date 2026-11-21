//! Stage 1's vectors against an implementation outside this crate (E1a-3).
//!
//! `tests/stage1_vectors.py` builds every stage 1 statement, MAC, tag, fingerprint and the recovery
//! secret's framing from `docs/ENCRYPTION.md` §4.1, §4.2, §4.8 and §4.9 with nothing but Python's
//! standard library. This test runs it and holds `fixtures/crypto/` to its answer, so a vector says
//! more than "this is what core's Rust does": the two implementations agree, and neither was read
//! to write the other.
//!
//! ECDSA is the one exception: Python has no elliptic-curve arithmetic, so a signature's bytes and
//! the answer of a signature check are the device's (this crate's `p256`), as `seal_sign`'s always
//! were. The script still computes *the statement* a signature covers, and the vectors carry it.
//!
//! The script is run, not read: `python crates/chorus-core/tests/stage1_vectors.py` prints what it
//! computes, and `--write` regenerates the vectors from it, which is how they were made.

use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/crypto")
}

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/stage1_vectors.py")
}

/// The interpreter: `python` (the gate's own) or `python3` elsewhere.
fn python() -> String {
    for name in ["python", "python3"] {
        if Command::new(name).arg("--version").output().is_ok_and(|o| o.status.success()) {
            return name.to_string();
        }
    }
    panic!("no python on PATH: the stage 1 anchor needs one (the gate runs scripts/verify.py with it)");
}

/// The script's answer: `{"files": {name: expected}, "ecdsa_only": [name], "fns": [fn]}`.
/// A vector file read without serde's 128-container recursion limit: the depth vectors hold a value
/// nested exactly as deep as §3.4 allows (128) one container inside their own file.
fn read_case(text: &str) -> serde_json::Result<Value> {
    use serde::Deserialize;
    let mut parser = serde_json::Deserializer::from_str(text);
    parser.disable_recursion_limit();
    let value = Value::deserialize(&mut parser)?;
    parser.end()?;
    Ok(value)
}

fn anchor() -> Value {
    let out = Command::new(python()).arg(script()).output().expect("run the stage 1 anchor");
    assert!(
        out.status.success(),
        "stage1_vectors.py disagrees with the vectors:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("the anchor prints JSON")
}

#[test]
fn the_anchor_outside_the_crate_agrees_with_every_stage_1_vector() {
    let answer = anchor();
    let files = answer["files"].as_object().expect("files");
    assert!(files.len() >= 30, "the anchor covers {} vectors, which is too few to be stage 1", files.len());

    for (name, want) in files {
        let text = std::fs::read_to_string(fixtures().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let case: Value = read_case(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        let have = &case["expect"];
        match want {
            // a signature's vector: the anchor computes the statement, the device adds the rest
            Value::Object(members) => {
                for (key, value) in members {
                    assert_eq!(&have[key], value, "{name}: `{key}` is not what the anchor computes");
                }
            }
            other => assert_eq!(have, other, "{name} is not what the anchor computes"),
        }
    }
}

#[test]
fn every_stage_1_vector_is_one_the_anchor_covers() {
    let answer = anchor();
    let known: BTreeSet<String> =
        answer["fns"].as_array().expect("fns").iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let computed: BTreeSet<String> = answer["files"].as_object().expect("files").keys().cloned().collect();
    let ecdsa: BTreeSet<String> =
        answer["ecdsa_only"].as_array().expect("ecdsa_only").iter().map(|v| v.as_str().unwrap().to_string()).collect();
    // stage 0 cases the script also writes and compares (`stage0_cases`), some with a stage 1 `fn`
    let stage0: BTreeSet<String> =
        answer["stage0"].as_array().expect("stage0").iter().map(|v| v.as_str().unwrap().to_string()).collect();

    let mut seen = 0;
    for entry in std::fs::read_dir(fixtures()).expect("fixtures/crypto") {
        let path = entry.expect("entry").path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("read");
        let case: Value = read_case(&text).expect("json");
        let Some(fn_name) = case["fn"].as_str() else { continue };
        if !known.contains(fn_name) {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if stage0.contains(&name) {
            continue; // compared by the script's own stage 0 check
        }
        seen += 1;
        assert!(
            computed.contains(&name) || ecdsa.contains(&name),
            "{name} uses a stage 1 `fn` the anchor does not compute or declare ECDSA only, so only Rust pins it"
        );
    }
    assert_eq!(
        seen,
        computed.len() + ecdsa.len(),
        "the anchor and the folder disagree on how many stage 1 vectors there are"
    );
    assert_eq!(ecdsa.len(), 4, "only the signature vectors and their checks are ECDSA only");
}
