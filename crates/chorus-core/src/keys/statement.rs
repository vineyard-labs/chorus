//! The bytes that wraps, MACs and signatures cover (ENCRYPTION.md §4.9). Builders only; the
//! primitive is applied by `keys::crypto` (feature `seal`) or by the platform.
//!
//! The per-purpose field tables of MACs and signatures are still changing, so this module gives
//! the frames only: the caller writes a purpose's fields with [`Buf`] (`lp`, `ls`, `u32`, …) and
//! passes the bytes. Texts are the record's own strings (ids, base64url values as their ASCII).

use crate::seal::enc::Buf;
use crate::seal::error::Result;

pub const WRAP_LABEL: &str = "chorus-wrap/1";
pub const MAC_LABEL: &str = "chorus-mac/1";
pub const SIG_LABEL: &str = "chorus-sig/1";

/// `"chorus-wrap/1" 0x00 lp(what) lp(to) lp(context)`: the associated data of every wrap.
pub fn wrap_ad(what: &str, to: &str, context: &[u8]) -> Result<Vec<u8>> {
    let mut b = Buf::labelled(WRAP_LABEL);
    b.lp(what)?.lp(to)?.lp(context)?;
    Ok(b.into_vec())
}

/// `"chorus-mac/1" 0x00 lp(purpose) lp(account id) ‖ fields`.
pub fn mac_statement(purpose: &str, account: &str, fields: &[u8]) -> Result<Vec<u8>> {
    let mut b = Buf::labelled(MAC_LABEL);
    b.lp(purpose)?.lp(account)?.raw(fields);
    Ok(b.into_vec())
}

/// `"chorus-sig/1" 0x00 lp(purpose) lp(account id) u32be(e) ‖ fields`, `e` the root epoch of the
/// signing key.
pub fn sig_statement(purpose: &str, account: &str, e: u32, fields: &[u8]) -> Result<Vec<u8>> {
    let mut b = Buf::labelled(SIG_LABEL);
    b.lp(purpose)?.lp(account)?.u32(e).raw(fields);
    Ok(b.into_vec())
}

/// `label 0x00 lp(part₁) lp(part₂) …`: the input of a hashed code (comparison codes,
/// fingerprints).
pub fn hash_input(label: &str, parts: &[&[u8]]) -> Result<Vec<u8>> {
    let mut b = Buf::labelled(label);
    for p in parts {
        b.lp(p)?;
    }
    Ok(b.into_vec())
}

/// `"chorus-recovery/1" ‖ s`: the recovery code's check input. No `0x00` here: the document
/// writes it without one, and `s` is a fixed 16 bytes.
pub fn recovery_check_input(s: &[u8; 16]) -> Vec<u8> {
    [b"chorus-recovery/1".as_slice(), s].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_by_hand() {
        let got = wrap_ad("env", "key:abc", b"\x01\x02").unwrap();
        assert_eq!(got, b"chorus-wrap/1\0\0\x03env\0\x07key:abc\0\x02\x01\x02");
        assert!(wrap_ad("x", "link", b"").unwrap().ends_with(b"\0\x04link\0\0"));
        assert_eq!(mac_statement("sealed", "acc", b"\0\x01s").unwrap(), b"chorus-mac/1\0\0\x06sealed\0\x03acc\0\x01s");
        assert_eq!(sig_statement("root", "acc", 4, b"F").unwrap(), b"chorus-sig/1\0\0\x04root\0\x03acc\0\0\0\x04F");
        assert_eq!(hash_input("l", &[b"a", b""]).unwrap(), b"l\0\0\x01a\0\0");
        assert_eq!(mac_statement(&"p".repeat(65_536), "a", b"").unwrap_err().code(), "too_long");
    }
}
