//! The envelope that replaces a plain JSON value at its path (ENCRYPTION.md §3.1).
//!
//! ```json
//! {"$s":1,"c":"…","k":"<kid, 22>","n":"<nonce, 16>"}
//! {"$s":1,"c":"…","n":"…","w":[["<kid>","<wrap, 80>"],…]}
//! ```
//!
//! Parsing is strict: no other keys, exactly one of `k` and `w`, every length checked. A `$s`
//! this build doesn't know is [`Error::NewerVersion`], which a reader shows as "needs a newer
//! Chorus" instead of failing the record.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::enc::{b64, unb64, unb64_arr};
use super::error::{Error, Result};

pub const VERSION: u64 = 1;
pub const KID_LEN: usize = 16;
pub const NONCE_LEN: usize = 12;
pub const TAG_LEN: usize = 16;
/// A symmetric wrap of a 32-byte content key: nonce, key, tag.
pub const KEY_WRAP_LEN: usize = NONCE_LEN + 32 + TAG_LEN;

/// Who can open an envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sealer {
    /// `k`: sealed under the key with this id.
    Key([u8; KID_LEN]),
    /// `w`: a content key wrapped once per audience key, `(kid, wrap)` sorted by the kid's
    /// base64url text ascending, no kid twice.
    Wraps(Vec<([u8; KID_LEN], [u8; KEY_WRAP_LEN])>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    pub nonce: [u8; NONCE_LEN],
    /// Ciphertext with its 16-byte tag appended.
    pub ct: Vec<u8>,
    pub sealer: Sealer,
}

fn bad(m: &str) -> Error {
    Error::BadEnvelope(m.to_string())
}

/// `$s` as a version number, or `None` when it is not a JSON integer. A version past `u64` is still
/// an integer: serde keeps one as an `f64`, and it saturates to `u64::MAX`, which is newer than any
/// version this build reads. An integer-valued float (`1.0`) is that integer, which is also what a
/// JS reader sees for it, since `JSON.parse` keeps no trace of the exponent or the fraction.
fn version_of(v: &Value) -> Option<u64> {
    if let Some(u) = v.as_u64() {
        return Some(u);
    }
    let f = v.as_f64()?;
    if !f.is_finite() || f.fract() != 0.0 || f < 0.0 {
        return None;
    }
    Some(f as u64) // saturating, never a wrap: a larger integer is a larger version
}

/// Whether a plain JSON value is shaped as an envelope (an object holding `$s`): `validate_new`
/// refuses such plain values so they can't pass for sealed ones.
pub fn looks_sealed(v: &Value) -> bool {
    v.as_object().is_some_and(|o| o.contains_key("$s"))
}

impl Envelope {
    /// Parse a JSON value. The version is checked first, so a later layout is reported as
    /// [`Error::NewerVersion`] whatever its other keys are.
    pub fn from_value(v: &Value) -> Result<Envelope> {
        let o = v.as_object().ok_or_else(|| bad("an envelope is a JSON object"))?;
        match o.get("$s") {
            None => return Err(bad("no $s")),
            Some(s) => match version_of(s) {
                Some(VERSION) => {}
                // only a version *newer* than this build is "needs a newer Chorus"; 0 is not
                Some(other) if other > VERSION => return Err(Error::NewerVersion(other)),
                Some(_) => return Err(bad("$s is not a version this build can read")),
                None => return Err(bad("$s is not a version number")),
            },
        }
        if let Some(k) = o.keys().find(|k| !matches!(k.as_str(), "$s" | "c" | "k" | "n" | "w")) {
            return Err(bad(&format!("unknown key {k:?}")));
        }
        let text = |key: &str| -> Result<&str> {
            o.get(key)
                .ok_or_else(|| bad(&format!("no {key}")))?
                .as_str()
                .ok_or_else(|| bad(&format!("{key} is not a string")))
        };
        let nonce = unb64_arr::<NONCE_LEN>(text("n")?, "nonce")?;
        let ct = unb64(text("c")?, "ciphertext")?;
        if ct.len() < TAG_LEN {
            return Err(Error::BadLength { what: "ciphertext", got: ct.len() });
        }
        let sealer = match (o.get("k"), o.get("w")) {
            (Some(_), Some(_)) => return Err(bad("both k and w")),
            (None, None) => return Err(bad("neither k nor w")),
            (Some(_), None) => Sealer::Key(unb64_arr(text("k")?, "key id")?),
            (None, Some(w)) => {
                let list = w.as_array().ok_or_else(|| bad("w is not a list"))?;
                if list.is_empty() {
                    return Err(bad("w is empty"));
                }
                let mut wraps = Vec::with_capacity(list.len());
                let mut prev: Option<&str> = None;
                for item in list {
                    let pair =
                        item.as_array().filter(|p| p.len() == 2).ok_or_else(|| bad("w holds [kid, wrap] pairs"))?;
                    let (Some(kid), Some(wrap)) = (pair[0].as_str(), pair[1].as_str()) else {
                        return Err(bad("w holds [kid, wrap] pairs of strings"));
                    };
                    let kid_bytes = unb64_arr::<KID_LEN>(kid, "key id")?;
                    // sorted by kid text, strictly: a duplicate or an unsorted list is refused
                    if prev.is_some_and(|p: &str| p >= kid) {
                        return Err(bad("w is not sorted by kid, or lists a key twice"));
                    }
                    prev = Some(kid);
                    wraps.push((kid_bytes, unb64_arr::<KEY_WRAP_LEN>(wrap, "wrap")?));
                }
                Sealer::Wraps(wraps)
            }
        };
        Ok(Envelope { nonce, ct, sealer })
    }

