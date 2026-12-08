//! Associated data of an envelope (ENCRYPTION.md §3.3).
//!
//! ```text
//! AD = "chorus-seal/1" 0x00 lp(scope) lp(table) lp(row) lp(path) u16be(m) ‖ (lp(name) ‖ lp(value)) × m
//! ```
//!
//! This is the byte builder only. Which bound values a table takes, and reading them out of an
//! op (`seal::coordinates`), belong to E1d; it feeds this function.

use super::enc::Buf;
use super::envelope::{canonical, is_canonical_number};
use super::error::{Error, Result};
use serde_json::Value;

pub const AD_LABEL: &str = "chorus-seal/1";

/// Where a sealed value sits (§3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coordinates<'a> {
    pub scope: &'a str,
    pub table: &'a str,
    pub row: &'a str,
    pub path: &'a str,
}

/// The canonical JSON text of one bound value (§3.3): `null`, a string, an integer in ±(2⁵³ − 1),
/// or a list of strings. Nothing else is a bound value, so an object, a boolean or a nested list
/// is [`Error::BadInput`] rather than text no other platform would produce.
pub fn bound_text(v: &Value) -> Result<String> {
    match v {
        Value::Null | Value::String(_) => Ok(canonical(v)),
        Value::Number(n) if is_canonical_number(n) => Ok(canonical(v)),
        Value::Number(n) => Err(Error::BadInput(format!("{n} is not an integer in ±(2^53 - 1)"))),
        Value::Array(xs) if xs.iter().all(|x| matches!(x, Value::String(_))) => Ok(canonical(v)),
        Value::Array(_) => Err(Error::BadInput("a bound list holds only strings".into())),
        other => Err(Error::BadInput(format!("{} is not a bound value", kind(other)))),
    }
}

/// The canonical JSON text of one bound value given as the wire's own token (§3.3): `null`, a
/// string, an integer in ±(2⁵³ − 1), or a list of strings. The token is judged as written, never
/// parsed and normalised first, so `12e0`, `1.2e1`, `12.0`, `-0` and a larger integer are
/// [`Error::BadInput`] instead of becoming the integer they would parse to (§3.4; laneB E1 Astra
/// B5, fix-r4 F2). Whitespace around the token is trimmed, as the worker's reader trims it; a
/// string or a list is taken as its canonical text, so a JSON escape is the same value.
pub fn bound_token(token: &str) -> Result<String> {
    let text = token.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r'));
    if text == "null" {
        return Ok("null".into());
    }
    if text.starts_with('"') || text.starts_with('[') {
        let value: Value =
            serde_json::from_str(text).map_err(|_| Error::BadInput("a bound token is not JSON".into()))?;
        return bound_text(&value);
    }
    // an integer token, and only one: no fraction, exponent, leading zero or negative zero
    let digits = text.strip_prefix('-').unwrap_or(text);
    let is_integer = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits.len() == 1 || !digits.starts_with('0'));
    if !is_integer || text == "-0" {
        return Err(Error::BadInput(format!("{text} is not a bound value")));
    }
    // the spelling is the wire's, so it is judged here; the value itself then goes through
    // `bound_text` like a parsed one, so §3.4's range has one answer for both inputs rather than
    // two (laneB E1 fix-r5 finding 8)
    let value: Value =
        serde_json::from_str(text).map_err(|_| Error::BadInput(format!("{text} is past ±(2^53 - 1)")))?;
    bound_text(&value)
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

/// The exact byte length of [`ad`] for `at` and the bound values laid end to end as separate
/// slices (a record's shared values and one field's own), without joining or building anything; or
/// [`Error::TooLong`] when `ad` would refuse them: a coordinate, a name or a value past the 65 535
/// bytes one `lp` holds, or more than 65 535 pairs in all (§3.3, §4.9). This is the one answer to
/// "does §3.3's AD exist for these inputs": [`ad`] asks it before building, and the record limits
/// in `seal::op` ask it before measuring the op's AD total, so a writer and a reader can never
/// disagree about a long bound value (laneB E1 fix-r5 finding 2, fix-r6). Checked arithmetic
/// throughout, so a 32-bit build refuses rather than wrapping.
pub fn ad_len<N: AsRef<str>, V: AsRef<str>>(at: &Coordinates<'_>, parts: &[&[(N, V)]]) -> Result<usize> {
    fn lp(total: usize, text: &str) -> Result<usize> {
        u16::try_from(text.len()).map_err(|_| Error::TooLong("an lp value"))?;
        total.checked_add(2 + text.len()).ok_or(Error::TooLong("the associated data"))
    }
    let mut total = AD_LABEL.len() + 1;
    for text in [at.scope, at.table, at.row, at.path] {
        total = lp(total, text)?;
    }
    let mut pairs = 0usize;
    total = total.checked_add(2).ok_or(Error::TooLong("the associated data"))?; // u16be(m)
    for part in parts {
        pairs = pairs.checked_add(part.len()).ok_or(Error::TooLong("the bound values"))?;
        u16::try_from(pairs).map_err(|_| Error::TooLong("the bound values"))?;
        for (name, value) in *part {
            total = lp(total, name.as_ref())?;
            total = lp(total, value.as_ref())?;
        }
    }
    Ok(total)
}

