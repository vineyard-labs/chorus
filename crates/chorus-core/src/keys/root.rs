//! `key.root`'s statement, MAC and signatures (ENCRYPTION.md §4.2, §4.8, §4.9).
//!
//! One statement serves all three authenticators: `self` and `chain` sign the **root fields**, and
//! the MAC covers the same fields and then the roster and `revoked`, which another account never
//! sees. The frames are [`super::statement`]'s; the primitives are [`super::crypto`]'s (feature
//! `seal`), so a platform without them still builds the bytes it signs or checks itself.
//!
//! The two signature purposes differ only in whose key signs and which epoch `e` states:
//! `root-self` is by `Gₑ` itself (`e` = the epoch), `root` (`chain`) by `Gₑ₋₁` (`e` = the epoch
//! below), and `e` is the epoch of the *signing* key, not of the record (§4.9).

use super::code::is_canonical_spki;
use super::statement::{mac_statement, sig_statement};
use crate::seal::enc::Buf;
use crate::seal::error::{Error, Result};

/// The MAC purpose of a `key.root` (§4.9).
pub const MAC_PURPOSE: &str = "root";
/// The signature purpose of a root's `self`, by the root's own signing key (§4.9).
pub const SELF_PURPOSE: &str = "root-self";
/// The signature purpose of a root's `chain`, by the previous epoch's signing key (§4.9).
pub const CHAIN_PURPOSE: &str = "root";
/// The label of the fingerprint of a pinned signing key (§4.7).
pub const FINGERPRINT_LABEL: &str = "chorus-fingerprint/1";
/// The length of a MAC's text, base64url of 32 bytes (§4.9): what the `root` MAC of the root below
/// carries.
pub const MAC_TEXT_LEN: usize = 43;
/// The bytes a MAC's text decodes to, which is 32 whatever the cipher feature does (§4.9).
pub const MAC_BYTES: usize = 32;
/// The one reason whose record has no root below (§4.8, §4.9), like epoch 1.
pub const RESET_REASON: &str = "reset";

/// A root's one statement: the fields of §4.9, which `self`, `chain` and the MAC all cover first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootRecord<'a> {
    /// The account the root belongs to; in every frame, never in the fields.
    pub account: &'a str,
    pub epoch: u32,
    /// `kid(RKₑ)`, 22 characters.
    pub kid: &'a str,
    /// `kid(Pₑ)`, 22 characters, so the server can tell the account's private key (§8.2).
    pub p: &'a str,
    /// `SPKI(Xₑ)`, the epoch's exchange key (§4.2).
    pub exchange_spki: &'a [u8],
    /// `SPKI(Gₑ)`, the epoch's signing key.
    pub sign_spki: &'a [u8],
    /// `setup`, `signout`, `token`, `recovery` or `reset`.
    pub reason: &'a str,
    /// The writing device's HLC, its 26-character text.
    pub at: &'a str,
}

/// Which key signs a root statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signer {
    /// The root's own signing key `Gₑ` (`self`).
    SelfKey,
    /// The previous epoch's signing key `Gₑ₋₁` (`chain`).
    Previous,
}

impl Signer {
    pub fn purpose(self) -> &'static str {
        match self {
            Signer::SelfKey => SELF_PURPOSE,
            Signer::Previous => CHAIN_PURPOSE,
        }
    }

    /// The epoch the signing key states: the record's own for `self`, one below for `chain`. A
    /// chain at epoch 1 has no previous signing key (its `chain` is null, §4.8).
    pub fn epoch(self, record_epoch: u32) -> Result<u32> {
        match self {
            Signer::SelfKey => Ok(record_epoch),
            Signer::Previous => record_epoch
                .checked_sub(1)
                .filter(|e| *e >= 1)
                .ok_or_else(|| Error::BadInput("a chain at epoch 1 has no previous signing key".into())),
        }
    }
}

/// One roster entry: a name a root is wrapped to and the id of the key its wrap is addressed to
/// (§4.2): `device:<id>` with kid(its seal key), `recovery:<rid>` with kid(its public key),
/// `token:<id>` with kid(`TK`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterEntry {
    pub to: String,
    pub kid: String,
}

