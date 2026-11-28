//! Sealing and opening (feature `seal`): `k` and `w` envelopes (ENCRYPTION.md §3.1 to §3.5) and
//! file blobs (§3.6), over the layouts of the sibling modules and the primitives of
//! `keys::crypto`.

use super::enc::b64;
use super::envelope::{Envelope, KEY_WRAP_LEN, KID_LEN, NONCE_LEN, Sealer};
use super::error::{Error, Result};
use super::file::{self, CHUNK_AD};
use super::pad::{pad, unpad};
use crate::keys::crypto::{
    KEY_LEN, Label, WrapFor, aes_open, aes_seal, hkdf, kid_secret, kid_secret_bytes, unwrap, wrap,
};

/// `what` of a `w` envelope's wraps (§4.9).
pub const ENV_WHAT: &str = "env";

/// `to` of a wrap under a key: `key:<kid>`.
pub fn key_to(s: &[u8]) -> String {
    format!("key:{}", kid_secret(s))
}

/// Seal `plain` (a value's canonical JSON text) under `s`: a `k` envelope.
pub fn seal_k(s: &[u8; KEY_LEN], nonce: &[u8; NONCE_LEN], ad: &[u8], plain: &[u8]) -> Result<Envelope> {
    let padded = pad(plain)?;
    Ok(Envelope {
        nonce: *nonce,
        ct: aes_seal(&hkdf(s, Label::Seal), nonce, ad, &padded),
        sealer: Sealer::Key(kid_secret_bytes(s)),
    })
}

/// One audience of a `w` envelope: its key and the nonce of its wrap.
#[derive(Debug, Clone, Copy)]
pub struct Audience<'a> {
    pub key: &'a [u8; KEY_LEN],
    pub wrap_nonce: &'a [u8; NONCE_LEN],
}

/// Seal `plain` for several audiences: a content key `d` (from the caller's CSPRNG) seals the
/// value, and is wrapped under each audience key with `what = env`, `to = key:<kid>` and the
/// envelope's associated data as `context` (§3.5); the list is sorted by kid text.
pub fn seal_w(
    d: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    audiences: &[Audience<'_>],
    ad: &[u8],
    plain: &[u8],
) -> Result<Envelope> {
    if audiences.is_empty() {
        return Err(Error::BadInput("a w envelope needs at least one audience".into()));
    }
    // §4.9: the list is written sorted by kid text, and the nonces passed in are assigned to the
    // entries in that sorted order. Sort the keys first, then pair them with the supplied nonce
    // sequence, so the assignment does not depend on the order the caller listed the keys in.
    let mut entries: Vec<(&[u8; KEY_LEN], [u8; KID_LEN])> =
        audiences.iter().map(|a| (a.key, kid_secret_bytes(a.key))).collect();
    entries.sort_by_cached_key(|(_, kid)| b64(kid));
    if entries.windows(2).any(|pair| pair[0].1 == pair[1].1) {
        return Err(Error::BadInput("an audience key listed twice".into()));
    }
    let nonces: Vec<&[u8; NONCE_LEN]> = audiences.iter().map(|a| a.wrap_nonce).collect();
    let mut wraps = Vec::with_capacity(entries.len());
    for (index, (key, kid)) in entries.into_iter().enumerate() {
        let to = key_to(key);
        let w = wrap(key, nonces[index], d, WrapFor { what: ENV_WHAT, to: &to, context: ad })?;
        let mut arr = [0u8; KEY_WRAP_LEN];
        arr.copy_from_slice(&w);
        wraps.push((kid, arr));
    }
    let padded = pad(plain)?;
    let ct = aes_seal(&hkdf(d, Label::Seal), nonce, ad, &padded);
    Ok(Envelope { nonce: *nonce, ct, sealer: Sealer::Wraps(wraps) })
}

/// Open an envelope with the keys a reader holds (`held` maps a 16-byte kid to its key). For a
/// `w` envelope every wrap under a key the reader holds is tried in list order and the first one
/// that opens (and yields a 32-byte content key) decides; a wrap that fails to open is skipped
/// (§3.5). `NoKey` when none of the named keys is held, `OpenFailed` when one is and none opened.
pub fn open(env: &Envelope, held: impl Fn(&[u8; KID_LEN]) -> Option<[u8; KEY_LEN]>, ad: &[u8]) -> Result<Vec<u8>> {
    let content = match &env.sealer {
        Sealer::Key(kid) => held(kid).ok_or(Error::NoKey)?,
        Sealer::Wraps(wraps) => {
            let mut held_one = false;
            let mut opened = None;
            for (kid, w) in wraps {
                let Some(key) = held(kid) else { continue };
                held_one = true;
                let to = key_to(&key);
                let Ok(d) = unwrap(&key, w, WrapFor { what: ENV_WHAT, to: &to, context: ad }) else {
                    continue; // a corrupt or wrong-AD wrap is skipped, never fatal by itself
                };
                let Ok(content) = <[u8; KEY_LEN]>::try_from(d.as_slice()) else { continue };
                opened = Some(content);
                break;
            }
            match opened {
                Some(content) => content,
                None if held_one => return Err(Error::OpenFailed),
                None => return Err(Error::NoKey),
            }
        }
    };
    let padded = aes_open(&hkdf(&content, Label::Seal), &env.nonce, ad, &env.ct)?;
    Ok(unpad(&padded)?.to_vec())
}

/// A `held` lookup over a list of keys. The key ids are derived once, when the lookup is made: a
/// record naming many keys the device does not hold costs one derivation per held key, not one per
/// named key times one per held key (laneB E1 Astra A6). The index is ordered: core holds no
/// automatically seeded hash state (laneB E1 fix-r3 R9).
pub fn held_in(keys: &[[u8; KEY_LEN]]) -> impl Fn(&[u8; KID_LEN]) -> Option<[u8; KEY_LEN]> + '_ {
    let index: std::collections::BTreeMap<[u8; KID_LEN], [u8; KEY_LEN]> =
        keys.iter().map(|k| (kid_secret_bytes(k), *k)).collect();
    move |kid| index.get(kid).copied()
}