/// The associated data for `at` with its bound values, each given as `(name, value)` where the
/// value is already JSON text in core's canonical form (`"text"`, `12`, `["a","b"]`, `null`).
/// Whether it can be built at all is [`ad_len`]'s answer, asked first.
pub fn ad<N: AsRef<str>, V: AsRef<str>>(at: &Coordinates<'_>, bound: &[(N, V)]) -> Result<Vec<u8>> {
    ad_len(at, &[bound])?;
    let m = u16::try_from(bound.len()).map_err(|_| Error::TooLong("the bound values"))?;
    let mut b = Buf::labelled(AD_LABEL);
    b.lp(at.scope)?.lp(at.table)?.lp(at.row)?.lp(at.path)?.u16(m);
    for (name, value) in bound {
        b.lp(name.as_ref())?.lp(value.as_ref())?;
    }
    Ok(b.into_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn layout_by_hand() {
        let at = Coordinates { scope: "space:s", table: "message", row: "m1", path: "text" };
        let got = ad(&at, &[("account", "\"a\""), ("attachments", "null")]).unwrap();
        let mut want = b"chorus-seal/1\0".to_vec();
        for x in ["space:s", "message", "m1", "text"] {
            want.extend_from_slice(&(x.len() as u16).to_be_bytes());
            want.extend_from_slice(x.as_bytes());
        }
        want.extend_from_slice(&[0, 2]);
        want.extend_from_slice(b"\0\x07account\0\x03\"a\"\0\x0battachments\0\x04null");
        assert_eq!(got, want);
        let none: [(&str, &str); 0] = [];
        assert!(ad(&at, &none).unwrap().ends_with(b"text\0\0"));
    }

    #[test]
    fn long_value_refused() {
        let at = Coordinates { scope: "s", table: "t", row: "r", path: "p" };
        let long = "x".repeat(65_536);
        assert_eq!(ad(&at, &[("n", long.as_str())]).unwrap_err().code(), "too_long");
    }

    #[test]
    fn lengths_are_bytes_not_characters() {
        // "space:é" is 6 + 2 = 8 bytes, and the bound value "\"é\"" is 1 + 2 + 1 = 4
        let at = Coordinates { scope: "space:é", table: "t", row: "r", path: "p" };
        let got = ad(&at, &[("n", "\"é\"")]).unwrap();
        let mut want = b"chorus-seal/1\0".to_vec();
        for (x, len) in [("space:é", 8u16), ("t", 1), ("r", 1), ("p", 1)] {
            want.extend_from_slice(&len.to_be_bytes());
            want.extend_from_slice(x.as_bytes());
        }
        want.extend_from_slice(&[0, 1, 0, 1, b'n', 0, 4]);
        want.extend_from_slice("\"é\"".as_bytes());
        assert_eq!(got, want);
        // a bound name with multi-byte UTF-8 is length-prefixed in bytes too
        let got = ad(&at, &[("名", r#""1""#)]).unwrap();
        assert_eq!(&got[got.len() - 10..], &[0, 3, 0xe5, 0x90, 0x8d, 0, 3, b'"', b'1', b'"']);
    }

    #[test]
    fn ad_len_is_the_built_length_and_refuses_what_ad_refuses() {
        // fix-r6: the length the record limits measure is exactly the AD's, and the inputs it
        // refuses are exactly the ones `ad` refuses, at the 65 535-byte and 65 535-pair edges
        let at = Coordinates { scope: "space:é", table: "message", row: "m1", path: "text" };
        let shared = [("account".to_string(), "\"a\"".to_string())];
        for len in [0usize, 1, 65_534, 65_535, 65_536] {
            let value = "x".repeat(len);
            let extra = [("n".to_string(), value.clone())];
            let joined: Vec<(String, String)> = shared.iter().chain(extra.iter()).cloned().collect();
            let measured = ad_len(&at, &[&shared[..], &extra[..]]);
            match ad(&at, &joined) {
                Ok(built) => assert_eq!(measured.unwrap(), built.len(), "{len}"),
                Err(e) => assert_eq!(measured.unwrap_err().code(), e.code(), "{len}"),
            }
        }
        let long_path = "p".repeat(65_536);
        let far = Coordinates { path: &long_path, ..at.clone() };
        let none: [(&str, &str); 0] = [];
        assert_eq!(ad_len(&far, &[&none[..]]).unwrap_err().code(), "too_long");
        // the pair count is the sum over the slices, so two halves cannot pass 65 535 together
        let half: Vec<(&str, &str)> = vec![("n", "null"); 32_768];
        assert!(ad_len(&at, &[&half[..], &half[..32_767]]).is_ok());
        assert_eq!(ad_len(&at, &[&half[..], &half[..]]).unwrap_err().code(), "too_long");
    }

    #[test]
    fn the_bound_count_is_u16_and_never_truncated() {
        let at = Coordinates { scope: "s", table: "t", row: "r", path: "p" };
        let most: Vec<(&str, &str)> = vec![("n", "null"); 65_535];
        let got = ad(&at, &most).unwrap();
        assert_eq!(&got[26..28], &65_535u16.to_be_bytes());
        let more: Vec<(&str, &str)> = vec![("n", "null"); 65_536];
        assert_eq!(ad(&at, &more).unwrap_err().code(), "too_long");
    }

    #[test]
    fn bound_values_are_the_four_documented_kinds() {
        for ok in [r#""text""#, "12", "null", r#"["a","b"]"#, "[]"] {
            assert!(bound_text(&serde_json::from_str(ok).unwrap()).is_ok(), "{ok}");
        }
        for bad in ["1.5", "1e3", "-0.0", "9007199254740992", "true", r#"{"a":1}"#, r#"[["a"]]"#, "[1]"] {
            assert_eq!(bound_text(&serde_json::from_str(bad).unwrap()).unwrap_err().code(), "bad_input", "{bad}");
        }
        assert_eq!(bound_text(&serde_json::json!("x")).unwrap(), r#""x""#);
        assert_eq!(bound_text(&serde_json::json!(9007199254740991i64)).unwrap(), "9007199254740991");
    }

    #[test]
    fn a_wire_token_is_judged_as_written() {
        // the four kinds, and the same canonical text as the parsed value they spell
        for tok in ["null", "12", "-1", "9007199254740991", r#""x""#, r#"["a","b"]"#, "[]", r#""\u0041""#] {
            let parsed = if tok.is_empty() { None } else { serde_json::from_str(tok).ok() };
            let want = match parsed {
                Some(v) => bound_text(&v).unwrap(),
                None => unreachable!(),
            };
            assert_eq!(bound_token(tok).unwrap(), want, "{tok}");
        }
        // whitespace around the token is not its spelling
        assert_eq!(bound_token(" 12 ").unwrap(), "12");
        assert_eq!(bound_token(" null\t").unwrap(), "null");
        // a number token is the one place spelling matters: every other form is refused rather than
        // normalised to the integer it would become (§3.4, Astra B5)
        for bad in ["12e0", "1.2e1", "12.0", "-0", "1e0", "9007199254740992", "01", "00", "true", "{}", "[1]", r#""a"#]
        {
            assert_eq!(bound_token(bad).unwrap_err().code(), "bad_input", "{bad}");
        }
    }

    #[test]
    fn a_wire_token_and_a_parsed_value_take_the_one_range() {
        // laneB E1 fix-r5 finding 8: the token path and the parsed path are one answer. The spelling
        // is judged at the wire boundary (a fraction, exponent, leading zero or negative zero is
        // refused as written) and the value then goes through `bound_text`, so §3.4's range cannot
        // change for one of the two inputs and not the other.
        let int = crate::seal::envelope::MAX_INT;
        for value in [
            json!(null),
            json!(""),
            json!("x"),
            json!("a \"quote\" and a \\ backslash"),
            json!(0),
            json!(-1),
            json!(int),
            json!(-int),
            json!(int as u64 + 1),
            json!(-int - 1),
            json!(["a", "b"]),
            json!([]),
            json!(true),
            json!({"a": 1}),
        ] {
            let token = serde_json::to_string(&value).expect("a token");
            assert_eq!(bound_token(&token).ok(), bound_text(&value).ok(), "value {value}");
        }
        // the raw spellings stay refused, including the ones that would parse to the same integer
        for bad in ["12e0", "1.2e1", "12.0", "-0", "1e0", "01", "00", "true", "{}", "[1]", r#""a"#] {
            assert_eq!(bound_token(bad).unwrap_err().code(), "bad_input", "{bad}");
        }
    }
}