impl RosterEntry {
    pub fn new(to: impl Into<String>, kid: impl Into<String>) -> Self {
        RosterEntry { to: to.into(), kid: kid.into() }
    }
}

/// A canonical 91-byte SPKI, or `bad_point` (§4.9): a statement over another encoding of a key
/// would be a second text for the same key.
fn canonical(spki: &[u8]) -> Result<()> {
    if is_canonical_spki(spki) { Ok(()) } else { Err(Error::BadPoint) }
}

impl RootRecord<'_> {
    /// The **root fields** of §4.9:
    /// `u32be(epoch) lp(kid) lp(p) lp(SPKI(Xₑ)) lp(SPKI(Gₑ)) lp(reason) lp(at)`. §4.8's epochs
    /// start at 1, so no record at epoch 0 has a statement at all.
    pub fn fields(&self) -> Result<Vec<u8>> {
        if self.epoch == 0 {
            return Err(Error::BadInput("a root epoch starts at 1".into()));
        }
        canonical(self.exchange_spki)?;
        canonical(self.sign_spki)?;
        let mut b = Buf::new();
        b.u32(self.epoch)
            .lp(self.kid)?
            .lp(self.p)?
            .lp(self.exchange_spki)?
            .lp(self.sign_spki)?
            .lp(self.reason)?
            .lp(self.at)?;
        Ok(b.into_vec())
    }

    /// The signature statement `self` or `chain` covers: the frame of §4.9 over the root fields.
    pub fn sig_statement_for(&self, signer: Signer) -> Result<Vec<u8>> {
        let e = signer.epoch(self.epoch)?;
        sig_statement(signer.purpose(), self.account, e, &self.fields()?)
    }

    /// The MAC statement (§4.9): the root fields, then the roster **in the record's order**, then
    /// `revoked` **in the record's order**, then `lp(below)` — the 43-character `mac` of the root
    /// below, empty at epoch 1 and at a reset. Both lists must already be sorted by ASCII text with
    /// no name twice (§4.2: a device refuses a record whose lists are not, and never sorts them
    /// itself), so this builder encodes the order it is given rather than imposing one: the
    /// successor's MAC commits to its predecessor's exact `mac`, and a variant of that record with a
    /// revocation left out is a different text.
    pub fn mac_statement_for(
        &self,
        roster: &[RosterEntry],
        revoked: &[String],
        below: Option<&str>,
    ) -> Result<Vec<u8>> {
        // the record's own public shape first (epoch, both SPKIs), then the lists and the chain
        let fields = self.fields()?;
        let count = u16::try_from(roster.len()).map_err(|_| Error::TooLong("a roster"))?;
        let mut tail = Buf::new();
        tail.u16(count);
        for entry in roster {
            tail.lp(&entry.to)?.lp(&entry.kid)?;
        }
        tail.ls(revoked)?;
        // the root below is a MAC's text (§4.9): 43 bytes of canonical base64url of 32 bytes, and
        // only epoch 1 and a reset have none. Its own 43-byte text goes into `lp`, not re-encoded.
        match below {
            Some(text) => {
                if text.len() != MAC_TEXT_LEN {
                    return Err(Error::BadLength { what: "the mac of the root below", got: text.len() });
                }
                // catches a character outside the alphabet and a last symbol whose spare bits are
                // set, which no MAC's text has (F3 H5, F3 A5)
                crate::seal::enc::unb64_arr::<MAC_BYTES>(text, "the mac of the root below")?;
                if self.epoch == 1 || self.reason == RESET_REASON {
                    return Err(Error::BadInput("epoch 1 and a reset have no root below".into()));
                }
            }
            None => {
                if self.epoch != 1 && self.reason != RESET_REASON {
                    return Err(Error::BadInput("a root above epoch 1 carries the mac of the root below".into()));
                }
            }
        }
        tail.lp(below.unwrap_or(""))?;
        mac_statement(MAC_PURPOSE, self.account, &[fields, tail.into_vec()].concat())
    }
}

