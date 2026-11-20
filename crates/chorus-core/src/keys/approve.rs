//! The comparison code and its three tags (ENCRYPTION.md §4.2, §4.9): the code a person reads out
//! to approve a device or recover with friends, and the `approve`, `request` and `proof` tags an
//! account's devices make and check under it.
//!
//! The code is a **secret**, not a hash of public values: 10 random bytes `a`, shown as 16 Crockford
//! characters. `Ka = HKDF(a, "chorus/v1/approve")` keys the tags; a tag only has to hold while the
//! code is live (about 2⁸⁰ HMACs to grind), and the root itself is never wrapped under it.

use super::code::is_canonical_spki;
use crate::seal::enc::{crockford, group4, uncrockford};
use crate::seal::error::{Error, Result};

/// The secret bytes of a comparison code: 10 of them.
pub const CODE_BYTES: usize = 10;
/// The label of a comparison code's HMAC key (§4.9).
pub const KEY_LABEL: &str = "chorus/v1/approve";
/// The label of the `approve` tag (§4.9), published with `PUT /devices/seal-key`.
pub const APPROVE_LABEL: &str = "chorus-approve/1";
/// The label of the `request` tag (§4.9), published with `POST /recovery/requests`.
pub const REQUEST_LABEL: &str = "chorus-recovery-request/1";
/// The label of the `proof` tag (§4.9), written beside the root wrap.
pub const PROOF_LABEL: &str = "chorus-approved/1";

/// `XXXX-XXXX-XXXX-XXXX`: the code as a person reads it (Crockford base32 of its 10 bytes).
pub fn code_text(a: &[u8; CODE_BYTES]) -> String {
    group4(&crockford(a))
}

/// A code typed by a person back to its 10 bytes: case, spaces and hyphens ignored, `I`/`L` read as
/// 1 and `O` as 0, and the spare bits of the last character must be zero (§4.9).
pub fn code_bytes(typed: &str) -> Result<[u8; CODE_BYTES]> {
    let v = uncrockford(typed, CODE_BYTES)?;
    let mut a = [0u8; CODE_BYTES];
    a.copy_from_slice(&v);
    Ok(a)
}

fn canonical(spki: &[u8]) -> Result<()> {
    if is_canonical_spki(spki) { Ok(()) } else { Err(Error::BadPoint) }
}

/// A device asking to be approved: its id and the canonical SPKI of its seal key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApproveTag<'a> {
    pub account: &'a str,
    pub device_id: &'a str,
    pub seal_spki: &'a [u8],
}

/// A recovering device's request, one per holder: the same statement and, last, the holder's
/// account id, under that holder's own code (§4.9, "One code per friend").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestTag<'a> {
    pub account: &'a str,
    pub device_id: &'a str,
    pub seal_spki: &'a [u8],
    pub holder: &'a str,
}

/// The approving device's proof, written beside the root wrap: the root it approved by its kid and
/// signing key, so the approved device adopts exactly that root (§4.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProofTag<'a> {
    pub account: &'a str,
    pub device_id: &'a str,
    /// `kid(RKₑ)`, 22 characters.
    pub root_kid: &'a str,
    /// `SPKI(Gₑ)` of the root being approved.
    pub sign_spki: &'a [u8],
}

impl ApproveTag<'_> {
    /// `"chorus-approve/1" 0x00 lp(account id) lp(device id) lp(SPKI(seal key))`.
    pub fn statement(&self) -> Result<Vec<u8>> {
        canonical(self.seal_spki)?;
        let mut b = crate::seal::enc::Buf::labelled(APPROVE_LABEL);
        b.lp(self.account)?.lp(self.device_id)?.lp(self.seal_spki)?;
        Ok(b.into_vec())
    }
}

impl RequestTag<'_> {
    /// `"chorus-recovery-request/1" 0x00 lp(account id) lp(device id) lp(SPKI(seal key))
    /// lp(holder account id)`.
    pub fn statement(&self) -> Result<Vec<u8>> {
        canonical(self.seal_spki)?;
        let mut b = crate::seal::enc::Buf::labelled(REQUEST_LABEL);
        b.lp(self.account)?.lp(self.device_id)?.lp(self.seal_spki)?.lp(self.holder)?;
        Ok(b.into_vec())
    }
}

impl ProofTag<'_> {
    /// `"chorus-approved/1" 0x00 lp(account id) lp(device id) lp(kid(RKₑ)) lp(SPKI(Gₑ))`.
    pub fn statement(&self) -> Result<Vec<u8>> {
        canonical(self.sign_spki)?;
        let mut b = crate::seal::enc::Buf::labelled(PROOF_LABEL);
        b.lp(self.account)?.lp(self.device_id)?.lp(self.root_kid)?.lp(self.sign_spki)?;
        Ok(b.into_vec())
    }
}

#[cfg(feature = "seal")]
mod sealed {
    use super::{ApproveTag, CODE_BYTES, ProofTag, RequestTag};
    use crate::keys::crypto;
    use crate::seal::enc::b64;
    use crate::seal::error::Result;

