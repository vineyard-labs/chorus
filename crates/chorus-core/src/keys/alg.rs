//! Algorithm names (D-504, ENCRYPTION.md §4.9 "Algorithm names"): every record or registration that
//! carries a public key names its algorithm in a field beside the key. `p256` is the only value;
//! the slot (which field of which record) fixes its use, ECDH or ECDSA.
//!
//! One ordered check, the same everywhere (the server at ingest and on `PUT /devices/seal-key`, a
//! device reading a record): a missing field or one that is not a JSON string is malformed
//! ([`Error::BadInput`], `bad_request` on the wire); any other string is [`Error::UnsupportedAlg`]
//! (compared as bytes, no case folding: `P256` and `p-256` too); then the key is parsed by the
//! algorithm ([`Alg::parse_key`], [`Error::BadPoint`]). The field is in no statement, so no MAC,
//! signature, tag or `kid` changes by a byte (§4.9 "Where it is bound").

use serde_json::Value;

use super::code::is_canonical_spki;
use crate::seal::enc::unb64;
use crate::seal::error::{Error, Result};

/// The one accepted value (§4.9).
pub const P256: &str = "p256";

/// Which key of which record a field names (§4.9's table).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// A device's seal key: `seal_alg` (`PUT /devices/seal-key`, `device.seal_alg`, `key.device`).
    Seal,
    /// A root's exchange key `Xₑ`: `exchange_alg` (`key.root`).
    Exchange,
    /// A root's signing key `Gₑ`: `sign_alg` (`key.root`).
    Sign,
    /// A recovery key: `alg` (`key.recovery`, an entry of `key.root.recovery`).
    Recovery,
}

impl Slot {
    /// The field's name in its record.
    pub const fn field(self) -> &'static str {
        match self {
            Slot::Seal => "seal_alg",
            Slot::Exchange => "exchange_alg",
            Slot::Sign => "sign_alg",
            Slot::Recovery => "alg",
        }
    }
}

/// An algorithm a field may name. One value today; a later stage adds one with its own rules,
/// lengths and fixtures (§4.9 "Algorithm agility"), never a default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alg {
    /// P-256: ECDH for a seal, exchange or recovery key, ECDSA P-256/SHA-256 for a signing key.
    P256,
}

impl Alg {
    /// Every algorithm a field may name today.
    pub const ALL: [Alg; 1] = [Alg::P256];