/// `fp = SHA-512("chorus-fingerprint/1" 0x00 lp(account id) lp(SPKI(G)))[0..60]`, shown as 12
/// groups of five digits (§4.7), for the pinned signing key `G`.
pub fn fingerprint(account: &str, sign_spki: &[u8]) -> Result<Vec<String>> {
    canonical(sign_spki)?;
    super::code::fingerprint(FINGERPRINT_LABEL, &[account.as_bytes(), sign_spki])
}

#[cfg(feature = "seal")]
mod sealed {
    use super::{RootRecord, RosterEntry, Signer};
    use crate::keys::crypto;
    use crate::seal::enc::{b64, unb64};
    use crate::seal::error::Result;

    impl RootRecord<'_> {
        /// `mac = b64(HMAC-SHA256(Kmacₑ, statement))`, 43 characters (§4.9). The key is a
        /// `[u8; 32]`, so a secret of another length cannot reach the HMAC.
        pub fn mac(
            &self,
            kmac: &[u8; crypto::KEY_LEN],
            roster: &[RosterEntry],
            revoked: &[String],
            below: Option<&str>,
        ) -> Result<String> {
            let statement = self.mac_statement_for(roster, revoked, below)?;
            Ok(b64(&crypto::mac(kmac, &statement)))
        }

        /// Whether `tag` is this record's MAC. The statement comes first, then the tag (32 bytes
        /// exactly, already decoded by the caller), then the key: one refusal order on both sides.
        pub fn mac_verifies(
            &self,
            kmac: &[u8; crypto::KEY_LEN],
            roster: &[RosterEntry],
            revoked: &[String],
            below: Option<&str>,
            tag: &[u8; crypto::KEY_LEN],
        ) -> Result<bool> {
            let statement = self.mac_statement_for(roster, revoked, below)?;
            // §4.9: a root's two embedded public keys are points on the curve; a record whose key is
            // not one is refused at acceptance even when its MAC verifies (laneB E1 Astra A9).
            crypto::public_from_spki(&self.exchange_spki)?;
            crypto::public_from_spki(&self.sign_spki)?;
            Ok(crypto::mac_verify(kmac, &statement, tag))
        }

        /// `self` or `chain`: `b64(r ‖ s)`, 86 characters, by the signing key (§4.9). The statement
        /// is built — and refused if it cannot be — before the private key is parsed.
        pub fn sign(&self, signer: Signer, signing_pkcs8: &[u8]) -> Result<String> {
            let statement = self.sig_statement_for(signer)?;
            let g = crypto::secret_from_pkcs8(signing_pkcs8)?;
            Ok(b64(&crypto::sign(&g, &statement)))
        }

        /// Whether a signature verifies under `signing_spki`, either `s` or its negation (§4.9). The
        /// refusals come in the web's order too: the statement, then the signature, then the key's
        /// text (`bad_base64`) and point (`bad_point`), and only then the `self` rule. A `self`
        /// signature is by the record's **own** signing key (§4.7): a valid signature by another
        /// key is `false`, not this root's `self`.
        pub fn sig_verifies(&self, signer: Signer, signing_spki_b64: &str, sig_b64: &str) -> Result<bool> {
            let statement = self.sig_statement_for(signer)?;
            let sig = crypto::signature(&unb64(sig_b64, "signature")?)?;
            let spki = unb64(signing_spki_b64, "signing_spki")?;
            let q = crypto::public_from_spki(&spki)?;
            if signer == Signer::SelfKey && spki.as_slice() != self.sign_spki {
                return Ok(false);
            }
            // §4.9: a root's two embedded public keys are points on the curve. A signature over a
            // record whose exchange or signing key is not one cannot make it usable: ECIES refuses
            // the key later, so the record is refused here, at acceptance (laneB E1 Astra A9).
            crypto::public_from_spki(&self.exchange_spki)?;
            crypto::public_from_spki(&self.sign_spki)?;
            Ok(crypto::verifies(&q, &statement, &sig))
        }
    }
}

