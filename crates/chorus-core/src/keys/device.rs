//! A device's three statements (ENCRYPTION.md §4.1, §4.8, §4.9): the MAC of its `key.device`, the
//! `link` tag a device that redeemed a Link puts in its own record, and `seal_sig`, which the
//! server checks when the device registers its seal key.
//!
//! `seal_sig` is the one signature in the design over *text* rather than a framed statement: ECDSA
//! by the device key over `"chorus-seal-key\n" + device_id + "\n" + b64(SPKI(seal key))`, no
//! `chorus-sig/1` frame (§4.1). It is a device statement, not an account one.

use super::code::is_canonical_spki;
use super::statement::mac_statement;
use crate::seal::enc::{Buf, b64};
use crate::seal::error::{Error, Result};

/// The MAC purpose of a `key.device` (§4.9).
pub const MAC_PURPOSE: &str = "device";
/// The label of the `link` tag of §4.9 (`HKDF(L, "chorus/v1/link")` keys its HMAC).
pub const LINK_LABEL: &str = "chorus-linked/1";
/// The text `seal_sig` signs, before the device id and the seal key (§4.1).
pub const SEAL_SIG_PREFIX: &str = "chorus-seal-key\n";
/// The Link secret's length (§4.2): 16 bytes, so a `&[u8; 16]` cannot be the wrong secret length.
pub const LINK_SECRET_LEN: usize = 16;

fn canonical(spki: &[u8]) -> Result<()> {
    if is_canonical_spki(spki) { Ok(()) } else { Err(Error::BadPoint) }
}

/// The device a statement is about: its id and the canonical SPKI of its seal key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SealKeyStatement<'a> {
    pub device_id: &'a str,
    pub seal_spki: &'a [u8],
}

impl SealKeyStatement<'_> {
    /// The MAC fields of `key.device` (§4.9): `lp(device_id) lp(SPKI(seal key))`.
    pub fn mac_fields(&self) -> Result<Vec<u8>> {
        canonical(self.seal_spki)?;
        let mut b = Buf::new();
        b.lp(self.device_id)?.lp(self.seal_spki)?;
        Ok(b.into_vec())
    }

    /// The MAC statement of `key.device`, purpose `device`, under the account's `Kmacₑ`.
    pub fn mac_statement(&self, account: &str) -> Result<Vec<u8>> {
        mac_statement(MAC_PURPOSE, account, &self.mac_fields()?)
    }
}

/// The `link` tag of §4.9: `HMAC-SHA256(HKDF(L, "chorus/v1/link"), "chorus-linked/1" 0x00
/// lp(account id) lp(device id) lp(SPKI(seal key)))`, 43 characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkTag<'a> {
    pub account: &'a str,
    pub device_id: &'a str,
    pub seal_spki: &'a [u8],
}

impl LinkTag<'_> {
    /// The statement the link key's HMAC covers.
    pub fn statement(&self) -> Result<Vec<u8>> {
        canonical(self.seal_spki)?;
        let mut b = Buf::labelled(LINK_LABEL);
        b.lp(self.account)?.lp(self.device_id)?.lp(self.seal_spki)?;
        Ok(b.into_vec())
    }
}

/// The `seal_sig` of §4.1, over the text `"chorus-seal-key\n" + device_id + "\n" + b64(SPKI)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SealSig<'a> {
    pub device_id: &'a str,
    pub seal_spki: &'a [u8],
}

impl SealSig<'_> {
    /// The UTF-8 text the device key signs (no trailing newline).
    pub fn text(&self) -> Result<String> {
        canonical(self.seal_spki)?;
        Ok(format!("{SEAL_SIG_PREFIX}{}\n{}", self.device_id, b64(self.seal_spki)))
    }
}

#[cfg(feature = "seal")]
mod sealed {
    use super::{LINK_SECRET_LEN, LinkTag, SealKeyStatement, SealSig};
    use crate::keys::crypto::{self, Label};
    use crate::seal::enc::{b64, unb64};
    use crate::seal::error::Result;

    impl SealKeyStatement<'_> {
        /// `mac = b64(HMAC-SHA256(Kmacₑ, statement))`, 43 characters (§4.9).
        pub fn mac(&self, kmac: &[u8; crypto::KEY_LEN], account: &str) -> Result<String> {
            let statement = self.mac_statement(account)?;
            Ok(b64(&crypto::mac(kmac, &statement)))
        }

