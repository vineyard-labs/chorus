//! A recovery key's two statements (ENCRYPTION.md §4.2, §4.8, §4.9): the MAC of its
//! `key.recovery` record, and the **recovery secret** the record's `private` wraps.
//!
//! The secret is the one plaintext that carries an anchor:
//! `"chorus-recovery-key/1" 0x00 lp(account id) u32be(e₀) lp(SPKI(G_e₀)) lp(PKCS#8)`, where `e₀` is
//! the root epoch current when the recovery key was made and `G_e₀` that epoch's signing key. A
//! recovering device accepts only roots that descend from it (§5.7). Its framing is always
//! compiled — the web builds and reads it without a cipher — so [`RecoverySecret::decode`] checks
//! the label, every length and the end of the input, but not that the private half parses.

use super::code::is_canonical_spki;
use super::statement::mac_statement;
use crate::seal::enc::{Buf, sorted};
use crate::seal::error::{Error, Result};

/// The MAC purpose of a `key.recovery` (§4.9).
pub const MAC_PURPOSE: &str = "recovery";
/// The label of the recovery secret, followed by its `0x00` terminator (§4.9).
pub const SECRET_LABEL: &str = "chorus-recovery-key/1";
/// The code's secret half (§4.9): 16 bytes, the seed `Krec` is derived from. The 20-byte
/// `s ‖ check` a record carries is not it.
pub const CODE_SECRET_LEN: usize = 16;

/// Which recovery key a record is: the code's, or the friends' split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Code,
    Shares,
}

impl Kind {
    pub fn text(self) -> &'static str {
        match self {
            Kind::Code => "code",
            Kind::Shares => "shares",
        }
    }

    pub fn parse(s: &str) -> Result<Kind> {
        match s {
            "code" => Ok(Kind::Code),
            "shares" => Ok(Kind::Shares),
            other => Err(Error::BadInput(format!("{other:?} is not a recovery kind"))),
        }
    }
}

/// The MAC statement of `key.recovery` (§4.9):
/// `lp(rid) lp(kind) lp(SPKI(public)) lp(private) u8(threshold, 0 if none) ls(holders, sorted)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryRecord<'a> {
    /// The recovery key's id, `recovery:<rid>`'s `rid` (§4.2).
    pub rid: &'a str,
    pub kind: Kind,
    /// `SPKI` of the recovery key's public half.
    pub public_spki: &'a [u8],
    /// The wrapped private half, base64url, as the record carries it.
    pub private: &'a str,
    /// The split's threshold; `None` for a code.
    pub threshold: Option<u8>,
    /// The split's holders, account ids; empty for a code.
    pub holders: &'a [String],
}

/// §4.8's rules for a recovery kind, on the three fields that decide them: a **code** has no
/// threshold and no holders; a **split** has a threshold `2 ≤ t ≤ holders ≤ 10`, and its holders are
/// distinct. Public so the api can apply them before it decodes the record's public key, which is
/// where the web applies them too: two bad arguments give the same code on both sides.
pub fn check_kind(kind: Kind, threshold: Option<u8>, holders: &[String]) -> Result<()> {
    match kind {
        Kind::Code => {
            if threshold.is_some() || !holders.is_empty() {
                return Err(Error::BadInput("a code's recovery key has no threshold and no holders".into()));
            }
        }
        Kind::Shares => {
            let threshold = threshold.ok_or_else(|| Error::BadInput("a split has a threshold".into()))?;
            if threshold < 2 {
                return Err(Error::BadInput("a split's threshold is at least 2".into()));
            }
            if holders.len() > 10 {
                return Err(Error::BadInput("a split has at most 10 holders".into()));
            }
            if usize::from(threshold) > holders.len() {
                return Err(Error::BadInput("a split's threshold cannot exceed its holders".into()));
            }
            let sorted = sorted(holders);
            if sorted.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err(Error::BadInput("a split's holders are distinct accounts".into()));
            }
        }
    }
    Ok(())
}