#[cfg(test)]
mod tests {

    /// The 32 bytes of a tag the record made: `*_verifies` takes bytes, not the text, so the
    /// caller decides the refusal order.
    #[cfg(feature = "seal")]
    fn tag32(text: &str) -> [u8; crate::keys::crypto::KEY_LEN] {
        crate::seal::enc::unb64_arr::<{ crate::keys::crypto::KEY_LEN }>(text, "tag").unwrap()
    }
    use super::*;

    /// The fixture key of `fixtures/crypto` (scalar 1) as a stand-in for any P-256 SPKI.
    fn spki() -> Vec<u8> {
        crate::seal::enc::unb64(
            "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEaxfR8uEsQkf4vOblY6RA8ncDfYEt6zOg9KE5RdiYwpZP40Li_hp_m47n60p8D54WK84zV2sxXs7LtkBoN79R9Q",
            "spki",
        )
        .unwrap()
    }

    /// The NIST CAVS public key of `keys::crypto`'s ECDH test, as a second canonical SPKI.
    fn spki2() -> Vec<u8> {
        crate::seal::enc::unb64(
            "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEcAxI939WWExcxjLKZWQNuRtrrM46Tfa0LOfMg4gz0ofbceUJ4_2bBg3bILpcUdzFlI1G-_ZA3-BEF4LKuF-krA",
            "spki",
        )
        .unwrap()
    }

    /// A 43-character MAC text: what a successor carries of the root below.
    const BELOW: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    fn record<'a>(epoch: u32, exchange: &'a [u8], sign: &'a [u8]) -> RootRecord<'a> {
        RootRecord {
            account: "acc_vayne",
            epoch,
            kid: "RK5KIDRK5KIDRK5KIDRK5K",
            p: "P5KIDP5KIDP5KIDP5KIDP5",
            exchange_spki: exchange,
            sign_spki: sign,
            reason: "signout",
            at: "2026-11-16T12:00:00.000Z-0000",
        }
    }

    #[test]
    fn the_fields_are_the_documents_order() {
        let (x, g) = (spki(), spki2());
        let r = record(5, &x, &g);
        let f = r.fields().unwrap();
        let mut want = Buf::new();
        want.u32(5)
            .lp("RK5KIDRK5KIDRK5KIDRK5K")
            .unwrap()
            .lp("P5KIDP5KIDP5KIDP5KIDP5")
            .unwrap()
            .lp(&x)
            .unwrap()
            .lp(&g)
            .unwrap()
            .lp("signout")
            .unwrap()
            .lp("2026-11-16T12:00:00.000Z-0000")
            .unwrap();
        assert_eq!(f, want.into_vec());
        assert_eq!(&f[..4], &5u32.to_be_bytes());
    }

    #[test]
    fn the_signing_epoch_is_the_keys_not_the_records() {
        let (x, g) = (spki(), spki2());
        let r = record(5, &x, &g);
        let self_st = r.sig_statement_for(Signer::SelfKey).unwrap();
        let chain = r.sig_statement_for(Signer::Previous).unwrap();
        assert!(self_st.starts_with(b"chorus-sig/1\0\0\x09root-self"));
        assert!(chain.starts_with(b"chorus-sig/1\0\0\x04root"));
        // `root-self` frames e = 5 and `root` frames e = 4, over the same fields
        assert!(self_st.ends_with(&[&[0, 0, 0, 5][..], &r.fields().unwrap()].concat()));
        assert!(chain.ends_with(&[&[0, 0, 0, 4][..], &r.fields().unwrap()].concat()));
        // a chain at epoch 1 has no previous signing key
        let e1 = record(1, &x, &g);
        assert_eq!(e1.sig_statement_for(Signer::Previous).unwrap_err().code(), "bad_input");
        assert!(e1.sig_statement_for(Signer::SelfKey).is_ok());
    }