    /// The text form core reads everywhere: the F7 vectors pin these codes across Rust, Android and
    /// the page, so a text `serde_json` refuses is `bad_input` here too — the same answer
    /// `api::seal_envelope_check` gives by calling this function (laneB F8, Neon 7).
    pub fn from_json(s: &str) -> Result<Envelope> {
        let v: Value = serde_json::from_str(s).map_err(|e| Error::BadInput(format!("not JSON: {e}")))?;
        Envelope::from_value(&v)
    }

    pub fn to_value(&self) -> Value {
        let mut o = Map::new();
        o.insert("$s".into(), json!(VERSION));
        o.insert("c".into(), json!(b64(&self.ct)));
        o.insert("n".into(), json!(b64(&self.nonce)));
        match &self.sealer {
            Sealer::Key(k) => {
                o.insert("k".into(), json!(b64(k)));
            }
            Sealer::Wraps(w) => {
                let list: Vec<Value> = w.iter().map(|(k, wrap)| json!([b64(k), b64(wrap)])).collect();
                o.insert("w".into(), Value::Array(list));
            }
        }
        Value::Object(o)
    }

    /// Core's canonical JSON: compact, keys sorted bytewise (`$s`, `c`, `k`, `n` / `$s`, `c`, `n`, `w`).
    pub fn to_json(&self) -> String {
        canonical(&self.to_value())
    }
}

