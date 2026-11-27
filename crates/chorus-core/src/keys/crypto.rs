//! The primitives of ENCRYPTION.md §4.9 (feature `seal`): HKDF and its labels, `kid(S)`,
//! AES-256-GCM, the symmetric and ECIES wraps, HMAC over MAC statements, ECDSA P-256/SHA-256
//! over signature statements, and P-256 keys in the forms WebCrypto imports.
//!
//! Crates: `hkdf`/`hmac` 0.12 over `sha2` 0.10 (core's), `aes-gcm` 0.10, `p256` 0.14. `p256`
//! hashes for ECDSA and RFC 6979 with its own `sha2` 0.11/`hmac` 0.13; no type crosses between the
//! two, so they never clash (NOTES, "Track E crates").

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use p256::ecdsa::signature::{Signer, Verifier};
use p256::ecdsa::{Signature, SigningKey, VerifyingKey};
use p256::elliptic_curve::sec1::ToSec1Point;
use p256::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey};
use p256::{PublicKey, SecretKey};
use sha2::Sha256;

use super::statement::wrap_ad;
use crate::seal::enc::b64;
use crate::seal::error::{Error, Result};

pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;
pub const TAG_LEN: usize = 16;
/// An uncompressed P-256 point: `0x04 ‖ x ‖ y`.
pub const POINT_LEN: usize = 65;

/// The HKDF labels of §4.9 (`chorus/v1/ecies` is [`ecies_key`], which also takes a salt).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    Seal,
    Wrap,
    Kid,
    AccountPrivate,
    Keyring,
    AccountMac,
    Link,
    RecoveryCode,
    /// `HKDF(a, …)` of a comparison code's 10 secret bytes (§4.9).
    Approve,
    Token,
    File,
    Thumb,
}

impl Label {
    pub const ALL: [Label; 12] = [
        Label::Seal,
        Label::Wrap,
        Label::Kid,
        Label::AccountPrivate,
        Label::Keyring,
        Label::AccountMac,
        Label::Link,
        Label::RecoveryCode,
        Label::Approve,
        Label::Token,
        Label::File,
        Label::Thumb,
    ];

    pub fn text(self) -> &'static str {
        match self {
            Label::Seal => "chorus/v1/seal",
            Label::Wrap => "chorus/v1/wrap",
            Label::Kid => "chorus/v1/kid",
            Label::AccountPrivate => "chorus/v1/account-private",
            Label::Keyring => "chorus/v1/keyring",
            Label::AccountMac => "chorus/v1/account-mac",
            Label::Link => "chorus/v1/link",
            Label::RecoveryCode => "chorus/v1/recovery-code",
            Label::Approve => "chorus/v1/approve",
            Label::Token => "chorus/v1/token",
            Label::File => "chorus/v1/file",
            Label::Thumb => "chorus/v1/thumb",
        }
    }

    pub fn parse(s: &str) -> Result<Label> {
        Label::ALL.into_iter().find(|l| l.text() == s).ok_or_else(|| Error::UnknownLabel(s.to_string()))
    }
}

pub const ECIES_LABEL: &str = "chorus/v1/ecies";

/// `HKDF-SHA256(ikm = x, salt = empty, info = label)`, 32 bytes.
pub fn hkdf(x: &[u8], label: Label) -> [u8; KEY_LEN] {
    #[cfg(test)]
    tests_counter::note();
    hkdf_raw(&[], x, label.text().as_bytes())
}

/// A count of HKDF calls, for the regressions that pin how much work a reader does before a tag is
/// checked (`seal::cipher::held_in`, laneB E1 Astra A6). Test builds only; per thread, so tests
/// running in parallel do not share a count.
#[cfg(test)]
pub(crate) mod tests_counter {
    use std::cell::Cell;