    /// The field's text.
    pub const fn name(self) -> &'static str {
        match self {
            Alg::P256 => P256,
        }
    }

    /// The field `slot.field()` of `record`, checked in §4.9's order: missing or not a JSON string
    /// is malformed (`bad_input`), any string but an accepted one is `unsupported_alg`.
    pub fn of(record: &Value, slot: Slot) -> Result<Alg> {
        Alg::parse(slot, record.get(slot.field()))
    }

    /// [`Alg::of`] for a value already taken out of its record (`None`: the field is missing).
    pub fn parse(slot: Slot, value: Option<&Value>) -> Result<Alg> {
        match value {
            Some(Value::String(s)) => Alg::named(s),
            _ => Err(Error::BadInput(format!("{} is required and must be a string", slot.field()))),
        }
    }

    /// The algorithm a string names, compared as bytes.
    pub fn named(s: &str) -> Result<Alg> {
        if s == P256 { Ok(Alg::P256) } else { Err(Error::UnsupportedAlg) }
    }

    /// The key's bytes parsed by this algorithm: for `p256`, the 91-byte canonical SPKI of an
    /// uncompressed point (§4.9) that is on the curve, else `bad_point`. The point is checked with
    /// the ciphers (feature `seal`, which every server and Android build has); a build without them
    /// (the web core) checks the framing here and the point where its own crypto imports the key.
    pub fn parse_key(self, spki: &[u8]) -> Result<()> {
        match self {
            Alg::P256 => {
                if !is_canonical_spki(spki) {
                    return Err(Error::BadPoint);
                }
                #[cfg(feature = "seal")]
                super::crypto::public_from_spki(spki).map_err(|_| Error::BadPoint)?;
                Ok(())
            }
        }
    }

    /// [`Alg::parse_key`] of a record's base64url text: text that is not strict base64url is
    /// `bad_point` too, since it is no key of the algorithm.
    pub fn parse_key_text(self, text: &str) -> Result<()> {
        let spki = unb64(text, "public key").map_err(|_| Error::BadPoint)?;
        self.parse_key(&spki)
    }

    /// The characters of an ECIES wrap of 32 bytes to a key of this algorithm (§4.9: 167 for
    /// `p256`). A check of a wrap takes the length from its recipient's algorithm.
    pub const fn wrap_len(self) -> usize {
        match self {
            Alg::P256 => 167,
        }
    }

    /// The bytes of a public key's canonical SPKI (91 for `p256`).
    pub const fn spki_len(self) -> usize {
        match self {
            Alg::P256 => 91,
        }
    }

    /// The fewest bytes of a private key's PKCS#8: for `p256` 67, the scalar alone; with the public
    /// key beside it, as WebCrypto, the Keystore and E1 write it, 138.
    pub const fn pkcs8_min(self) -> usize {
        match self {
            Alg::P256 => 67,
        }
    }

    /// The characters of a signature's `s` by a key of this algorithm (`r ‖ s`, 86 for `p256`).
    pub const fn sig_len(self) -> usize {
        match self {
            Alg::P256 => 86,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A canonical P-256 SPKI of a point on the curve: the generator.
    pub(crate) fn generator_spki() -> Vec<u8> {
        let mut v = super::super::code::SPKI_PREFIX.to_vec();
        v.extend_from_slice(&[
            0x6b, 0x17, 0xd1, 0xf2, 0xe1, 0x2c, 0x42, 0x47, 0xf8, 0xbc, 0xe6, 0xe5, 0x63, 0xa4, 0x40, 0xf2, 0x77, 0x03,
            0x7d, 0x81, 0x2d, 0xeb, 0x33, 0xa0, 0xf4, 0xa1, 0x39, 0x45, 0xd8, 0x98, 0xc2, 0x96, 0x4f, 0xe3, 0x42, 0xe2,
            0xfe, 0x1a, 0x7f, 0x9b, 0x8e, 0xe7, 0xeb, 0x4a, 0x7c, 0x0f, 0x9e, 0x16, 0x2b, 0xce, 0x33, 0x57, 0x6b, 0x31,
            0x5e, 0xce, 0xcb, 0xb6, 0x40, 0x68, 0x37, 0xbf, 0x51, 0xf5,
        ]);
        v
    }

    #[test]
    fn the_field_is_checked_in_one_order() {
        let code = |v: Value| Alg::parse(Slot::Exchange, v.get("exchange_alg")).map_err(|e| e.code());
        assert_eq!(code(json!({"exchange_alg": "p256"})), Ok(Alg::P256));
        for malformed in
            [json!({}), json!({"exchange_alg": null}), json!({"exchange_alg": 256}), json!({"exchange_alg": ["p256"]})]
        {
            assert_eq!(code(malformed.clone()), Err("bad_input"), "{malformed}");
        }
        for unknown in ["p384", "P256", "", "p256-mlkem768", "p-256", " p256"] {
            assert_eq!(code(json!({"exchange_alg": unknown})), Err("unsupported_alg"), "{unknown:?}");
        }
    }

    #[test]
    fn a_key_is_parsed_by_its_algorithm() {
        let good = generator_spki();
        assert_eq!(Alg::P256.parse_key(&good), Ok(()));
        // compressed point
        let mut compressed = good[..26].to_vec();
        compressed.push(0x03);
        compressed.extend_from_slice(&good[27..59]);
        assert_eq!(Alg::P256.parse_key(&compressed), Err(Error::BadPoint));
        // a P-384 SPKI's header
        let p384 = [
            0x30u8, 0x76, 0x30, 0x10, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x05, 0x2b, 0x81,
            0x04, 0x00, 0x22,
        ];
        assert_eq!(Alg::P256.parse_key(&p384), Err(Error::BadPoint));
        assert_eq!(Alg::P256.parse_key_text("not base64!"), Err(Error::BadPoint));
    }

    /// Astra's D-504 review: the framing alone is not the rule. A canonical prefix and length with a
    /// point that is not on the curve is `bad_point` wherever the ciphers are built.
    #[cfg(feature = "seal")]
    #[test]
    fn a_point_off_the_curve_is_refused() {
        let mut off = generator_spki();
        let last = off.len() - 1;
        off[last] ^= 1;
        assert!(is_canonical_spki(&off), "framing alone passes");
        assert_eq!(Alg::P256.parse_key(&off), Err(Error::BadPoint));
    }

    #[test]
    fn lengths_come_from_the_algorithm() {
        assert_eq!((Alg::P256.wrap_len(), Alg::P256.sig_len()), (167, 86));
        assert_eq!(Alg::P256.name(), "p256");
        assert_eq!(
            [Slot::Seal, Slot::Exchange, Slot::Sign, Slot::Recovery].map(Slot::field),
            ["seal_alg", "exchange_alg", "sign_alg", "alg"]
        );
    }
}
