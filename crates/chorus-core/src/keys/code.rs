//! Codes people read and type (ENCRYPTION.md §4.9): comparison codes, fingerprints, the
//! recovery code, and `kid(Q)`. Only SHA-2 is needed, so this is always compiled.
//!
//! The comparison codes' and fingerprints' labels and inputs are still changing, so they take
//! the label and the parts (`statement::hash_input`) from the caller.

use sha2::{Digest, Sha256, Sha512};

use super::statement::{hash_input, recovery_check_input};
use crate::seal::enc::{b64, crockford, group4, uncrockford};
use crate::seal::error::{Error, Result};

/// The fixed 27-byte start of a canonical P-256 `SPKI(Q)` (§4.9): DER SubjectPublicKeyInfo,
/// id-ecPublicKey on prime256v1, a 66-byte BIT STRING whose first content byte is `0x04`
/// (uncompressed), so the whole encoding is 91 bytes.
pub const SPKI_PREFIX: [u8; 27] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce,
    0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04,
];

/// Whether `spki` is the one canonical encoding of a P-256 public key: 91 bytes, the fixed header,
/// then the two coordinates.
pub fn is_canonical_spki(spki: &[u8]) -> bool {
    spki.len() == SPKI_PREFIX.len() + 64 && spki.starts_with(&SPKI_PREFIX)
}

/// `kid(Q) = b64(SHA-256(SPKI(Q))[0..16])`, 22 characters (§4.9). The key must be in the canonical
/// 91-byte SPKI form, so a compressed or hybrid encoding of the same point has no kid of its own.
pub fn kid_public(spki: &[u8]) -> Result<String> {
    if !is_canonical_spki(spki) {
        return Err(Error::BadPoint);
    }
    Ok(b64(&Sha256::digest(spki)[..16]))
}

/// A comparison code: the 10 bytes and their text `XXXX-XXXX-XXXX-XXXX`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    pub bytes: [u8; 10],
    pub text: String,
}

/// `SHA-256(label 0x00 lp(part₁) …)[0..10]` as Crockford base32, 16 characters in groups of four.
pub fn comparison_code(label: &str, parts: &[&[u8]]) -> Result<Code> {
    let mut bytes = [0u8; 10];
    bytes.copy_from_slice(&Sha256::digest(hash_input(label, parts)?)[..10]);
    Ok(Code { bytes, text: group4(&crockford(&bytes)) })
}

/// A typed comparison code back to its 10 bytes (case, spaces, hyphens ignored; I/L → 1, O → 0).
pub fn decode_code(typed: &str) -> Result<[u8; 10]> {
    let v = uncrockford(typed, 10)?;
    let mut a = [0u8; 10];
    a.copy_from_slice(&v);
    Ok(a)
}

/// Whether a typed code is the expected one.
pub fn code_matches(typed: &str, expected: &[u8; 10]) -> bool {
    decode_code(typed).is_ok_and(|b| &b == expected)
}

/// `SHA-512(label 0x00 lp(part₁) …)[0..60]` as 12 groups of 5 digits: group i =
/// u40be(fp[5i..5i+5]) mod 100 000, zero-padded (§4.7).
pub fn fingerprint(label: &str, parts: &[&[u8]]) -> Result<Vec<String>> {
    let h = Sha512::digest(hash_input(label, parts)?);
    Ok((0..12)
        .map(|i| {
            let n = h[5 * i..5 * i + 5].iter().fold(0u64, |acc, &b| (acc << 8) | u64::from(b));
            format!("{:05}", n % 100_000)
        })
        .collect())
}

/// The recovery code's 4 check bytes: `SHA-256("chorus-recovery/1" ‖ s)[0..4]`.
pub fn recovery_check(s: &[u8; 16]) -> [u8; 4] {
    let mut c = [0u8; 4];
    c.copy_from_slice(&Sha256::digest(recovery_check_input(s))[..4]);
    c
}