    thread_local! {
        static HKDF_CALLS: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn note() {
        HKDF_CALLS.with(|c| c.set(c.get() + 1));
    }

    pub(crate) fn reset() {
        HKDF_CALLS.with(|c| c.set(0));
    }

    pub(crate) fn get() -> usize {
        HKDF_CALLS.with(Cell::get)
    }
}

fn hkdf_raw(salt: &[u8], ikm: &[u8], info: &[u8]) -> [u8; KEY_LEN] {
    let mut out = [0u8; KEY_LEN];
    // 32 bytes is far below HKDF-SHA256's 8160-byte limit, so expand can't fail
    let _ = Hkdf::<Sha256>::new(Some(salt), ikm).expand(info, &mut out);
    out
}

/// `kid(S) = b64(HKDF(S, "chorus/v1/kid")[0..16])`, 22 characters.
pub fn kid_secret(s: &[u8]) -> String {
    b64(&kid_secret_bytes(s))
}

pub fn kid_secret_bytes(s: &[u8]) -> [u8; 16] {
    let mut k = [0u8; 16];
    k.copy_from_slice(&hkdf(s, Label::Kid)[..16]);
    k
}

/// AES-256-GCM: ciphertext with its 16-byte tag appended.
pub fn aes_seal(key: &[u8; KEY_LEN], nonce: &[u8; NONCE_LEN], ad: &[u8], plain: &[u8]) -> Vec<u8> {
    let c = Aes256Gcm::new(key.into());
    // encryption fails only past GCM's length limit (64 GiB); callers stay far below it
    c.encrypt(Nonce::from_slice(nonce), Payload { msg: plain, aad: ad }).unwrap_or_default()
}

/// AES-256-GCM open; [`Error::OpenFailed`] on any mismatch.
pub fn aes_open(key: &[u8; KEY_LEN], nonce: &[u8; NONCE_LEN], ad: &[u8], ct: &[u8]) -> Result<Vec<u8>> {
    let c = Aes256Gcm::new(key.into());
    c.decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad: ad }).map_err(|_| Error::OpenFailed)
}

/// A 32-byte key from a slice.
/// A secret or a tag of exactly `N` bytes, `bad_length` otherwise. Checked before the value is
/// used, so a wrong-length secret never reaches a derivation and a wrong-length tag never reaches
/// the HMAC (`keys::*` takes the fixed-size array, which cannot be wrong at all).
pub fn array<const N: usize>(x: &[u8], what: &'static str) -> Result<[u8; N]> {
    <[u8; N]>::try_from(x).map_err(|_| Error::BadLength { what, got: x.len() })
}

/// A 32-byte key argument (§4.9's `Kmac`, `Ka`, a tag).
pub fn key32(x: &[u8], what: &'static str) -> Result<[u8; KEY_LEN]> {
    array::<KEY_LEN>(x, what)
}

/// A 12-byte nonce from a slice.
pub fn nonce12(x: &[u8]) -> Result<[u8; NONCE_LEN]> {
    <[u8; NONCE_LEN]>::try_from(x).map_err(|_| Error::BadLength { what: "nonce", got: x.len() })
}

/// What a wrap is bound to: `what`, `to`, `context` (§4.9's wrap table; `context` empty unless
/// given).
#[derive(Debug, Clone, Copy)]
pub struct WrapFor<'a> {
    pub what: &'a str,
    pub to: &'a str,
    pub context: &'a [u8],
}

impl WrapFor<'_> {
    fn ad(&self) -> Result<Vec<u8>> {
        wrap_ad(self.what, self.to, self.context)
    }
}

/// The symmetric wrap of `secret` under the 32-byte key `s`:
/// `nonce ‖ AES-256-GCM(HKDF(S, "chorus/v1/wrap"), nonce, secret, wrap AD)` (80 characters in
/// base64url for a 32-byte secret).
pub fn wrap(s: &[u8; KEY_LEN], nonce: &[u8; NONCE_LEN], secret: &[u8], f: WrapFor<'_>) -> Result<Vec<u8>> {
    let ct = aes_seal(&hkdf(s, Label::Wrap), nonce, &f.ad()?, secret);
    Ok([nonce.as_slice(), &ct].concat())
}

pub fn unwrap(s: &[u8; KEY_LEN], wrapped: &[u8], f: WrapFor<'_>) -> Result<Vec<u8>> {
    if wrapped.len() < NONCE_LEN + TAG_LEN {
        return Err(Error::BadLength { what: "wrap", got: wrapped.len() });
    }
    let (nonce, ct) = wrapped.split_at(NONCE_LEN);
    aes_open(&hkdf(s, Label::Wrap), &nonce12(nonce)?, &f.ad()?, ct)
}