impl RecoveryRecord<'_> {
    /// §4.8's rules for the kind, which decide whether this record is recoverable at all: a **code**
    /// has no threshold and no holders; a **split** has a threshold `2 ≤ t ≤ holders ≤ 10` and its
    /// holders are distinct — one account holding two shares would be "two of them" (§1.1) alone,
    /// and ten is what bounds the subsets a recovering device tries (§5.8's 252).
    fn check_kind(&self) -> Result<()> {
        check_kind(self.kind, self.threshold, self.holders)
    }

    /// The MAC fields of `key.recovery` (§4.9).
    pub fn mac_fields(&self) -> Result<Vec<u8>> {
        self.check_kind()?;
        if !is_canonical_spki(self.public_spki) {
            return Err(Error::BadPoint);
        }
        let mut b = Buf::new();
        b.lp(self.rid)?
            .lp(self.kind.text())?
            .lp(self.public_spki)?
            .lp(self.private)?
            .u8(self.threshold.unwrap_or(0))
            .ls(&sorted(self.holders))?;
        Ok(b.into_vec())
    }

    /// The MAC statement, purpose `recovery`, under the `Kmac` of the root its `epoch` names.
    pub fn mac_statement(&self, account: &str) -> Result<Vec<u8>> {
        mac_statement(MAC_PURPOSE, account, &self.mac_fields()?)
    }
}

/// The recovery secret as the wrapping side builds it (§4.9). `private_pkcs8` is the recovery key's
/// private half, which the caller wraps under `Krec` or `Kf` after this framing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoverySecret<'a> {
    pub account: &'a str,
    pub anchor_epoch: u32,
    /// `SPKI(G_e₀)`, the anchor's signing key.
    pub sign_spki: &'a [u8],
    pub private_pkcs8: &'a [u8],
}

impl RecoverySecret<'_> {
    /// `"chorus-recovery-key/1" 0x00 lp(account id) u32be(e₀) lp(SPKI(G_e₀)) lp(PKCS#8)`.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if !is_canonical_spki(self.sign_spki) {
            return Err(Error::BadPoint);
        }
        if self.private_pkcs8.is_empty() {
            return Err(Error::BadLength { what: "recovery secret's PKCS#8", got: 0 });
        }
        let mut b = Buf::labelled(SECRET_LABEL);
        b.lp(self.account)?.u32(self.anchor_epoch).lp(self.sign_spki)?.lp(self.private_pkcs8)?;
        Ok(b.into_vec())
    }

    /// Read a recovery secret: the label, each length as stated, and then the end of the input. A
    /// wrong label, a truncated field or a trailing byte is `bad_input` (§4.9: decoding is strict).
    /// The order is the one refusal order: the whole label, then each field with its own checks as
    /// it is read (a non-canonical `sign_spki` is `bad_point` before the private half is read), so
    /// two bad arguments always give the same code as the web's.
    pub fn decode(bytes: &[u8]) -> Result<OwnedRecoverySecret> {
        let mut r = Reader::new(bytes);
        r.label(SECRET_LABEL)?;
        let account = r.lp()?;
        let account = core::str::from_utf8(account)
            .map_err(|_| Error::BadInput("the recovery secret's account is not UTF-8".into()))?
            .to_string();
        let anchor_epoch = r.u32()?;
        let sign_spki = r.lp()?.to_vec();
        if !is_canonical_spki(&sign_spki) {
            return Err(Error::BadPoint);
        }
        let private_pkcs8 = r.lp()?.to_vec();
        if private_pkcs8.is_empty() {
            return Err(Error::BadLength { what: "recovery secret's PKCS#8", got: 0 });
        }
        r.end()?;
        Ok(OwnedRecoverySecret { account, anchor_epoch, sign_spki, private_pkcs8 })
    }
}

/// A decoded recovery secret: the same fields, owned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedRecoverySecret {
    pub account: String,
    pub anchor_epoch: u32,
    pub sign_spki: Vec<u8>,
    pub private_pkcs8: Vec<u8>,
}

/// A byte reader that never runs past its input and refuses to stop before the end (§4.9).
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Reader { bytes, at: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(n).ok_or_else(|| Error::BadInput("recovery secret overflows".into()))?;
        let got =
            self.bytes.get(self.at..end).ok_or(Error::BadLength { what: "recovery secret", got: self.bytes.len() })?;
        self.at = end;
        Ok(got)
    }

    fn label(&mut self, label: &str) -> Result<()> {
        if self.take(label.len())? != label.as_bytes() || self.take(1)? != [0] {
            return Err(Error::BadInput("not a chorus recovery secret".into()));
        }
        Ok(())
    }

    fn lp(&mut self) -> Result<&'a [u8]> {
        let n = self.take(2)?;
        let n = usize::from(u16::from_be_bytes([n[0], n[1]]));
        self.take(n)
    }

    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn end(&self) -> Result<()> {
        if self.at == self.bytes.len() {
            Ok(())
        } else {
            Err(Error::BadInput("trailing bytes after a recovery secret".into()))
        }
    }
}