    /// `Ka = HKDF(a, "chorus/v1/approve")`, the key of every tag one code makes (§4.9).
    pub fn key(a: &[u8; CODE_BYTES]) -> [u8; crypto::KEY_LEN] {
        crypto::hkdf(a, crypto::Label::Approve)
    }

    /// The `b64(HMAC-SHA256(key, statement))` every tag is, 43 characters.
    fn tag_of(key: &[u8; crypto::KEY_LEN], statement: &[u8]) -> String {
        b64(&crypto::mac(key, statement))
    }

    /// Whether `tag` is the HMAC of `statement` under `key`, both already validated by the caller.
    fn tag_matches(key: &[u8; crypto::KEY_LEN], statement: &[u8], tag: &[u8; crypto::KEY_LEN]) -> Result<bool> {
        Ok(crypto::mac_verify(key, statement, tag))
    }

    impl ApproveTag<'_> {
        /// The `approve` tag: what the device publishes with its seal key, under a derived `Ka`.
        pub fn tag(&self, key: &[u8; crypto::KEY_LEN]) -> Result<String> {
            let statement = self.statement()?;
            Ok(tag_of(key, &statement))
        }

        /// Whether `tag` is this device's tag under that key.
        pub fn tag_verifies(&self, key: &[u8; crypto::KEY_LEN], tag: &[u8; crypto::KEY_LEN]) -> Result<bool> {
            let statement = self.statement()?;
            tag_matches(key, &statement, tag)
        }

        /// The tag under a comparison code: the statement is built (and a bad seal key refused)
        /// before the code keys anything, so a malformed request never derives from the secret.
        pub fn tag_with_code(&self, code: &[u8; CODE_BYTES]) -> Result<String> {
            let statement = self.statement()?;
            Ok(tag_of(&key(code), &statement))
        }

        /// Whether `tag` is this device's tag under that code: the statement, then the tag the
        /// caller validated, then the derivation, then the HMAC.
        pub fn verifies_with_code(&self, code: &[u8; CODE_BYTES], tag: &[u8; crypto::KEY_LEN]) -> Result<bool> {
            let statement = self.statement()?;
            Ok(crypto::mac_verify(&key(code), &statement, tag))
        }
    }

    impl RequestTag<'_> {
        /// The `request` tag: what the recovering device shows the holder.
        pub fn tag(&self, key: &[u8; crypto::KEY_LEN]) -> Result<String> {
            let statement = self.statement()?;
            Ok(tag_of(key, &statement))
        }

        /// Whether `tag` is this request's tag under that key.
        pub fn tag_verifies(&self, key: &[u8; crypto::KEY_LEN], tag: &[u8; crypto::KEY_LEN]) -> Result<bool> {
            let statement = self.statement()?;
            tag_matches(key, &statement, tag)
        }

        /// The tag under a comparison code (see [`ApproveTag::tag_with_code`]).
        pub fn tag_with_code(&self, code: &[u8; CODE_BYTES]) -> Result<String> {
            let statement = self.statement()?;
            Ok(tag_of(&key(code), &statement))
        }

        /// Whether `tag` is this request's under that code.
        pub fn verifies_with_code(&self, code: &[u8; CODE_BYTES], tag: &[u8; crypto::KEY_LEN]) -> Result<bool> {
            let statement = self.statement()?;
            Ok(crypto::mac_verify(&key(code), &statement, tag))
        }
    }

    impl ProofTag<'_> {
        /// The `proof` tag: what the approving device writes beside the root wrap.
        pub fn tag(&self, key: &[u8; crypto::KEY_LEN]) -> Result<String> {
            let statement = self.statement()?;
            Ok(tag_of(key, &statement))
        }

        /// Whether `proof` is this approval's tag under the approved device's code's key.
        pub fn tag_verifies(&self, key: &[u8; crypto::KEY_LEN], tag: &[u8; crypto::KEY_LEN]) -> Result<bool> {
            let statement = self.statement()?;
            tag_matches(key, &statement, tag)
        }

        /// The tag under a comparison code (see [`ApproveTag::tag_with_code`]).
        pub fn tag_with_code(&self, code: &[u8; CODE_BYTES]) -> Result<String> {
            let statement = self.statement()?;
            Ok(tag_of(&key(code), &statement))
        }

        /// Whether `proof` is this approval's under that code.
        pub fn verifies_with_code(&self, code: &[u8; CODE_BYTES], tag: &[u8; crypto::KEY_LEN]) -> Result<bool> {
            let statement = self.statement()?;
            Ok(crypto::mac_verify(&key(code), &statement, tag))
        }
    }
}

#[cfg(feature = "seal")]
pub use sealed::key;

#[cfg(test)]
mod tests {

    /// The 32 bytes of a tag the record made: `*_verifies` takes bytes, not the text, so the
    /// caller decides the refusal order.
    #[cfg(feature = "seal")]
    fn tag32(text: &str) -> [u8; crate::keys::crypto::KEY_LEN] {
        crate::seal::enc::unb64_arr::<{ crate::keys::crypto::KEY_LEN }>(text, "tag").unwrap()
    }
    use super::*;