/// A P-256 private key from 32 bytes taken as a big-endian scalar: [`Error::Redraw`] if it is
/// zero or not below the curve order, so the caller draws again (§4.9's ephemeral key rule).
pub fn secret_from_scalar(d: &[u8]) -> Result<SecretKey> {
    if d.len() != KEY_LEN {
        return Err(Error::BadLength { what: "P-256 scalar", got: d.len() });
    }
    SecretKey::from_slice(d).map_err(|_| Error::Redraw)
}

/// Any valid PKCS#8 for P-256 (with or without the public key, as platforms export it).
pub fn secret_from_pkcs8(der: &[u8]) -> Result<SecretKey> {
    SecretKey::from_pkcs8_der(der).map_err(|_| Error::BadKey("not a P-256 PKCS#8 private key"))
}

/// PKCS#8 DER, with the public key included (as WebCrypto exports it).
pub fn pkcs8(sk: &SecretKey) -> Vec<u8> {
    sk.to_pkcs8_der().map(|d| d.as_bytes().to_vec()).unwrap_or_default()
}

/// `SPKI(Q)`: DER SubjectPublicKeyInfo, uncompressed point, 91 bytes.
pub fn spki(pk: &PublicKey) -> Vec<u8> {
    pk.to_public_key_der().map(|d| d.as_bytes().to_vec()).unwrap_or_default()
}

/// A public key from its SPKI. Only the canonical 91-byte encoding is a key (§4.9): the fixed
/// 27-byte header, `0x04` and the two coordinates; a compressed, hybrid or other DER encoding is
/// [`Error::BadPoint`], as WebCrypto refuses it too.
pub fn public_from_spki(der: &[u8]) -> Result<PublicKey> {
    if !crate::keys::code::is_canonical_spki(der) {
        return Err(Error::BadPoint);
    }
    PublicKey::from_public_key_der(der).map_err(|_| Error::BadPoint)
}

/// The uncompressed point `0x04 ‖ x ‖ y`.
pub fn point(pk: &PublicKey) -> [u8; POINT_LEN] {
    let mut p = [0u8; POINT_LEN];
    p.copy_from_slice(pk.to_sec1_point(false).as_bytes());
    p
}

/// A public key from an uncompressed point; refuses compressed forms, the identity and points
/// off the curve.
pub fn public_from_point(p: &[u8]) -> Result<PublicKey> {
    if p.len() != POINT_LEN || p[0] != 4 {
        return Err(Error::BadPoint);
    }
    PublicKey::from_sec1_bytes(p).map_err(|_| Error::BadPoint)
}

/// A private key as a JWK's members (`kty`, `crv`, `x`, `y`, `d`), for WebCrypto's `importKey("jwk")`.
pub fn jwk(sk: &SecretKey) -> serde_json::Value {
    let mut j = jwk_public(&sk.public_key());
    j["d"] = b64(&sk.to_bytes()).into();
    j
}

pub fn jwk_public(pk: &PublicKey) -> serde_json::Value {
    let p = point(pk);
    serde_json::json!({"kty": "EC", "crv": "P-256", "x": b64(&p[1..33]), "y": b64(&p[33..])})
}

/// `K = HKDF-SHA256(ikm = ECDH(e, Q).x (32 bytes, zero-padded on the left), salt = E ‖ Q, info = "chorus/v1/ecies")`.
pub fn ecies_key(e_point: &[u8; POINT_LEN], q_point: &[u8; POINT_LEN], shared_x: &[u8]) -> [u8; KEY_LEN] {
    hkdf_raw(&[e_point.as_slice(), q_point].concat(), shared_x, ECIES_LABEL.as_bytes())
}

/// ECDH on P-256: the x-coordinate of `d·Q` as 32 bytes, zero-padded on the left.
pub fn ecdh_x(d: &SecretKey, q: &PublicKey) -> [u8; KEY_LEN] {
    let shared = p256::ecdh::diffie_hellman(d.to_nonzero_scalar(), q.as_affine());
    let mut x = [0u8; KEY_LEN];
    x.copy_from_slice(shared.raw_secret_bytes());
    x
}

