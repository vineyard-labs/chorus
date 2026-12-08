//! Codes people read and type (ENCRYPTION.md §4.9): comparison codes, fingerprints, the
//! recovery code, and `kid(Q)`. These helpers are always compiled.
//!
//! The comparison codes' and fingerprints' labels and inputs are still changing, so they take
//! the label and the parts (`statement::hash_input`) from the caller.

use sha2::{Digest, Sha256, Sha512};
use subtle::ConstantTimeEq;

use super::statement::hash_input;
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
///
/// Only the encoding is checked: a kid is a hash of bytes, not an acceptance of a key, so a point
/// that is not on P-256 still has one (`kid_public_off_curve`). Every place that *uses* a public key
/// refuses such a point first — [`crate::keys::crypto::public_from_spki`], and so ECIES, signature
/// checks and every wrap, which all take a `PublicKey` from it.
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

/// Whether a typed code is the expected one. Once decoded, the ten bytes are compared with a
/// constant-time primitive so a guess cannot learn how many leading bytes match the secret `a`.
pub fn code_matches(typed: &str, expected: &[u8; 10]) -> bool {
    decode_code(typed).is_ok_and(|bytes| bool::from(bytes.ct_eq(expected)))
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

// ---- the recovery code (ENCRYPTION.md §4.9, D-342) ----

/// The BIP-39 English word list as the document pins it: UTF-8, LF line endings, a final LF, whose
/// SHA-256 is [`BIP39_SHA256`].
pub const BIP39_ENGLISH: &str = include_str!("bip39_english.txt");
/// The SHA-256 of [`BIP39_ENGLISH`]'s bytes (§4.9, D-342).
pub const BIP39_SHA256: &str = "2f5eed53a4727b4bf8880d8f3f199efc90e58503646d9ff8eff3a2ed3b24dbda";
/// A recovery code's word count (§4.9): twelve words, 132 bits.
pub const RECOVERY_WORDS: usize = 12;
/// The ASCII whitespace a typed code may carry: U+0009, U+000A, U+000C, U+000D, U+0020 (§4.9).
const ASCII_SPACE: [char; 5] = ['\t', '\n', '\u{c}', '\r', ' '];

/// The 2048 words, in the list's order.
fn bip39_words() -> impl Iterator<Item = &'static str> {
    BIP39_ENGLISH.split('\n').filter(|word| !word.is_empty())
}

/// A word's index in the list, compared as bytes.
fn bip39_index(word: &str) -> Option<usize> {
    bip39_words().position(|entry| entry == word)
}

/// `SHA-256(s)`, whose first four bits are the code's checksum (§4.9).
fn checksum_bits(s: &[u8; 16]) -> u8 {
    Sha256::digest(s)[0] >> 4
}

/// The recovery code for its 16 secret bytes (§4.9, D-342): the 128 bits and the first four bits of
/// `SHA-256(s)`, read most significant first as twelve 11-bit indices into the BIP-39 English list,
/// joined by single spaces. Never BIP-39's mnemonic-to-seed: `Krec` derives from `s` as §4.9 says.
pub fn recovery_code(s: &[u8; 16]) -> String {
    let check = checksum_bits(s);
    let mut out = String::with_capacity(96);
    for w in 0..RECOVERY_WORDS {
        let mut index = 0usize;
        for b in 0..11 {
            let bit = w * 11 + b;
            let value = if bit < 128 { (s[bit / 8] >> (7 - bit % 8)) & 1 } else { (check >> (3 - (bit - 128))) & 1 };
            index = (index << 1) | usize::from(value);
        }
        if w > 0 {
            out.push(' ');
        }
        out.push_str(bip39_words().nth(index).expect("eleven bits index one of 2048 words"));
    }
    out
}