/// The blob or thumbnail key of a file key `F`.
pub fn file_key(f: &[u8; KEY_LEN], thumb: bool) -> [u8; KEY_LEN] {
    hkdf(f, if thumb { Label::Thumb } else { Label::File })
}

/// Seal a plain file under `F` (blob or thumbnail key) with the caller's 7-byte prefix. A file
/// whose padded length is over [`file::MAX_PADDED`] is `bad_size`.
pub fn file_seal(f: &[u8; KEY_LEN], thumb: bool, prefix: &[u8; file::PREFIX_LEN], plain: &[u8]) -> Result<Vec<u8>> {
    let key = file_key(f, thumb);
    // the plan comes first: it is what refuses an oversized file (`bad_size`), and padding first
    // would allocate the input's padded size (>4 GiB) before the refusal (§3.6)
    let plan = file::plan(plain.len() as u64, prefix)?;
    let padded = pad(plain)?;
    let blob_len = usize::try_from(plan.blob_len).map_err(|_| Error::TooLong("the file"))?;
    let mut blob: Vec<u8> = Vec::new();
    blob.try_reserve_exact(blob_len).map_err(|_| Error::TooLong("the file"))?;
    blob.extend_from_slice(&file::header(prefix));
    for c in &plan.chunks {
        let (start, end) = range(&c.plain)?;
        blob.extend_from_slice(&aes_seal(&key, &c.nonce, CHUNK_AD, &padded[start..end]));
    }
    Ok(blob)
}

/// Open a blob: every chunk must open with its counter and last flag, so a blob cut short,
/// reordered or with a moved last flag fails ([`Error::OpenFailed`]).
pub fn file_open(f: &[u8; KEY_LEN], thumb: bool, blob: &[u8]) -> Result<Vec<u8>> {
    let key = file_key(f, thumb);
    let (_, chunks) = file::parse(blob)?;
    let total = chunks.last().map_or(0, |c| c.plain.end);
    let total = usize::try_from(total).map_err(|_| Error::BadSize("file"))?;
    let mut padded: Vec<u8> = Vec::new();
    padded.try_reserve_exact(total).map_err(|_| Error::TooLong("the file"))?;
    for c in &chunks {
        let (start, end) = range(&c.blob)?;
        padded.extend(aes_open(&key, &c.nonce, CHUNK_AD, &blob[start..end])?);
    }
    Ok(unpad(&padded)?.to_vec())
}