/// The ECIES wrap of `secret` to `q` with the caller's ephemeral key `e`:
/// `E (65) ‖ nonce (12) ‖ AES-256-GCM(K, nonce, secret, wrap AD)` (167 characters for 32 bytes).
pub fn ecies_wrap(
    e: &SecretKey,
    q: &PublicKey,
    nonce: &[u8; NONCE_LEN],
    secret: &[u8],
    f: WrapFor<'_>,
) -> Result<Vec<u8>> {
    let e_point = point(&e.public_key());
    let k = ecies_key(&e_point, &point(q), &ecdh_x(e, q));
    let ct = aes_seal(&k, nonce, &f.ad()?, secret);
    Ok([e_point.as_slice(), nonce, &ct].concat())
}

/// Open an ECIES wrap with the recipient's private key. Refuses an `E` that is not a valid point.
pub fn ecies_unwrap(d: &SecretKey, wrapped: &[u8], f: WrapFor<'_>) -> Result<Vec<u8>> {
    if wrapped.len() < POINT_LEN + NONCE_LEN + TAG_LEN {
        return Err(Error::BadLength { what: "ECIES wrap", got: wrapped.len() });
    }
    let (e_point, rest) = wrapped.split_at(POINT_LEN);
    let (nonce, ct) = rest.split_at(NONCE_LEN);
    let e = public_from_point(e_point)?;
    let mut ep = [0u8; POINT_LEN];
    ep.copy_from_slice(e_point);
    let k = ecies_key(&ep, &point(&d.public_key()), &ecdh_x(d, &e));
    aes_open(&k, &nonce12(nonce)?, &f.ad()?, ct)
}

/// HMAC-SHA256 of a MAC statement (`keys::statement::mac_statement`) under `Kmacₑ`.
pub fn mac(key: &[u8], statement: &[u8]) -> [u8; 32] {
    let mut m =
        <Hmac<Sha256> as Mac>::new_from_slice(key).unwrap_or_else(|_| unreachable!("HMAC takes any key length"));
    m.update(statement);
    m.finalize().into_bytes().into()
}

/// Constant-time check of a MAC.
pub fn mac_verify(key: &[u8], statement: &[u8], tag: &[u8]) -> bool {
    let Ok(mut m) = <Hmac<Sha256> as Mac>::new_from_slice(key) else { return false };
    m.update(statement);
    m.verify_slice(tag).is_ok()
}

/// ECDSA P-256 with SHA-256, deterministic (RFC 6979): `r ‖ s`, 64 bytes. `s` is left as the
/// algorithm gives it (p256 doesn't normalise to low `s`).
pub fn sign(g: &SecretKey, statement: &[u8]) -> [u8; 64] {
    let sig: Signature = SigningKey::from(g).sign(statement);
    let mut out = [0u8; 64];
    out.copy_from_slice(&sig.to_bytes());
    out
}

/// A parsed `r ‖ s` signature. Only 64 bytes with `1 ≤ r, s < n` is a signature; a wrong length, a
/// zero `r` or `s`, or one at or above the curve order is [`Error::BadSignature`] (§4.9).
pub fn signature(sig: &[u8]) -> Result<Signature> {
    Signature::from_slice(sig).map_err(|_| Error::BadSignature)
}

/// Whether a parsed signature verifies over `statement`; either `s` or its negation is accepted
/// (WebCrypto doesn't normalise).
pub fn verifies(q: &PublicKey, statement: &[u8], sig: &Signature) -> bool {
    // p256 accepts both `s` already; normalising first keeps that true whatever the crate does
    VerifyingKey::from(q).verify(statement, &sig.normalize_s()).is_ok()
}

/// Verify `r ‖ s`: a malformed signature and a well-formed one over another statement are both
/// [`Error::BadSignature`]. [`signature`] plus [`verifies`] tells the two apart, which is what the
/// api's `seal_verify` reports as an error against `false`.
pub fn verify(q: &PublicKey, statement: &[u8], sig: &[u8]) -> Result<()> {
    let sig = signature(sig)?;
    if verifies(q, statement, &sig) { Ok(()) } else { Err(Error::BadSignature) }
}

