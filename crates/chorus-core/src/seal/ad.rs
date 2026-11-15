//! Associated data of an envelope (ENCRYPTION.md §3.3).
//!
//! ```text
//! AD = "chorus-seal/1" 0x00 lp(scope) lp(table) lp(row) lp(path) u16be(m) ‖ (lp(name) ‖ lp(value)) × m
//! ```
//!
//! This is the byte builder only. Which bound values a table takes, and reading them out of an
//! op (`seal::coordinates`), belong to E1d; it feeds this function.

use super::enc::Buf;
use super::error::{Error, Result};

pub const AD_LABEL: &str = "chorus-seal/1";

/// Where a sealed value sits (§3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coordinates<'a> {
    pub scope: &'a str,
    pub table: &'a str,
    pub row: &'a str,
    pub path: &'a str,
}

/// The associated data for `at` with its bound values, each given as `(name, value)` where the
/// value is already JSON text in core's canonical form (`"text"`, `12`, `["a","b"]`, `null`).
pub fn ad<N: AsRef<str>, V: AsRef<str>>(at: &Coordinates<'_>, bound: &[(N, V)]) -> Result<Vec<u8>> {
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
}
