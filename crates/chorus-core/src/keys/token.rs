//! A content token's `key.token` MAC (ENCRYPTION.md §4.8, §4.9, §6.9): `lp(token_id) lp(root)
//! lp(ring) u8(revoked)`, under the `Kmac` of the root it names.

use super::statement::mac_statement;
use crate::seal::enc::Buf;
use crate::seal::error::Result;

/// The MAC purpose of a `key.token` (§4.9).
pub const MAC_PURPOSE: &str = "token";

/// The token record a device checks: the token's id, the kid of the root whose `Ring` seal its
/// `ring`, that `ring` itself, and whether this record revokes the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenRecord<'a> {
    pub token_id: &'a str,
    /// `kid(RKₑ)` of the root the token key is sealed under.
    pub root: &'a str,
    /// The token key `TK` wrapped under that root's `Ring`, base64url (80 characters).
    pub ring: &'a str,
    pub revoked: bool,
}

impl TokenRecord<'_> {
    /// The MAC fields of `key.token` (§4.9): `lp(token_id) lp(root) lp(ring) u8(revoked)`.
    pub fn mac_fields(&self) -> Result<Vec<u8>> {
        let mut b = Buf::new();
        b.lp(self.token_id)?.lp(self.root)?.lp(self.ring)?.u8(u8::from(self.revoked));
        Ok(b.into_vec())
    }

    /// The MAC statement, purpose `token`, under the account's `Kmac` of `root`.
    pub fn mac_statement(&self, account: &str) -> Result<Vec<u8>> {
        mac_statement(MAC_PURPOSE, account, &self.mac_fields()?)
    }
}

#[cfg(feature = "seal")]
mod sealed {
    use super::TokenRecord;
    use crate::keys::crypto;
    use crate::seal::enc::b64;
    use crate::seal::error::Result;

    impl TokenRecord<'_> {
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

    fn record() -> TokenRecord<'static> {
        TokenRecord {
            token_id: "tok_1",
            root: "RK5KIDRK5KIDRK5KIDRK5K",
            ring: "QUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJD",
            revoked: false,
        }
    }

    #[test]
    fn the_fields_are_id_root_ring_and_a_byte() {
        let r = record();
        let f = r.mac_fields().unwrap();
        assert_eq!(
            f,
            [
                &[0, 5][..],
                b"tok_1",
                &[0, 22],
                b"RK5KIDRK5KIDRK5KIDRK5K",
                &[0, 80],
                b"QUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJDQUJD",
                &[0]
            ]
            .concat()
        );
        assert!(r.mac_statement("acc_vayne").unwrap().starts_with(b"chorus-mac/1\0\0\x05token\0\x09acc_vayne"));
        // the revoked flag is one byte and changes the statement
        let revoked = TokenRecord { revoked: true, ..r };
        assert_ne!(revoked.mac_fields().unwrap(), f);
        assert_eq!(revoked.mac_fields().unwrap().last(), Some(&1));
    }

    #[cfg(feature = "seal")]
    #[test]
    fn a_token_mac_binds_its_flag() {
        let r = record();
        let tag = r.mac(&[3u8; 32], "acc_vayne").unwrap();
        assert_eq!(tag.len(), 43);
        assert!(r.mac_verifies(&[3u8; 32], "acc_vayne", &tag32(&tag)).unwrap());
        assert!(!TokenRecord { revoked: true, ..r }.mac_verifies(&[3u8; 32], "acc_vayne", &tag32(&tag)).unwrap());
        assert!(!r.mac_verifies(&[4u8; 32], "acc_vayne", &tag32(&tag)).unwrap());
    }
}