/// `r ‖ (n − s)`: the other valid form of a signature (for vectors and tests).
pub fn negate_s(sig: &[u8]) -> Result<[u8; 64]> {
    let s = Signature::from_slice(sig).map_err(|_| Error::BadSignature)?;
    let neg = Signature::from_scalars(s.r().to_bytes(), (-*s.s()).to_bytes()).map_err(|_| Error::BadSignature)?;
    let mut out = [0u8; 64];
    out.copy_from_slice(&neg.to_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn rfc5869_hkdf_sha256() {
        // test case 1 (salt and info)
        let okm = {
            let mut o = [0u8; 42];
            Hkdf::<Sha256>::new(Some(&hex("000102030405060708090a0b0c")), &[0x0b; 22])
                .expand(&hex("f0f1f2f3f4f5f6f7f8f9"), &mut o)
                .unwrap();
            o
        };
        assert_eq!(
            okm.to_vec(),
            hex("3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865")
        );
        // test case 3 (empty salt and info), first 32 bytes: our `hkdf_raw` with salt = empty
        assert_eq!(
            hkdf_raw(&[], &[0x0b; 22], &[]).to_vec(),
            hex("8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d")
        );
    }

    #[test]
    fn rfc4231_hmac_sha256() {
        assert_eq!(
            mac(&[0x0b; 20], b"Hi There").to_vec(),
            hex("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7")
        );
        assert_eq!(
            mac(b"Jefe", b"what do ya want for nothing?").to_vec(),
            hex("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843")
        );
        assert!(mac_verify(b"Jefe", b"what do ya want for nothing?", &mac(b"Jefe", b"what do ya want for nothing?")));
        assert!(!mac_verify(b"Jefe", b"what do ya want for nothing!", &mac(b"Jefe", b"what do ya want for nothing?")));
    }

    #[test]
    fn gcm_spec_test_case_16_aes256_with_ad() {
        // The GCM specification's test case 16 (AES-256, 60-byte plaintext, 20-byte AD), as in
        // NIST's GCM validation material.
        let key = key32(&hex("feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308"), "k").unwrap();
        let iv = nonce12(&hex("cafebabefacedbaddecaf888")).unwrap();
        let p = hex(
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
        );
        let a = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let want = hex(
            "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662\
             76fc6ece0f4e1768cddf8853bb2d551b",
        );
        assert_eq!(aes_seal(&key, &iv, &a, &p), want);
        assert_eq!(aes_open(&key, &iv, &a, &want).unwrap(), p);
        assert_eq!(aes_open(&key, &iv, &a[1..], &want).unwrap_err(), Error::OpenFailed);
    }

    #[test]
    fn rfc6979_a25_p256_sha256() {
        let x = secret_from_scalar(&hex("c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721")).unwrap();
        let p = point(&x.public_key());
        assert_eq!(p[1..33].to_vec(), hex("60fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6"));
        assert_eq!(p[33..].to_vec(), hex("7903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299"));
        let sample = sign(&x, b"sample");
        assert_eq!(
            sample.to_vec(),
            hex("efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716
                 f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8")
        );
        assert_eq!(
            sign(&x, b"test").to_vec(),
            hex("f1abb023518351cd71d881567b1ea663ed3efcf6c5132b354f28d3b0b7d38367
                 019f4113742a2b14bd25926b49c649155f267e60d3814b4c0cc84250e46f0083")
        );
        let q = x.public_key();
        verify(&q, b"sample", &sample).unwrap();
        let neg = negate_s(&sample).unwrap();
        assert_ne!(neg, sample);
        verify(&q, b"sample", &neg).unwrap();
        assert_eq!(verify(&q, b"samplf", &sample).unwrap_err(), Error::BadSignature);
    }

    #[test]
    fn nist_cavs_ecdh_p256_count0() {
        let d = secret_from_scalar(&hex("7d7dc5f71eb29ddaf80d6214632eeae03d9058af1fb6d22ed80badb62bc1a534")).unwrap();
        let q = public_from_point(&hex("04700c48f77f56584c5cc632ca65640db91b6bacce3a4df6b42ce7cc838833d287\
               db71e509e3fd9b060ddb20ba5c51dcc5948d46fbf640dfe0441782cab85fa4ac"))
        .unwrap();
        let mine = point(&d.public_key());
        assert_eq!(mine[1..33].to_vec(), hex("ead218590119e8876b29146ff89ca61770c4edbbf97d38ce385ed281d8a6b230"));
        assert_eq!(mine[33..].to_vec(), hex("28af61281fd35e2fa7002523acc85a429cb06ee6648325389f59edfce1405141"));
        assert_eq!(ecdh_x(&d, &q).to_vec(), hex("46fc62106420ff012e54a434fbdd2d25ccc5852060561e68040dd7778997bd7b"));
    }

    #[test]
    fn scalar_rule() {
        assert_eq!(secret_from_scalar(&[0; 32]).unwrap_err(), Error::Redraw);
        assert_eq!(secret_from_scalar(&[0xff; 32]).unwrap_err(), Error::Redraw);
        // n itself is refused, n − 1 accepted
        let n = hex("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551");
        assert_eq!(secret_from_scalar(&n).unwrap_err(), Error::Redraw);
        let mut n1 = n.clone();
        n1[31] -= 1;
        assert!(secret_from_scalar(&n1).is_ok());
        assert_eq!(secret_from_scalar(&[1; 31]).unwrap_err().code(), "bad_length");
    }

    #[test]
    fn signature_and_point_refusals() {
        let d = secret_from_scalar(&[3; 32]).unwrap();
        let q = d.public_key();
        let sig = sign(&d, b"x");
        verify(&q, b"x", &sig).unwrap();
        // a wrong length is malformed, never a verification answer
        for bad in [&sig[..63], &sig[..32], &[&sig[..], &[0]].concat()[..]] {
            assert_eq!(verify(&q, b"x", bad).unwrap_err(), Error::BadSignature);
        }
        // r or s zero, and r or s at the curve order
        let n = hex("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551");
        for bad in [
            [&[0u8; 32][..], &sig[32..]].concat(),   // r = 0
            [&sig[..32], &[0u8; 32]].concat(),       // s = 0
            [&n[..], &sig[32..]].concat(),           // r = n
            [&sig[..32], &n[..]].concat(),           // s = n
            [&[0xff; 32][..], &[0xff; 32]].concat(), // r = s = 2^256 - 1
        ] {
            assert_eq!(signature(&bad).unwrap_err(), Error::BadSignature);
            assert_eq!(verify(&q, b"x", &bad).unwrap_err(), Error::BadSignature);
        }
        // parsing and verifying are separate: a parsed signature over another statement is false
        let parsed = signature(&sig).unwrap();
        assert!(verifies(&q, b"x", &parsed));
        assert!(!verifies(&q, b"y", &parsed));
        assert!(signature(&[0u8; 64]).is_err());

        // an uncompressed point on the curve is a point; a compressed, hybrid, identity or
        // off-curve one is not
        let point = point(&q);
        assert!(public_from_point(&point).is_ok());
        let mut compressed = vec![0x02];
        compressed.extend_from_slice(&point[1..33]);
        assert_eq!(public_from_point(&compressed).unwrap_err(), Error::BadPoint);
        let mut hybrid = point.to_vec();
        hybrid[0] = 0x06;
        assert_eq!(public_from_point(&hybrid).unwrap_err(), Error::BadPoint);
        assert_eq!(public_from_point(&[0x00]).unwrap_err(), Error::BadPoint);
        assert_eq!(public_from_point(&[&[0x04][..], &[0u8; 64]].concat()).unwrap_err(), Error::BadPoint);
        // an off-curve point in the one canonical 91-byte SPKI: the encoding has a kid (a hash of
        // bytes is not an acceptance of a key), and every use takes a `PublicKey` from
        // `public_from_spki`, which refuses the point — ECIES, a wrap, a signature check alike
        let off_curve_spki = [&crate::keys::code::SPKI_PREFIX[..], &[0u8; 64]].concat();
        assert_eq!(crate::keys::code::kid_public(&off_curve_spki).unwrap(), "FhPubfxu6YoU7IG0Hq45pQ");
        assert_eq!(public_from_spki(&off_curve_spki).unwrap_err(), Error::BadPoint);
        // and a wrap shorter than E || nonce || tag is a length error, not a point one
        let f = WrapFor { what: "w", to: "key:x", context: b"" };
        assert_eq!(ecies_unwrap(&d, &[0u8; 91], f).unwrap_err().code(), "bad_length");
        // exactly the shortest wrap, with an all-zero E: a length that fits, a point that does not
        assert_eq!(ecies_unwrap(&d, &[0u8; 91 + 1], f).unwrap_err().code(), "bad_length");
        assert_eq!(ecies_unwrap(&d, &[0u8; 93], f).unwrap_err(), Error::BadPoint);
        // an uncompressed off-curve E is refused as well
        let mut off = ecies_wrap(&secret_from_scalar(&[4; 32]).unwrap(), &q, &[1; 12], &[9; 32], f).unwrap();
        off[64] ^= 1;
        assert_eq!(ecies_unwrap(&d, &off, f).unwrap_err(), Error::BadPoint);
        // a compressed ephemeral point: 0x02 or 0x03 as the first byte of E is not the uncompressed
        // encoding a wrap carries (§4.9), whatever the other 64 bytes are
        for prefix in [0x02u8, 0x03] {
            let mut compressed = ecies_wrap(&secret_from_scalar(&[4; 32]).unwrap(), &q, &[1; 12], &[9; 32], f).unwrap();
            compressed[0] = prefix;
            assert_eq!(ecies_unwrap(&d, &compressed, f).unwrap_err(), Error::BadPoint);
        }
        // and a wrap under another key does not open
        let w = ecies_wrap(&secret_from_scalar(&[4; 32]).unwrap(), &q, &[1; 12], &[9; 32], f).unwrap();
        assert_eq!(ecies_unwrap(&d, &w, WrapFor { to: "key:y", ..f }).unwrap_err(), Error::OpenFailed);
    }

    #[test]
    fn lengths_and_round_trips() {
        let s = [5u8; 32];
        assert_eq!(kid_secret(&s).len(), 22);
        let f = WrapFor { what: "w", to: "key:x", context: b"" };
        let w = wrap(&s, &[1; 12], &[9; 32], f).unwrap();
        assert_eq!(b64(&w).len(), 80);
        assert_eq!(unwrap(&s, &w, f).unwrap(), [9; 32]);
        assert_eq!(unwrap(&s, &w, WrapFor { to: "key:y", ..f }).unwrap_err(), Error::OpenFailed);

        let d = secret_from_scalar(&[3; 32]).unwrap();
        let e = secret_from_scalar(&[4; 32]).unwrap();
        let spki_d = spki(&d.public_key());
        assert_eq!(spki_d.len(), 91);
        assert_eq!(public_from_spki(&spki_d).unwrap(), d.public_key());
        assert_eq!(secret_from_pkcs8(&pkcs8(&d)).unwrap().to_bytes(), d.to_bytes());
        let w = ecies_wrap(&e, &d.public_key(), &[2; 12], &[7; 32], f).unwrap();
        assert_eq!(b64(&w).len(), 167);
        assert_eq!(ecies_unwrap(&d, &w, f).unwrap(), [7; 32]);
        let share = ecies_wrap(&e, &d.public_key(), &[2; 12], &[7; 33], f).unwrap();
        assert_eq!(b64(&share).len(), 168);
        // an E off the curve is refused before anything is tried
        let mut bad = w.clone();
        bad[64] ^= 1;
        assert_eq!(ecies_unwrap(&d, &bad, f).unwrap_err(), Error::BadPoint);
        assert_eq!(b64(&mac(&s, b"x")).len(), 43);
        assert_eq!(b64(&sign(&d, b"x")).len(), 86);
        assert_eq!(Label::parse("chorus/v1/ecies").unwrap_err().code(), "unknown_label");
        // every label of §4.9's table exists, and the comparison code's key is one of them
        assert_eq!(Label::parse("chorus/v1/approve").unwrap(), Label::Approve);
        assert_eq!(hkdf(&[0u8; 10], Label::Approve).len(), 32);
    }
}