#[cfg(feature = "seal")]
mod sealed {
    use super::{CODE_SECRET_LEN, RecoveryRecord, RecoverySecret};
    use crate::keys::crypto::{self, Label};
    use crate::seal::enc::b64;
    use crate::seal::error::Result;

    impl RecoveryRecord<'_> {
        /// `mac = b64(HMAC-SHA256(Kmac, statement))`, 43 characters.
        pub fn mac(&self, kmac: &[u8; crypto::KEY_LEN], account: &str) -> Result<String> {
            let statement = self.mac_statement(account)?;
            Ok(b64(&crypto::mac(kmac, &statement)))
        }

        /// Whether `tag` is this record's MAC: the statement first, then the 32-byte tag the caller
        /// decoded, then the HMAC.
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

    impl RecoverySecret<'_> {
        /// `Krec = HKDF(code secret, "chorus/v1/recovery-code")`: what the code's copy is wrapped
        /// under (§4.2, §4.9). The split's `Kf` is drawn, not derived. The secret is the 16 bytes
        /// of §4.9's recovery code, not the 20-byte `s ‖ check` it is checked with.
        pub fn code_key(code_secret: &[u8; CODE_SECRET_LEN]) -> [u8; crypto::KEY_LEN] {
            crypto::hkdf(code_secret, Label::RecoveryCode)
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

    fn secret<'a>(account: &'a str, spki: &'a [u8], pkcs8: &'a [u8]) -> RecoverySecret<'a> {
        RecoverySecret { account, anchor_epoch: 7, sign_spki: spki, private_pkcs8: pkcs8 }
    }

    #[test]
    fn the_secret_is_a_labelled_framed_record() {
        let s = spki();
        let pkcs8 = [0x30u8; 138];
        let bytes = secret("acc_vayne", &s, &pkcs8).encode().unwrap();
        let mut want = Vec::new();
        want.extend_from_slice(b"chorus-recovery-key/1\0");
        want.extend_from_slice(&[0, 9]);
        want.extend_from_slice(b"acc_vayne");
        want.extend_from_slice(&7u32.to_be_bytes());
        want.extend_from_slice(&[0, 91]);
        want.extend_from_slice(&s);
        want.extend_from_slice(&[0, 138]);
        want.extend_from_slice(&pkcs8);
        assert_eq!(bytes, want);
        let back = RecoverySecret::decode(&bytes).unwrap();
        assert_eq!(back.account, "acc_vayne");
        assert_eq!(back.anchor_epoch, 7);
        assert_eq!(back.sign_spki, s);
        assert_eq!(back.private_pkcs8, pkcs8);
    }

    #[test]
    fn decoding_refuses_a_wrong_label_a_trailing_byte_and_a_bad_key() {
        let s = spki();
        let bytes = secret("acc_vayne", &s, &[0x30u8; 138]).encode().unwrap();
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(RecoverySecret::decode(&trailing).unwrap_err().code(), "bad_input");
        let mut label = bytes.clone();
        label[0] = b'C';
        assert_eq!(RecoverySecret::decode(&label).unwrap_err().code(), "bad_input");
        // the 0x00 after the label is part of the label
        let mut no_nul = bytes.clone();
        no_nul[SECRET_LABEL.len()] = 1;
        assert_eq!(RecoverySecret::decode(&no_nul).unwrap_err().code(), "bad_input");
        // a truncated frame is a length error, not a panic
        assert_eq!(RecoverySecret::decode(&bytes[..bytes.len() - 1]).unwrap_err().code(), "bad_length");
        assert_eq!(RecoverySecret::decode(&[]).unwrap_err().code(), "bad_length");
        // an empty private half, and a second encoding of a signing key
        let empty = secret("acc_vayne", &s, &[]);
        assert_eq!(empty.encode().unwrap_err().code(), "bad_length");
        let mut not_spki = bytes.clone();
        let at = not_spki.windows(s.len()).position(|w| w == s.as_slice()).expect("the SPKI is in the secret");
        not_spki[at] = 0;
        assert_eq!(RecoverySecret::decode(&not_spki).unwrap_err().code(), "bad_point");
        assert_eq!(secret("acc", &s[..90], &[1]).encode().unwrap_err().code(), "bad_point");
    }

    #[test]
    fn the_record_mac_fields_are_the_documents_order() {
        let s = spki();
        let holders = vec!["acc_z".to_string(), "acc_a".to_string()];
        let r = RecoveryRecord {
            rid: "rid_1",
            kind: Kind::Shares,
            public_spki: &s,
            private: "cHJpdmF0ZQ",
            threshold: Some(2),
            holders: &holders,
        };
        let f = r.mac_fields().unwrap();
        assert_eq!(
            f,
            [
                &[0, 5][..],
                b"rid_1",
                &[0, 6],
                b"shares",
                &[0, 91],
                &s,
                &[0, 10],
                b"cHJpdmF0ZQ",
                &[2],
                &[0, 2, 0, 5],
                b"acc_a",
                &[0, 5],
                b"acc_z"
            ]
            .concat()
        );
        assert!(r.mac_statement("acc_vayne").unwrap().starts_with(b"chorus-mac/1\0\0\x08recovery\0\x09acc_vayne"));
        // a code has threshold 0 and no holders
        let code = RecoveryRecord { kind: Kind::Code, threshold: None, holders: &[], ..r };
        assert!(code.mac_fields().unwrap().ends_with(&[0, 0, 0]));
        assert_eq!(Kind::parse("split").unwrap_err().code(), "bad_input");
        assert_eq!(Kind::parse("shares").unwrap(), Kind::Shares);
    }

    #[test]
    fn a_records_kind_decides_its_threshold_and_holders() {
        let s = spki();
        let two = vec!["acc_a".to_string(), "acc_b".to_string()];
        let code = RecoveryRecord {
            rid: "rid_1",
            kind: Kind::Code,
            public_spki: &s,
            private: "cHJpdmF0ZQ",
            threshold: None,
            holders: &[],
        };
        // a code has no threshold and no holders
        assert!(code.mac_fields().is_ok());
        assert_eq!(RecoveryRecord { threshold: Some(2), ..code }.mac_fields().unwrap_err().code(), "bad_input");
        assert_eq!(RecoveryRecord { holders: &two[..1], ..code }.mac_fields().unwrap_err().code(), "bad_input");
        assert_eq!(RecoveryRecord { threshold: Some(0), ..code }.mac_fields().unwrap_err().code(), "bad_input");

        // a split has 2 <= threshold <= holders <= 10, and distinct holders
        let split = RecoveryRecord {
            rid: "rid_2",
            kind: Kind::Shares,
            public_spki: &s,
            private: "cHJpdmF0ZQ",
            threshold: Some(2),
            holders: &two,
        };
        assert!(split.mac_fields().is_ok());
        for broken in [
            RecoveryRecord { threshold: None, ..split },
            RecoveryRecord { threshold: Some(1), ..split },
            RecoveryRecord { threshold: Some(3), ..split },
        ] {
            assert_eq!(broken.mac_fields().unwrap_err().code(), "bad_input");
        }
        let eleven: Vec<String> = (0..11).map(|i| format!("acc_{i}")).collect();
        assert_eq!(
            RecoveryRecord { threshold: Some(2), holders: &eleven, ..split }.mac_fields().unwrap_err().code(),
            "bad_input"
        );
        let repeated = vec!["acc_a".to_string(), "acc_a".to_string()];
        assert_eq!(RecoveryRecord { holders: &repeated, ..split }.mac_fields().unwrap_err().code(), "bad_input");
    }

    #[cfg(feature = "seal")]
    #[test]
    fn a_recovery_mac_binds_the_holders() {
        let s = spki();
        let holders = vec!["acc_a".to_string(), "acc_b".to_string()];
        let r = RecoveryRecord {
            rid: "rid_1",
            kind: Kind::Shares,
            public_spki: &s,
            private: "cHJpdmF0ZQ",
            threshold: Some(2),
            holders: &holders,
        };
        let tag = r.mac(&[5u8; 32], "acc_vayne").unwrap();
        assert_eq!(tag.len(), 43);
        assert!(r.mac_verifies(&[5u8; 32], "acc_vayne", &tag32(&tag)).unwrap());
        let other = vec!["acc_a".to_string(), "acc_c".to_string()];
        assert!(!RecoveryRecord { holders: &other, ..r }.mac_verifies(&[5u8; 32], "acc_vayne", &tag32(&tag)).unwrap());
        assert!(!r.mac_verifies(&[6u8; 32], "acc_vayne", &tag32(&tag)).unwrap());
        assert_eq!(RecoverySecret::code_key(&[1u8; 16]).len(), 32);
    }
}