    #[test]
    fn the_mac_adds_the_roster_revoked_and_the_root_below() {
        let (x, g) = (spki(), spki2());
        let r = record(5, &x, &g);
        let roster = [
            RosterEntry::new("device:d1", "kidD1kidD1kidD1kidD1"),
            RosterEntry::new("device:d2", "kidD2kidD2kidD2kidD2"),
        ];
        let revoked = vec!["device:d0".to_string(), "token:t1".to_string()];
        let st = r.mac_statement_for(&roster, &revoked, Some(BELOW)).unwrap();
        assert!(st.starts_with(b"chorus-mac/1\0\0\x04root\0\x09acc_vayne"));
        let fields = r.fields().unwrap();
        let mut tail = Buf::new();
        tail.u16(2)
            .lp("device:d1")
            .unwrap()
            .lp("kidD1kidD1kidD1kidD1")
            .unwrap()
            .lp("device:d2")
            .unwrap()
            .lp("kidD2kidD2kidD2kidD2")
            .unwrap()
            .ls(&["device:d0", "token:t1"])
            .unwrap()
            .lp(BELOW)
            .unwrap();
        assert!(st.ends_with(&[fields, tail.into_vec()].concat()));
        // the roster's own order is part of the statement: swapped entries are another statement
        let swapped = [roster[1].clone(), roster[0].clone()];
        assert_ne!(r.mac_statement_for(&swapped, &revoked, Some(BELOW)).unwrap(), st);
        // and so is `revoked`'s: §4.9 takes it in the record's order, which a device refuses
        // unless it is sorted by ASCII with no name twice, so the successor's MAC commits to it
        let reordered = vec!["token:t1".to_string(), "device:d0".to_string()];
        assert_ne!(r.mac_statement_for(&roster, &reordered, Some(BELOW)).unwrap(), st);
        // another root below is another statement, and epoch 1's has none
        let other = format!("{}E", "A".repeat(42)); // canonical: E has zero spare bits
        assert_ne!(r.mac_statement_for(&roster, &revoked, Some(&other)).unwrap(), st);
        let first = record(1, &x, &g);
        let at_epoch1 = first.mac_statement_for(&roster, &revoked, None).unwrap();
        // the empty `lp("")` is the last two bytes before the frame ends
        assert!(at_epoch1.ends_with(&[0, 0]));
    }

    #[test]
    fn the_root_below_is_empty_only_at_epoch_one_and_at_a_reset() {
        let (x, g) = (spki(), spki2());
        // epoch 1: no root below; one is refused
        let first = record(1, &x, &g);
        assert!(first.mac_statement_for(&[], &[], None).is_ok());
        assert_eq!(first.mac_statement_for(&[], &[], Some(BELOW)).unwrap_err().code(), "bad_input");
        // above it: the root below is required, and is a MAC's 43 characters
        let later = record(5, &x, &g);
        assert_eq!(later.mac_statement_for(&[], &[], None).unwrap_err().code(), "bad_input");
        assert_eq!(later.mac_statement_for(&[], &[], Some("AAA")).unwrap_err().code(), "bad_length");
        // a reset starts a chain again, so it has none either
        let mut reset = record(9, &x, &g);
        reset.reason = RESET_REASON;
        assert!(reset.mac_statement_for(&[], &[], None).is_ok());
        assert_eq!(reset.mac_statement_for(&[], &[], Some(BELOW)).unwrap_err().code(), "bad_input");
    }

    #[test]
    fn a_roster_over_the_count_bound_is_too_long() {
        let (x, g) = (spki(), spki2());
        // §4.9's count is u16be: 65 536 entries are refused, never written as a count of 0
        let roster: Vec<RosterEntry> =
            (0..65_536).map(|i| RosterEntry::new(format!("device:d{i}"), "kidDkidDkidDkidD")).collect();
        assert_eq!(record(5, &x, &g).mac_statement_for(&roster, &[], Some(BELOW)).unwrap_err().code(), "too_long");
    }

    #[test]
    fn epoch_zero_has_no_root_statement() {
        let (x, g) = (spki(), spki2());
        let r = record(0, &x, &g);
        assert_eq!(r.fields().unwrap_err().code(), "bad_input");
        assert_eq!(r.sig_statement_for(Signer::SelfKey).unwrap_err().code(), "bad_input");
        assert_eq!(r.mac_statement_for(&[], &[], None).unwrap_err().code(), "bad_input");
    }

