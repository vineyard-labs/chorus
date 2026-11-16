//! Padmé padding (ENCRYPTION.md §3.4).
//!
//! A plaintext of `len` bytes becomes the bytes, `0x80`, then `0x00` up to
//! `padme(max(32, len + 1))`. Files are padded the same way before they are cut into chunks
//! (§3.6).

use super::error::{Error, Result};

/// The smallest padded size (an empty value still takes 32 bytes).
pub const MIN_PADDED: u64 = 32;

/// Padmé of `l`: `E = ⌊log₂ L⌋`, `S = ⌊log₂ E⌋ + 1`, `z = E − S`, round `l` up to a multiple of
/// `2ᶻ`. Defined here as `l` itself for `l < 2`, where `log₂ E` is undefined; padding never
/// asks for those (its input is at least 32).
pub fn padme(l: u64) -> u64 {
    if l < 2 {
        return l;
    }
    let e = 63 - u64::from(l.leading_zeros()); // ⌊log₂ l⌋ ≥ 1
    let s = 63 - u64::from(e.leading_zeros()) + 1; // ⌊log₂ e⌋ + 1
    let z = e - s; // e ≥ s for every e ≥ 1
    let mask = (1u64 << z) - 1;
    (l + mask) & !mask
}

/// The padded length of a plaintext of `len` bytes.
pub fn padded_len(len: u64) -> u64 {
    padme(MIN_PADDED.max(len + 1))
}

/// Whether `n` is a length padding can produce: the server's check on `ciphertext − 16`
/// (`must_seal`, §3.4), so a client that forgot to pad is caught.
pub fn is_padded_len(n: u64) -> bool {
    n >= MIN_PADDED && padme(n) == n
}

/// `plain ‖ 0x80 ‖ 0x00…` to [`padded_len`].
pub fn pad(plain: &[u8]) -> Vec<u8> {
    let total = padded_len(plain.len() as u64) as usize;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(plain);
    out.push(0x80);
    out.resize(total, 0);
    out
}

/// Strip trailing `0x00` bytes, then one `0x80`. The result must be exactly what [`pad`] would
/// have produced for that plaintext (a padded length, and the smallest one that fits), so an
/// unterminated, non-Padmé or over-padded blob is [`Error::BadPadding`].
pub fn unpad(padded: &[u8]) -> Result<&[u8]> {
    let end = padded.iter().rposition(|&b| b != 0).ok_or(Error::BadPadding)?;
    if padded[end] != 0x80 {
        return Err(Error::BadPadding);
    }
    if padded.len() as u64 != padded_len(end as u64) {
        return Err(Error::BadPadding);
    }
    Ok(&padded[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_examples() {
        for (len, padded) in [(9, 32), (33, 36), (100, 104), (1000, 1024), (5000, 5120), (0, 32), (31, 32), (32, 36)] {
            assert_eq!(padded_len(len), padded, "{len}");
            assert!(is_padded_len(padded));
        }
    }

    #[test]
    fn at_most_twelve_percent_and_fixed_points() {
        for l in 32..200_000u64 {
            let p = padme(l);
            assert!(p >= l && (p - l) * 100 <= l * 12, "{l} → {p}");
            assert_eq!(padme(p), p, "padme({p}) is a fixed point");
        }
        assert!(!is_padded_len(31) && !is_padded_len(33) && !is_padded_len(0));
        assert!(is_padded_len(65_536) && !is_padded_len(65_537));
    }

    #[test]
    fn pad_round_trip() {
        for n in [0usize, 1, 30, 31, 32, 100, 5000] {
            let plain: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();
            let p = pad(&plain);
            assert_eq!(p.len() as u64, padded_len(n as u64));
            assert_eq!(unpad(&p).unwrap(), &plain[..]);
        }
        // a plaintext that itself ends in 0x00 bytes keeps them
        assert_eq!(unpad(&pad(b"a\0\0")).unwrap(), b"a\0\0");
        for bad in [&b""[..], b"\0\0", b"abc", b"a\x80\x01", b"a\x81\0"] {
            assert_eq!(unpad(bad).unwrap_err(), Error::BadPadding);
        }
        // the total must be exactly pad's output for the bytes before the marker
        let over = |n: usize| -> Vec<u8> { [&[b'a', 0x80][..], &vec![0u8; n]].concat() };
        assert_eq!(unpad(&[0x80]).unwrap_err(), Error::BadPadding); // 1 byte, shorter than 32
        assert_eq!(unpad(&over(31)).unwrap_err(), Error::BadPadding); // 33: not a padded size
        assert_eq!(unpad(&over(34)).unwrap_err(), Error::BadPadding); // 36: over-padded for 1 byte
        assert_eq!(unpad(&over(30)).unwrap(), b"a"); // 32: exactly pad(b"a")
    }
}