/// Core's canonical JSON text of a value: compact, object keys sorted bytewise (serde_json's map
/// is a `BTreeMap`; no crate in the workspace turns on `preserve_order`).
pub fn canonical(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

/// The largest magnitude an integer may have in a sealed value or a bound value (§3.4): 2⁵³ − 1,
/// the largest integer every platform holds exactly.
pub const MAX_INT: i64 = 9_007_199_254_740_991;

/// How deeply a sealed value may nest (§3.4, D-305): 128 containers.
///
/// Every reader uses this number: the writer (`canonical_value`), the opener (`parse_bounded` over
/// the plaintext's source, then `check_depth`), and the web's page and worker, which count the same
/// source brackets. `serde_json`'s own 128-container recursion limit no longer decides anything:
/// the api parses with [`parse_bounded`], which disables it (the `unbounded_depth` feature) after
/// counting, so `{"value": …}` around a 128-deep value is read and this check answers.
pub const MAX_DEPTH: usize = 128;

/// The caller's depth limit applies before serde builds the recursive value. Brackets in
/// strings are skipped, including strings containing escaped quotes.
pub(crate) fn parse_bounded(bytes: &[u8], max_depth: usize) -> Result<Value> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for &byte in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > max_depth {
                    return Err(Error::BadInput(format!("JSON nests deeper than {max_depth}")));
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    // the reader from text is in the web core already; one from bytes would be a second
    let text = std::str::from_utf8(bytes).map_err(|err| Error::BadInput(err.to_string()))?;
    let mut parser = serde_json::Deserializer::from_str(text);
    parser.disable_recursion_limit();
    let value = Value::deserialize(&mut parser).map_err(|err| Error::BadInput(err.to_string()))?;
    parser.end().map_err(|err| Error::BadInput(err.to_string()))?;
    Ok(value)
}

/// Whether a number may appear in a sealed value: an integer in ±[`MAX_INT`]. A fraction, an
/// exponent form (serde_json keeps those as floats), negative zero and a larger integer are all
/// refused, because another platform cannot reproduce their text.
pub fn is_canonical_number(n: &serde_json::Number) -> bool {
    match (n.as_i64(), n.as_u64()) {
        (Some(i), _) => (-MAX_INT..=MAX_INT).contains(&i),
        (None, Some(u)) => u <= MAX_INT as u64,
        _ => false,
    }
}

fn too_deep() -> Error {
    Error::BadInput(format!("a sealed value nests deeper than {MAX_DEPTH}"))
}

/// The nesting rule alone: a container at depth [`MAX_DEPTH`] is [`Error::BadInput`]. An opener
/// needs only this one — a value another writer sealed is read as it is, numbers and all — while
/// [`canonical_value`] also refuses a number no other platform reproduces.
pub fn check_depth(v: &Value) -> Result<()> {
    containers(v, 0)
}

fn containers(v: &Value, depth: usize) -> Result<()> {
    match v {
        Value::Array(xs) => {
            if depth >= MAX_DEPTH {
                return Err(too_deep());
            }
            xs.iter().try_for_each(|x| containers(x, depth + 1))
        }
        Value::Object(o) => {
            if depth >= MAX_DEPTH {
                return Err(too_deep());
            }
            o.values().try_for_each(|x| containers(x, depth + 1))
        }
        _ => Ok(()),
    }
}

fn check_value(v: &Value, depth: usize) -> Result<()> {
    match v {
        Value::Null | Value::Bool(_) | Value::String(_) => Ok(()),
        Value::Number(n) if is_canonical_number(n) => Ok(()),
        Value::Number(n) => Err(Error::BadInput(format!("{n} is not an integer in ±(2^53 - 1)"))),
        // every member is a value of its own, checked by this same rule: delegating to the
        // depth-only walk left a number nested in an array or an object unchecked, so a float or a
        // 2^53 could be sealed here and refused by every other reader (F1 of the second review)
        Value::Array(xs) => {
            if depth >= MAX_DEPTH {
                return Err(too_deep());
            }
            xs.iter().try_for_each(|x| check_value(x, depth + 1))
        }
        Value::Object(o) => {
            if depth >= MAX_DEPTH {
                return Err(too_deep());
            }
            o.values().try_for_each(|x| check_value(x, depth + 1))
        }
    }
}

/// [`canonical`] for a value that is about to be sealed: refuses a number that is not an integer
/// in ±[`MAX_INT`] and nesting deeper than [`MAX_DEPTH`] (§3.4), so the writer's bytes and every
/// other platform's are the same.
pub fn canonical_value(v: &Value) -> Result<String> {
    check_value(v, 0)?;
    Ok(canonical(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k_env() -> Envelope {
        Envelope { nonce: [7; 12], ct: vec![1; 48], sealer: Sealer::Key([9; 16]) }
    }

    #[test]
    fn writes_sorted_compact_and_reads_back() {
        let e = k_env();
        let s = e.to_json();
        assert!(s.starts_with(r#"{"$s":1,"c":""#), "{s}");
        let keys: Vec<&str> = ["\"$s\"", "\"c\"", "\"k\"", "\"n\""].to_vec();
        let pos: Vec<usize> = keys.iter().map(|k| s.find(k).unwrap()).collect();
        assert!(pos.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(Envelope::from_json(&s).unwrap(), e);
        let w = Envelope { sealer: Sealer::Wraps(vec![([1; 16], [2; 60]), ([3; 16], [4; 60])]), ..k_env() };
        let unsorted = Envelope { sealer: Sealer::Wraps(vec![([3; 16], [4; 60]), ([1; 16], [2; 60])]), ..k_env() };
        assert_eq!(Envelope::from_json(&unsorted.to_json()).unwrap_err().code(), "bad_envelope");
        let twice = Envelope { sealer: Sealer::Wraps(vec![([1; 16], [2; 60]), ([1; 16], [2; 60])]), ..k_env() };
        assert_eq!(Envelope::from_json(&twice.to_json()).unwrap_err().code(), "bad_envelope");
        let s = w.to_json();
        assert!(s.find("\"n\"").unwrap() < s.find("\"w\"").unwrap());
        assert_eq!(Envelope::from_json(&s).unwrap(), w);
        // order on input doesn't matter
        let v: Value = serde_json::from_str(&e.to_json()).unwrap();
        let shuffled = format!(r#"{{"n":{},"k":{},"c":{},"$s":1}}"#, v["n"], v["k"], v["c"]);
        assert_eq!(Envelope::from_json(&shuffled).unwrap(), e);
    }

    #[test]
    fn refusals() {
        let ok: Value = serde_json::from_str(&k_env().to_json()).unwrap();
        let with = |f: &dyn Fn(&mut Map<String, Value>)| {
            let mut v = ok.clone();
            f(v.as_object_mut().unwrap());
            Envelope::from_value(&v).unwrap_err().code()
        };
        assert_eq!(
            with(&|o| {
                o.insert("$s".into(), json!(2));
            }),
            "newer_version"
        );
        // 0 is older than this build: a malformed envelope, not "needs a newer Chorus"
        assert_eq!(
            with(&|o| {
                o.insert("$s".into(), json!(0));
            }),
            "bad_envelope"
        );
        assert_eq!(
            with(&|o| {
                o.insert("$s".into(), json!(-1));
            }),
            "bad_envelope"
        );
        assert_eq!(
            with(&|o| {
                o.insert("$s".into(), json!("1"));
            }),
            "bad_envelope"
        );
        assert_eq!(
            with(&|o| {
                o.remove("$s");
            }),
            "bad_envelope"
        );
        assert_eq!(
            with(&|o| {
                o.insert("x".into(), json!(1));
            }),
            "bad_envelope"
        );
        assert_eq!(
            with(&|o| {
                o.insert("w".into(), json!([]));
            }),
            "bad_envelope"
        );
        assert_eq!(
            with(&|o| {
                o.remove("k");
            }),
            "bad_envelope"
        );
        assert_eq!(
            with(&|o| {
                o.insert("k".into(), json!(b64(&[0; 8])));
            }),
            "bad_length"
        );
        assert_eq!(
            with(&|o| {
                o.insert("n".into(), json!(b64(&[0; 16])));
            }),
            "bad_length"
        );
        assert_eq!(
            with(&|o| {
                o.insert("c".into(), json!(b64(&[0; 15])));
            }),
            "bad_length"
        );
        assert_eq!(
            with(&|o| {
                o.insert("c".into(), json!("a+b"));
            }),
            "bad_base64"
        );
        // a newer version wins over unknown keys
        assert_eq!(Envelope::from_json(r#"{"$s":2,"z":1}"#).unwrap_err().code(), "newer_version");
        // an integer greater than u64 is a version number too (serde keeps it as an f64), so it is
        // newer, not malformed; a JS reader keeps no trace of the exponent, so an integer-valued
        // float is that integer everywhere
        assert_eq!(Envelope::from_json(r#"{"$s":9007199254740992}"#).unwrap_err().code(), "newer_version");
        assert_eq!(Envelope::from_json(r#"{"$s":18446744073709551616}"#).unwrap_err().code(), "newer_version");
        assert_eq!(Envelope::from_json(r#"{"$s":2.0}"#).unwrap_err().code(), "newer_version");
        assert_eq!(Envelope::from_json(r#"{"$s":1.5}"#).unwrap_err().code(), "bad_envelope");
        let mut one_dot_zero = ok.clone();
        one_dot_zero["$s"] = serde_json::Number::from_f64(1.0).unwrap().into();
        assert_eq!(Envelope::from_value(&one_dot_zero).unwrap(), k_env());
        assert!(looks_sealed(&ok) && !looks_sealed(&json!({"s": 1})));
    }

    /// A value of `depth` nested arrays around `null`.
    fn nest(depth: usize) -> Value {
        let mut v = Value::Null;
        for _ in 0..depth {
            v = Value::Array(vec![v]);
        }
        v
    }

    #[test]
    fn one_nesting_limit_for_the_writer_and_the_opener() {
        // 128 containers: the writer seals it and an opener accepts it
        assert!(canonical_value(&nest(MAX_DEPTH)).is_ok());
        assert!(check_depth(&nest(MAX_DEPTH)).is_ok());
        // one more is refused by this check
        assert_eq!(canonical_value(&nest(MAX_DEPTH + 1)).unwrap_err().code(), "bad_input");
        assert_eq!(check_depth(&nest(MAX_DEPTH + 1)).unwrap_err().code(), "bad_input");
        assert_eq!(check_depth(&nest(MAX_DEPTH + 2)).unwrap_err().code(), "bad_input");
        // an object member is a container like an array element
        let mut deep = json!({"v": nest(MAX_DEPTH)});
        assert_eq!(check_depth(&deep).unwrap_err().code(), "bad_input");
        deep = json!({"v": nest(MAX_DEPTH - 1)});
        assert!(check_depth(&deep).is_ok());
        // the api reads one wrapper plus MAX_DEPTH containers (past serde's default 128), and the
        // opener's source bound answers one container past the limit, as the web's readers do
        let wrapped = format!(r#"{{"value":{}}}"#, canonical(&nest(MAX_DEPTH)));
        assert!(parse_bounded(wrapped.as_bytes(), MAX_DEPTH + 1).is_ok());
        assert!(parse_bounded(canonical(&nest(MAX_DEPTH)).as_bytes(), MAX_DEPTH).is_ok());
        let over = canonical(&nest(MAX_DEPTH + 1));
        assert_eq!(parse_bounded(over.as_bytes(), MAX_DEPTH).unwrap_err().code(), "bad_input");
    }

    #[test]
    fn canonical_value_refuses_numbers_no_other_platform_reproduces() {
        for bad in [json!(1.5), json!(1e3), json!(-0.0), json!(9_007_199_254_740_992u64), json!(-1.5)] {
            assert_eq!(canonical_value(&bad).unwrap_err().code(), "bad_input", "{bad}");
        }
        assert!(canonical_value(&json!(9_007_199_254_740_991u64)).is_ok());
        assert!(canonical_value(&json!(-9_007_199_254_740_991i64)).is_ok());
        assert_eq!(canonical_value(&json!(9_007_199_254_740_991u64)).unwrap(), "9007199254740991");
    }

    #[test]
    fn canonical_value_refuses_a_bad_number_nested_anywhere() {
        // the rule is about every leaf, not the root: a number inside an array or an object is
        // refused by the same check (a regression once delegated to the depth-only walk)
        for bad in [
            json!([1.5]),
            json!({"a": 9_007_199_254_740_992u64}),
            json!({"a": -0.0}),
            json!({"a": [1000.0]}),
            json!({"a": {"b": [1e3]}}),
            json!([[[-1.5]]]),
        ] {
            assert_eq!(canonical_value(&bad).unwrap_err().code(), "bad_input", "{bad}");
        }
        // and the nested integers every platform reproduces still pass
        assert_eq!(canonical_value(&json!({"a": [1, -2, null]})).unwrap(), r#"{"a":[1,-2,null]}"#);
        assert!(canonical_value(&json!({"a": [9_007_199_254_740_991u64]})).is_ok());
    }

    /// `Envelope::from_json` is the one text reader (D-443), so it answers what `seal_envelope_check`
    /// answers on every F7 text: `bad_input` for a text `serde_json` cannot parse (a lone surrogate,
    /// a number past a double, 128 containers where its limit is 127), never `bad_envelope` for some
    /// and `bad_input` for others (laneB F8, Neon 7).
    #[cfg(feature = "seal")]
    #[test]
    fn from_json_answers_what_seal_envelope_check_answers_on_the_f7_texts() {
        let cases = [
            // a lone surrogate in the first of two `n` members
            (
                r#"{"$s":1,"c":"AAAAAAAAAAAAAAAAAAAAAA","k":"AQIDBAUGBwgJCgsMDQ4PEA","n":"\ud800AAAAAAAAAAAAAAA","n":"AAAAAAAAAAAAAAAA"}"#.to_string(),
                Some("bad_input"),
            ),
            // a version number past the largest double
            (
                r#"{"$s":1e400,"c":"AAAAAAAAAAAAAAAAAAAAAA","k":"AQIDBAUGBwgJCgsMDQ4PEA","n":"AAAAAAAAAAAAAAAA"}"#.to_string(),
                Some("bad_input"),
            ),
            // 127 containers around an unknown member: serde's limit accepts them, `$s` is newer
            (format!("{{\"$s\":2,\"x\":{}}}", canonical(&nest(126))), Some("newer_version")),
            // 128 containers: one past serde's limit, so the text is refused before `$s`
            (format!("{{\"$s\":2,\"x\":{}}}", canonical(&nest(127))), Some("bad_input")),
        ];
        for (text, expected) in &cases {
            let mine = Envelope::from_json(text).err().map(|e| e.code());
            let api = crate::api::seal_envelope_check(text).err();
            assert_eq!(mine, *expected, "{text}");
            assert_eq!(api.as_deref(), *expected, "{text}");
        }
        // and a text both readers accept is accepted by both
        let ok = k_env().to_json();
        assert!(Envelope::from_json(&ok).is_ok());
        assert!(crate::api::seal_envelope_check(&ok).is_ok());
    }
}