    #[test]
    fn a_second_encoding_of_a_key_is_no_statement() {
        let (x, g) = (spki(), spki2());
        let good = x.clone();
        let mut compressed = vec![0x02];
        compressed.extend_from_slice(&good[27..59]);
        for (spki, code) in
            [(compressed, "bad_point"), (good[..90].to_vec(), "bad_point"), (vec![0u8; 91], "bad_point")]
        {
            let r = record(5, &spki, &g);
            assert_eq!(r.fields().unwrap_err().code(), code);
            assert_eq!(r.mac_statement_for(&[], &[], None).unwrap_err().code(), code);
            assert_eq!(r.sig_statement_for(Signer::SelfKey).unwrap_err().code(), code);
        }
    }

    #[test]
    fn a_fingerprint_is_twelve_groups_of_five_digits() {
        let fp = fingerprint("acc_vayne", &spki()).unwrap();
        assert_eq!(fp.len(), 12);
        assert!(fp.iter().all(|g| g.len() == 5 && g.bytes().all(|b| b.is_ascii_digit())));
        assert_eq!(fingerprint("acc_vayne", &[0; 91]).unwrap_err(), Error::BadPoint);
        // the account is in the input: another account's key has another fingerprint
        assert_ne!(fingerprint("acc_other", &spki()).unwrap(), fp);
    }

    #[cfg(feature = "seal")]
    #[test]
    fn macs_and_signatures_over_a_root() {
        let (x, _) = (spki(), spki2());
        let kmac = [7u8; 32];
        let roster = [RosterEntry::new("device:d1", "kidD1kidD1kidD1kidD1")];
        // the record names the key that signs it: a `self` signature must be by `sign_spki`
        let g = crate::keys::crypto::secret_from_scalar(&[3u8; 32]).unwrap();
        let g_spki = crate::keys::crypto::spki(&g.public_key());
        let r = record(5, &x, &g_spki);
        let tag = r.mac(&kmac, &roster, &[], Some(BELOW)).unwrap();
        assert_eq!(tag.len(), 43);
        assert!(r.mac_verifies(&kmac, &roster, &[], Some(BELOW), &tag32(&tag)).unwrap());
        assert!(!r.mac_verifies(&[8u8; 32], &roster, &[], Some(BELOW), &tag32(&tag)).unwrap());
        assert!(!r.mac_verifies(&kmac, &roster, &[], Some(BELOW), &[0u8; 32]).unwrap());

        let sig = r.sign(Signer::SelfKey, &crate::keys::crypto::pkcs8(&g)).unwrap();
        assert_eq!(sig.len(), 86);
        let g_spki_b64 = crate::seal::enc::b64(&g_spki);
        assert!(r.sig_verifies(Signer::SelfKey, &g_spki_b64, &sig).unwrap());
        // the same signature is not the chain's
        assert!(!r.sig_verifies(Signer::Previous, &g_spki_b64, &sig).unwrap());

        // a valid signature by another key is not this root's `self` (§4.7): the statement is the
        // same, the signer is not the key the record names
        let other = crate::keys::crypto::secret_from_scalar(&[4u8; 32]).unwrap();
        let other_spki = crate::keys::crypto::spki(&other.public_key());
        let other_sig =
            crate::seal::enc::b64(&crate::keys::crypto::sign(&other, &r.sig_statement_for(Signer::SelfKey).unwrap()));
        assert!(crate::keys::crypto::verifies(
            &other.public_key(),
            &r.sig_statement_for(Signer::SelfKey).unwrap(),
            &crate::keys::crypto::signature(&crate::seal::enc::unb64(&other_sig, "sig").unwrap()).unwrap()
        ));
        assert!(!r.sig_verifies(Signer::SelfKey, &crate::seal::enc::b64(&other_spki), &other_sig).unwrap());
    }
}