/// A typed recovery code back to its 16 secret bytes (§4.9's five steps): trim and split on runs of
/// ASCII whitespace, fold A-Z to a-z and nothing else (no Unicode case folding, no NFKD), compare
/// exactly twelve words as bytes, then check the four bits after the secret. Any other code point —
/// a no-break space, U+0085, U+FEFF, an ideographic space, a full-width letter, the Kelvin sign — is
/// part of a token, so that token is not a word. Anything wrong is [`Error::Typo`].
pub fn decode_recovery_code(typed: &str) -> Result<[u8; 16]> {
    let mut indices = [0usize; RECOVERY_WORDS];
    let mut count = 0usize;
    for token in typed.split(ASCII_SPACE).filter(|token| !token.is_empty()) {
        if count == RECOVERY_WORDS {
            return Err(Error::Typo);
        }
        let mut folded = String::with_capacity(token.len());
        for ch in token.chars() {
            folded.push(if ch.is_ascii_uppercase() { ch.to_ascii_lowercase() } else { ch });
        }
        indices[count] = bip39_index(&folded).ok_or(Error::Typo)?;
        count += 1;
    }
    if count != RECOVERY_WORDS {
        return Err(Error::Typo);
    }
    let mut s = [0u8; 16];
    for (w, &index) in indices.iter().enumerate() {
        for b in 0..11 {
            let bit = w * 11 + b;
            if bit < 128 && (index >> (10 - b)) & 1 == 1 {
                s[bit / 8] |= 1 << (7 - bit % 8);
            }
        }
    }
    // the four checksum bits are the last four of the twelfth word
    let four = u8::try_from(indices[RECOVERY_WORDS - 1] & 0xf).expect("four bits");
    if four != checksum_bits(&s) {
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
        // 27-byte canonical prefix then 64 zero bytes: coordinates (0, 0), not on P-256. The
        // encoding is what a kid hashes, so it has one (computed with node's SHA-256); the point
        // itself is refused wherever a public key is used (`signature_and_point_refusals`)
        let off_curve = [&SPKI_PREFIX[..], &[0u8; 64]].concat();
        assert_eq!(kid_public(&off_curve).unwrap(), "FhPubfxu6YoU7IG0Hq45pQ");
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
    fn only_the_five_ascii_whitespace_code_points_are_whitespace() {
        // §4.9 names U+0009, U+000A, U+000C, U+000D and U+0020, at the ends and between words; JS's
        // `String.prototype.trim` would also strip U+FEFF, U+00A0 and U+3000, and Python's `.strip`
        // U+0085, so the boundary matters as much as the between-words cases (F3 H6)
        let code = recovery_code(&[0u8; 16]);
        let zero = [0u8; 16];
        assert_eq!(decode_recovery_code(&format!(" \t\n\u{c}\r{code}\u{c}\t ")).unwrap(), zero);
        for edge in ['\u{feff}', '\u{a0}', '\u{3000}', '\u{85}'] {
            assert_eq!(decode_recovery_code(&format!("{edge}{code}")).unwrap_err(), Error::Typo, "leading {edge:?}");
            assert_eq!(decode_recovery_code(&format!("{code}{edge}")).unwrap_err(), Error::Typo, "trailing {edge:?}");
        }
    }

    #[test]
    fn a_comparison_code_is_matched_over_every_byte() {
        // The comparison is constant-time (all ten XORs accumulate, no early exit); what a test can
        // pin is that the answer is right for every position: one changed byte anywhere is another
        // code, and a text that is not a code at all is no match.
        let a: [u8; 10] = core::array::from_fn(|i| (i as u8).wrapping_mul(37).wrapping_add(11));
        let text = group4(&crockford(&a));
        assert!(code_matches(&text, &a));
        for i in 0..10 {
            let mut b = a;
            b[i] ^= 0x01;
            assert!(!code_matches(&text, &b), "byte {i} must matter");
        }
        // a person's typing is still accepted
        assert!(code_matches(&text.to_lowercase().replace('-', " "), &a));
        assert!(!code_matches("not a code", &a));
    }

    #[test]
    fn exact_answers_from_an_independent_implementation() {
        // SHA-512 and SHA-256 with node's crypto, and the fingerprint written out from the
        // document: these do not come from this crate.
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
    fn the_word_list_is_the_one_the_document_pins() {
        // §4.9 (D-342): the list's UTF-8 LF bytes, final LF included
        let digest = Sha256::digest(BIP39_ENGLISH.as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, BIP39_SHA256);
        assert_eq!(bip39_words().count(), 2048);
        assert!(BIP39_ENGLISH.ends_with('\n'));
        assert_eq!(bip39_words().next(), Some("abandon"));
        assert_eq!(bip39_words().last(), Some("zoo"));
    }

    #[test]
    fn a_recovery_code_is_twelve_words() {
        // the canonical strings of §11.2's fixtures: all-zero is eleven "abandon" and "about"
        let zero = [0u8; 16];
        assert_eq!(
            recovery_code(&zero),
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
        );
        assert_eq!(decode_recovery_code(&recovery_code(&zero)).unwrap(), zero);
        let ff = [0xffu8; 16];
        assert_eq!(recovery_code(&ff), "zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo wrong");
        let s: [u8; 16] = core::array::from_fn(|i| (i * 17) as u8);
        let code = recovery_code(&s);
        assert_eq!(code.split(' ').count(), RECOVERY_WORDS);
        assert!(code.chars().all(|c| c.is_ascii_lowercase() || c == ' '));
        assert_eq!(decode_recovery_code(&code).unwrap(), s);
        // decoding trims and folds ASCII only: uppercase, tabs, runs of spaces, a trailing newline
        let messy = format!("\t {}\n", code.to_uppercase().replace(' ', " \t "));
        assert_eq!(decode_recovery_code(&messy).unwrap(), s);
        // the code text is the secret and nothing else: no trailing space, no group marks
        assert!(!code.ends_with(' '));
        assert_eq!(code.matches(' ').count(), RECOVERY_WORDS - 1);
    }

    #[test]
    fn a_wrong_word_count_a_word_or_a_checksum_is_a_typo() {
        let s: [u8; 16] = core::array::from_fn(|i| (i * 17) as u8);
        let code = recovery_code(&s);
        let words: Vec<&str> = code.split(' ').collect();
        // eleven and thirteen
        assert_eq!(decode_recovery_code(&words[..11].join(" ")).unwrap_err(), Error::Typo);
        assert_eq!(decode_recovery_code(&format!("{code} zoo")).unwrap_err(), Error::Typo);
        // a word that is not in the list
        let unknown = format!("zzz {}", words[1..].join(" "));
        assert_eq!(decode_recovery_code(&unknown).unwrap_err(), Error::Typo);
        // every word of the list is a word, but the four checksum bits must still match
        let other = if words[0] == "abandon" { "ability" } else { "abandon" };
        let wrong = format!("{other} {}", words[1..].join(" "));
        assert_eq!(decode_recovery_code(&wrong).unwrap_err(), Error::Typo);
    }

    #[test]
    fn decoding_normalises_nothing_but_ascii_case() {
        // §4.9: any other code point is part of a token, so that token is not a word of the list.
        // Each of these differs from a real code in a way Unicode normalisation would hide.
        let s = [0x4Fu8; 16];
        let code = recovery_code(&s);
        let words: Vec<&str> = code.split(' ').collect();
        assert_eq!(words[1], "kidney");
        let rest = words[1..].join(" ");
        // U+212A (the Kelvin sign) lowercases to "k" under Unicode folding. This is the *valid*
        // phrase for 0x4f repeated, with only the first letter of "kidney" replaced, so a decoder
        // that folded Unicode case would accept it and return `s` — it must be a typo here.
        let kelvin: String = words
            .iter()
            .map(|word| if *word == "kidney" { "\u{212A}idney" } else { word })
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(decode_recovery_code(&kelvin).unwrap_err(), Error::Typo);
        // and restoring the ASCII k gives the phrase that decodes to those bytes
        assert_eq!(decode_recovery_code(&kelvin.replace('\u{212A}', "k")).unwrap(), s);
        // a no-break space, U+0085, U+FEFF and an ideographic space are not the separators §4.9
        // names, so they stay inside a token
        for space in ['\u{a0}', '\u{85}', '\u{feff}', '\u{3000}'] {
            let joined = format!("{}{space}", words[0]);
            assert_eq!(decode_recovery_code(&format!("{joined}{rest}")).unwrap_err(), Error::Typo, "{space:?}");
        }
        // a full-width letter is not its ASCII letter
        let first = words[0];
        let wide = first.replacen(|c: char| c.is_ascii_alphabetic(), "\u{ff41}", 1);
        assert_ne!(wide, first);
        assert_eq!(decode_recovery_code(&format!("{wide} {rest}")).unwrap_err(), Error::Typo);
    }
}