/// The recovery code for its 16 secret bytes: 32 characters shown as eight groups of four.
pub fn recovery_code(s: &[u8; 16]) -> String {
    group4(&crockford(&[s.as_slice(), &recovery_check(s)].concat()))
}

/// A typed recovery code back to its 16 secret bytes. [`Error::BadCode`] if it isn't 32 Crockford
/// characters, [`Error::Typo`] ("That code has a typo") if the check doesn't match.
pub fn decode_recovery_code(typed: &str) -> Result<[u8; 16]> {
    let v = uncrockford(typed, 20)?;
    let mut s = [0u8; 16];
    s.copy_from_slice(&v[..16]);
    if recovery_check(&s)[..] != v[16..] {
        return Err(Error::Typo);
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths() {
        // the SPKI of the fixture key (scalar 1), the canonical 91-byte form
        let spki = crate::seal::enc::unb64(
            "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEaxfR8uEsQkf4vOblY6RA8ncDfYEt6zOg9KE5RdiYwpZP40Li_hp_m47n60p8D54WK84zV2sxXs7LtkBoN79R9Q",
            "spki",
        )
        .unwrap();
        assert_eq!(kid_public(&spki).unwrap().len(), 22);
        // anything but the one canonical encoding has no kid (§4.9)
        assert_eq!(kid_public(&[0; 91]).unwrap_err(), Error::BadPoint);
        assert_eq!(kid_public(&spki[..90]).unwrap_err(), Error::BadPoint);
        let c = comparison_code("chorus-approve/1", &[b"a", b"d", &[1; 91]]).unwrap();
        assert_eq!(c.text.len(), 19);
        assert_eq!(c.text.matches('-').count(), 3);
        assert!(code_matches(&c.text.to_lowercase().replace('-', " "), &c.bytes));
        assert_ne!(comparison_code("chorus-recovery-request/1", &[b"a", b"d", &[1; 91]]).unwrap(), c);
        let fp = fingerprint("chorus-fingerprint/1", &[b"a", &[1; 91]]).unwrap();
        assert_eq!(fp.len(), 12);
        assert!(fp.iter().all(|g| g.len() == 5 && g.bytes().all(|b| b.is_ascii_digit())));
    }

    #[test]
    fn exact_answers_from_an_independent_implementation() {
        // SHA-512 and SHA-256 with node's crypto, and the Crockford text written out by hand from
        // the document: these do not come from this crate.
        let s: [u8; 16] = core::array::from_fn(|i| (i * 17) as u8);
        assert_eq!(recovery_code(&s), "008J-4CT4-ANK7-F24S-NAXW-SQFE-ZZV3-0PVT");
        let fp = fingerprint("chorus-fingerprint/1", &[b"a", &[1; 91]]).unwrap();
        assert_eq!(
            fp,
            [
                "41073", "49434", "54401", "42737", "16222", "98453", "16278", "65517", "41706", "51896", "80489",
                "00800"
            ]
        );
    }

    #[test]
    fn recovery_round_trip_and_typo() {
        let s: [u8; 16] = core::array::from_fn(|i| (i * 17) as u8);
        let code = recovery_code(&s);
        assert_eq!(code.len(), 39);
        assert_eq!(decode_recovery_code(&code).unwrap(), s);
        assert_eq!(decode_recovery_code(&code.to_lowercase().replace('-', "")).unwrap(), s);
        // as a person types it: spaces for hyphens, I or l for 1, O or o for 0
        assert_eq!(decode_recovery_code(&code.replace('-', " ").replace('1', "I").replace('0', "o")).unwrap(), s);
        assert_eq!(decode_recovery_code(&code.replace('-', " ").replace('1', "l").replace('0', "O")).unwrap(), s);
        let mut typo: Vec<char> = code.chars().collect();
        typo[0] = if typo[0] == 'A' { 'B' } else { 'A' };
        let typo: String = typo.into_iter().collect();
        assert_eq!(decode_recovery_code(&typo).unwrap_err(), Error::Typo);
        assert_eq!(decode_recovery_code("ABC").unwrap_err(), Error::BadCode);
    }
}