    fn spki() -> Vec<u8> {
        crate::seal::enc::unb64(
            "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEaxfR8uEsQkf4vOblY6RA8ncDfYEt6zOg9KE5RdiYwpZP40Li_hp_m47n60p8D54WK84zV2sxXs7LtkBoN79R9Q",
            "spki",
        )
        .unwrap()
    }

    #[test]
    fn a_code_is_sixteen_characters_in_four_groups() {
        let a = [0u8; CODE_BYTES];
        assert_eq!(code_text(&a), "0000-0000-0000-0000");
        assert_eq!(code_bytes(&code_text(&a)).unwrap(), a);
        let a: [u8; CODE_BYTES] = core::array::from_fn(|i| (i as u8).wrapping_mul(23).wrapping_add(5));
        let text = code_text(&a);
        assert_eq!(text.len(), 19);
        assert_eq!(text.matches('-').count(), 3);
        // a person's typing: case, spaces, and I/O for 1/0
        assert_eq!(code_bytes(&text.to_lowercase().replace('-', " ")).unwrap(), a);
        assert_eq!(code_bytes("0000-0000-0000-000O").unwrap(), [0u8; CODE_BYTES]);
        assert_eq!(code_bytes("0000-0000-0000-000").unwrap_err(), Error::BadCode);
        assert_eq!(code_bytes("0000-0000-0000-000U").unwrap_err(), Error::BadCode);
        // 16 symbols are exactly 80 bits, so every last symbol carries bytes; a 17th is refused
        assert_eq!(code_bytes("0000-0000-0000-0000-0").unwrap_err(), Error::BadCode);
        assert_eq!(code_bytes("0000-0000-0000-0001").unwrap().last(), Some(&1));
    }

    #[test]
    fn the_three_tags_have_their_own_statements() {
        let s = spki();
        let a = ApproveTag { account: "acc_vayne", device_id: "dev_new", seal_spki: &s };
        let r = RequestTag { account: "acc_vayne", device_id: "dev_new", seal_spki: &s, holder: "acc_friend" };
        let p =
            ProofTag { account: "acc_vayne", device_id: "dev_new", root_kid: "RK5KIDRK5KIDRK5KIDRK5K", sign_spki: &s };
        let sa = a.statement().unwrap();
        assert!(sa.starts_with(b"chorus-approve/1\0\0\x09acc_vayne\0\x07dev_new\0\x5b"));
        let sr = r.statement().unwrap();
        assert!(sr.starts_with(b"chorus-recovery-request/1\0\0\x09acc_vayne\0\x07dev_new\0\x5b"));
        assert!(sr.ends_with(b"\0\x0aacc_friend"));
        let sp = p.statement().unwrap();
        assert!(sp.starts_with(b"chorus-approved/1\0\0\x09acc_vayne\0\x07dev_new\0\x16RK5KIDRK5KIDRK5KIDRK5K\0\x5b"));
        assert!(sp.ends_with(&s));
        assert_ne!(sa, sr);
        // the holder is last: another holder is another statement for the same request
        assert_ne!(RequestTag { holder: "acc_other", ..r }.statement().unwrap(), sr);
        assert_eq!(ProofTag { sign_spki: &s[..90], ..p }.statement().unwrap_err(), Error::BadPoint);
    }

    #[cfg(feature = "seal")]
    #[test]
    fn one_code_one_key_and_each_tag_binds_its_fields() {
        let s = spki();
        let a: [u8; CODE_BYTES] = core::array::from_fn(|i| (i as u8).wrapping_mul(31).wrapping_add(9));
        let ka = key(&a);
        assert_eq!(ka.len(), 32);
        assert_ne!(key(&[0u8; CODE_BYTES]), ka);

        let approve = ApproveTag { account: "acc_vayne", device_id: "dev_new", seal_spki: &s };
        let tag = approve.tag(&ka).unwrap();
        assert_eq!(tag.len(), 43);
        assert!(approve.tag_verifies(&ka, &tag32(&tag)).unwrap());
        assert!(!approve.tag_verifies(&key(&[1u8; CODE_BYTES]), &tag32(&tag)).unwrap());
        assert!(!ApproveTag { device_id: "dev_other", ..approve }.tag_verifies(&ka, &tag32(&tag)).unwrap());

        let request = RequestTag { account: "acc_vayne", device_id: "dev_new", seal_spki: &s, holder: "acc_friend" };
        let tag = request.tag(&ka).unwrap();
        assert!(request.tag_verifies(&ka, &tag32(&tag)).unwrap());
        assert!(!RequestTag { holder: "acc_other", ..request }.tag_verifies(&ka, &tag32(&tag)).unwrap());

        let proof =
            ProofTag { account: "acc_vayne", device_id: "dev_new", root_kid: "RK5KIDRK5KIDRK5KIDRK5K", sign_spki: &s };
        let tag = proof.tag(&ka).unwrap();
        assert!(proof.tag_verifies(&ka, &tag32(&tag)).unwrap());
        assert!(!ProofTag { root_kid: "RK6KIDRK6KIDRK6KIDRK6K", ..proof }.tag_verifies(&ka, &tag32(&tag)).unwrap());
    }
}