/// A chunk range as `usize`, refused rather than truncated on a 32-bit target.
fn range(r: &std::ops::Range<u64>) -> Result<(usize, usize)> {
    let start = usize::try_from(r.start).map_err(|_| Error::BadSize("file"))?;
    let end = usize::try_from(r.end).map_err(|_| Error::BadSize("file"))?;
    if start > end {
        return Err(Error::BadSize("file"));
    }
    Ok((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seal::pad::is_padded_len;

    const S: [u8; 32] = [1; 32];
    const T: [u8; 32] = [2; 32];

    #[test]
    fn k_envelope() {
        let env = seal_k(&S, &[3; 12], b"ad", br#""hi""#).unwrap();
        assert!(is_padded_len(env.ct.len() as u64 - 16));
        let back = Envelope::from_json(&env.to_json()).unwrap();
        assert_eq!(open(&back, held_in(&[T, S]), b"ad").unwrap(), br#""hi""#);
        assert_eq!(open(&back, held_in(&[T]), b"ad").unwrap_err(), Error::NoKey);
        assert_eq!(open(&back, held_in(&[S]), b"ae").unwrap_err(), Error::OpenFailed);
        let mut bad = back.clone();
        bad.ct[0] ^= 1;
        assert_eq!(open(&bad, held_in(&[S]), b"ad").unwrap_err(), Error::OpenFailed);
        // a wrong key that claims the right id
        assert_eq!(open(&back, |_| Some(T), b"ad").unwrap_err(), Error::OpenFailed);
    }

    #[test]
    fn w_envelope() {
        let aud = [Audience { key: &S, wrap_nonce: &[4; 12] }, Audience { key: &T, wrap_nonce: &[5; 12] }];
        let env = seal_w(&[9; 32], &[3; 12], &aud, b"ad", b"[]").unwrap();
        let back = Envelope::from_json(&env.to_json()).unwrap();
        assert_eq!(open(&back, held_in(&[T]), b"ad").unwrap(), b"[]");
        assert_eq!(open(&back, held_in(&[S]), b"ad").unwrap(), b"[]");
        assert_eq!(open(&back, held_in(&[[7; 32]]), b"ad").unwrap_err(), Error::NoKey);
        // the wrap is bound to the envelope's AD
        assert_eq!(open(&back, held_in(&[S]), b"ae").unwrap_err(), Error::OpenFailed);
        // holding both keys: a corrupt first-listed wrap is skipped, the second one opens
        let mut corrupt = back.clone();
        let Sealer::Wraps(ws) = &mut corrupt.sealer else { panic!("a w envelope") };
        ws[0].1[20] ^= 1;
        assert_eq!(open(&corrupt, held_in(&[S, T]), b"ad").unwrap(), b"[]");
        // ... and when no held wrap opens it is open_failed, not no_key
        let Sealer::Wraps(ws) = &mut corrupt.sealer else { panic!("a w envelope") };
        ws[1].1[20] ^= 1;
        assert_eq!(open(&corrupt, held_in(&[S, T]), b"ad").unwrap_err(), Error::OpenFailed);
        assert_eq!(open(&corrupt, held_in(&[[7; 32]]), b"ad").unwrap_err(), Error::NoKey);
        let dup = [aud[0], aud[0]];
        assert!(seal_w(&[9; 32], &[3; 12], &dup, b"ad", b"1").is_err());
    }

    #[test]
    fn multi_audience_nonces_are_assigned_in_sorted_key_order() {
        // §4.9: "Randomness passed in for the wraps (nonces) is assigned to the entries in that
        // sorted order." Four keys are supplied in descending kid order with four distinct nonces;
        // the sorted entries take the nonce sequence as supplied, so entry i gets nonce i whatever
        // key it belongs to.
        let u = [6u8; 32];
        let v = [8u8; 32];
        let mut keys = [&S, &T, &u, &v];
        keys.sort_by_key(|k| b64(&kid_secret_bytes(*k)));
        let descending: Vec<&[u8; 32]> = keys.iter().rev().copied().collect();
        let nonces: Vec<[u8; 12]> = (1..=4u8).map(|n| [n; 12]).collect();
        let aud: Vec<Audience<'_>> =
            descending.iter().zip(&nonces).map(|(key, wrap_nonce)| Audience { key, wrap_nonce }).collect();
        let env = seal_w(&[9; 32], &[3; 12], &aud, b"ad", b"[]").unwrap();
        let Sealer::Wraps(ws) = &env.sealer else { panic!("a w envelope") };
        let got: Vec<(String, [u8; 12])> =
            ws.iter().map(|(kid, w)| (b64(kid), <[u8; 12]>::try_from(&w[..12]).unwrap())).collect();
        let expected: Vec<(String, [u8; 12])> =
            keys.iter().zip(&nonces).map(|(k, n)| (b64(&kid_secret_bytes(*k)), *n)).collect();
        assert_eq!(got, expected);
    }

    #[test]
    fn unknown_wrap_ids_do_not_rederive_every_held_key() {
        // A record may name many wrap ids the device does not hold; each miss used to derive every
        // held key's id again (W × H HKDFs before the expected `no_key`). The index derives each
        // held key's id once, so W lookups cost H derivations in all (Astra A6).
        let held: Vec<[u8; 32]> = (1..=8u8).map(|i| [i; 32]).collect();
        crate::keys::crypto::tests_counter::reset();
        let lookup = held_in(&held);
        let after_build = crate::keys::crypto::tests_counter::get();
        assert_eq!(after_build, held.len(), "one HKDF per held key, once");
        for i in 0..64u8 {
            let missing = [i ^ 0x55; 16];
            assert!(lookup(&missing).is_none());
        }
        assert_eq!(
            crate::keys::crypto::tests_counter::get(),
            after_build,
            "64 misses must not derive a kid: the index is built once"
        );
        assert_eq!(lookup(&kid_secret_bytes(&held[3])), Some(held[3]));
    }

    #[test]
    fn an_oversized_file_is_refused_from_its_length_alone() {
        // `file_seal` asks for the plan before it pads, so an input over the cap is refused from its
        // length (`bad_size`, §3.6) instead of being copied into a >4 GiB padded buffer first — and
        // a failed reservation is never reported as `too_long` for a file the format refuses anyway.
        // The ordering itself cannot be observed without a 4 GiB buffer, which this machine must not
        // allocate: what is pinned here is the length-only refusal both functions start from.
        let p = [7u8; 7];
        assert_eq!(file::plan(1 << 32, &p).unwrap_err(), Error::BadSize("file"));
        assert_eq!(file::plan(1 << 32, &p).unwrap_err().code(), "bad_size");
        // the largest file that fits still plans, and its padded length is the cap itself
        assert_eq!(file::plan((1 << 32) - 1, &p).unwrap().padded_len, file::MAX_PADDED);
    }

    #[test]
    fn files() {
        let p = [7u8; 7];
        for len in [0usize, 10, 65_535, 150_000] {
            let plain: Vec<u8> = (0..len).map(|i| (i % 253) as u8).collect();
            let blob = file_seal(&S, false, &p, &plain).unwrap();
            assert_eq!(blob.len() as u64, file::plan(len as u64, &p).unwrap().blob_len);
            assert_eq!(file_open(&S, false, &blob).unwrap(), plain);
            assert_eq!(file_open(&S, true, &blob).unwrap_err(), Error::OpenFailed);
        }
        let plain = vec![1u8; 150_000];
        let blob = file_seal(&S, false, &p, &plain).unwrap();
        let sealed = 65_552;
        // truncated at a chunk boundary: the new last chunk was sealed without the flag
        assert_eq!(file_open(&S, false, &blob[..11 + 2 * sealed]).unwrap_err(), Error::OpenFailed);
        // chunks 0 and 1 swapped
        let mut swapped = blob[..11].to_vec();
        swapped.extend_from_slice(&blob[11 + sealed..11 + 2 * sealed]);
        swapped.extend_from_slice(&blob[11..11 + sealed]);
        swapped.extend_from_slice(&blob[11 + 2 * sealed..]);
        assert_eq!(file_open(&S, false, &swapped).unwrap_err(), Error::OpenFailed);
        let mut header = blob.clone();
        header[3] = b'2';
        assert_eq!(file_open(&S, false, &header).unwrap_err(), Error::BadHeader);
    }
}