        /// Whether `tag` is this record's MAC: the statement, then the tag (32 bytes, decoded by the
        /// caller), then the HMAC.
        pub fn mac_verifies(
            &self,
            kmac: &[u8; crypto::KEY_LEN],
            account: &str,
            tag: &[u8; crypto::KEY_LEN],
        ) -> Result<bool> {
            let statement = self.mac_statement(account)?;
            Ok(crypto::mac_verify(kmac, &statement, tag))
        }
    }

    impl LinkTag<'_> {
        /// The tag, keyed by `HKDF(L, "chorus/v1/link")` where `L` is the Link's 16-byte secret.
        /// The statement is built first, so a non-canonical seal key is refused before the secret
        /// is derived from.
        pub fn tag(&self, link_secret: &[u8; LINK_SECRET_LEN]) -> Result<String> {
            let statement = self.statement()?;
            let key = crypto::hkdf(link_secret, Label::Link);
            Ok(b64(&crypto::mac(&key, &statement)))
        }

        /// Whether `tag` is this device's link tag under that secret: the statement, then the tag's
        /// 32 bytes, then the derivation, then the HMAC.
        pub fn tag_verifies(&self, link_secret: &[u8; LINK_SECRET_LEN], tag: &[u8; crypto::KEY_LEN]) -> Result<bool> {
            let statement = self.statement()?;
            let key = crypto::hkdf(link_secret, Label::Link);
            Ok(crypto::mac_verify(&key, &statement, tag))
        }
    }

    impl SealSig<'_> {
        /// `b64(r ‖ s)`, 86 characters, ECDSA P-256/SHA-256 by the device key over the text. The
        /// text is built first, so a bad seal key is refused before the private key is parsed.
        pub fn sign(&self, device_pkcs8: &[u8]) -> Result<String> {
            let text = self.text()?;
            let d = crypto::secret_from_pkcs8(device_pkcs8)?;
            Ok(b64(&crypto::sign(&d, text.as_bytes())))
        }

        /// Whether a signature is this device's over this seal key. The enrolling server checks
        /// it with the device's own `public_key`. The refusals come in the web's order: the text
        /// (a bad `seal_spki` is `bad_point`), then the signature (`bad_signature`), then the
        /// device key's text (`bad_base64`) and point (`bad_point`).
        pub fn verifies(&self, device_spki_b64: &str, sig_b64: &str) -> Result<bool> {
            let text = self.text()?;
            let sig = crypto::signature(&unb64(sig_b64, "signature")?)?;
            let spki = unb64(device_spki_b64, "device_spki")?;
            let q = crypto::public_from_spki(&spki)?;
            Ok(crypto::verifies(&q, text.as_bytes(), &sig))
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

    fn spki() -> Vec<u8> {
        crate::seal::enc::unb64(
            "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEaxfR8uEsQkf4vOblY6RA8ncDfYEt6zOg9KE5RdiYwpZP40Li_hp_m47n60p8D54WK84zV2sxXs7LtkBoN79R9Q",
            "spki",
        )
        .unwrap()
    }

    #[test]
    fn the_device_mac_is_id_and_seal_key() {
        let key = spki();
        let st = SealKeyStatement { device_id: "dev_abc", seal_spki: &key };
        assert_eq!(
            st.mac_statement("acc_vayne").unwrap(),
            [&b"chorus-mac/1\0\0\x06device\0\x09acc_vayne"[..], &[0, 7], b"dev_abc", &[0, 91], &key].concat()
        );
        let mut r = SealKeyStatement { device_id: "dev_abd", seal_spki: &key };
        assert_ne!(r.mac_statement("acc_vayne").unwrap(), st.mac_statement("acc_vayne").unwrap());
        r.seal_spki = &key[..90];
        assert_eq!(r.mac_statement("acc_vayne").unwrap_err(), Error::BadPoint);
    }

    #[test]
    fn the_link_tag_is_keyed_by_the_link_key_not_the_secret() {
        let key = spki();
        let t = LinkTag { account: "acc_vayne", device_id: "dev_abc", seal_spki: &key };
        let st = t.statement().unwrap();
        assert!(st.starts_with(b"chorus-linked/1\0\0\x09acc_vayne\0\x07dev_abc\0\x5b"));
        assert!(st.ends_with(&key));
        // the device that wrote it and the key it holds are both in the statement
        assert_ne!(LinkTag { device_id: "dev_other", ..t }.statement().unwrap(), st,);
    }

    #[test]
    fn seal_sig_signs_text_not_a_frame() {
        let key = spki();
        let s = SealSig { device_id: "dev_abc", seal_spki: &key };
        let text = s.text().unwrap();
        let want = format!("chorus-seal-key\ndev_abc\n{}", b64(&key));
        assert_eq!(text, want);
        assert_eq!(text.matches('\n').count(), 2);
        assert!(!text.ends_with('\n'));
        assert_eq!(SealSig { device_id: "dev_abc", seal_spki: &key[..91 - 1] }.text().unwrap_err(), Error::BadPoint);
    }

    #[cfg(feature = "seal")]
    #[test]
    fn tags_lengths_and_refusals() {
        let key = spki();
        let key2 = spki();
        let st = SealKeyStatement { device_id: "dev_abc", seal_spki: &key };
        let tag = st.mac(&[7u8; 32], "acc_vayne").unwrap();
        assert_eq!(tag.len(), 43);
        assert!(st.mac_verifies(&[7u8; 32], "acc_vayne", &tag32(&tag)).unwrap());
        assert!(!st.mac_verifies(&[8u8; 32], "acc_vayne", &tag32(&tag)).unwrap());

        let t = LinkTag { account: "acc_vayne", device_id: "dev_abc", seal_spki: &key };
        let link = t.tag(&[9u8; 16]).unwrap();
        assert_eq!(link.len(), 43);
        assert!(t.tag_verifies(&[9u8; 16], &tag32(&link)).unwrap());
        assert!(!t.tag_verifies(&[10u8; 16], &tag32(&link)).unwrap());

        let g = crate::keys::crypto::secret_from_scalar(&[3u8; 32]).unwrap();
        let g_spki = crate::keys::crypto::spki(&g.public_key());
        let s = SealSig { device_id: "dev_abc", seal_spki: &key };
        let sig = s.sign(&crate::keys::crypto::pkcs8(&g)).unwrap();
        assert_eq!(sig.len(), 86);
        assert!(s.verifies(&crate::seal::enc::b64(&g_spki), &sig).unwrap());
        assert!(
            !SealSig { device_id: "dev_abd", seal_spki: &key2 }
                .verifies(&crate::seal::enc::b64(&g_spki), &sig)
                .unwrap()
        );
    }
}
