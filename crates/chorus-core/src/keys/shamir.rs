//! Shamir's secret sharing of the 32-byte friends key `Kf` (ENCRYPTION.md §4.9, §5.8).
//!
//! GF(2⁸) with the polynomial 0x11b, byte by byte, x = 1…n. The randomness is passed in:
//! 32·(t − 1) bytes, coefficient k (1 ≤ k < t) of byte j at index j·(t − 1) + k − 1. A share is
//! `u8(x) ‖ y`, y the 32 evaluations at x. Lagrange at 0 to combine.

use crate::seal::error::{Error, Result};

pub const SECRET_LEN: usize = 32;
pub const SHARE_LEN: usize = 1 + SECRET_LEN;

fn mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        // branch-free on the operands' bits
        p ^= a & 0u8.wrapping_sub(b & 1);
        let hi = a >> 7;
        a = (a << 1) ^ (0x1b & 0u8.wrapping_sub(hi));
        b >>= 1;
    }
    p
}

/// a⁻¹ = a²⁵⁴ (a ≠ 0).
fn inv(a: u8) -> u8 {
    let mut r = 1u8;
    let mut base = a;
    let mut e = 254u8;
    while e > 0 {
        if e & 1 == 1 {
            r = mul(r, base);
        }
        base = mul(base, base);
        e >>= 1;
    }
    r
}

/// Split `secret` into `n` shares of which any `t` recover it. `rand` is 32·(t − 1) bytes.
pub fn split(secret: &[u8; SECRET_LEN], t: u8, n: u8, rand: &[u8]) -> Result<Vec<[u8; SHARE_LEN]>> {
    if t == 0 || t > n {
        return Err(Error::BadInput(format!("threshold {t} of {n}")));
    }
    let deg = usize::from(t) - 1;
    if rand.len() != SECRET_LEN * deg {
        return Err(Error::BadLength { what: "randomness", got: rand.len() });
    }
    Ok((1..=n)
        .map(|x| {
            let mut share = [0u8; SHARE_LEN];
            share[0] = x;
            for j in 0..SECRET_LEN {
                // Horner from the highest coefficient down to the secret
                let mut y = 0u8;
                for k in (1..=deg).rev() {
                    y = mul(y, x) ^ rand[j * deg + k - 1];
                }
                share[1 + j] = mul(y, x) ^ secret[j];
            }
            share
        })
        .collect())
}

fn check(shares: &[[u8; SHARE_LEN]]) -> Result<()> {
    if shares.is_empty() {
        return Err(Error::NotEnough);
    }
    for (i, s) in shares.iter().enumerate() {
        if s[0] == 0 || shares[..i].iter().any(|o| o[0] == s[0]) {
            return Err(Error::BadInput(format!("share x = {} is zero or repeated", s[0])));
        }
    }
    Ok(())
}

/// Lagrange interpolation at 0 over exactly the shares given (the caller picks the subset).
pub fn combine(shares: &[[u8; SHARE_LEN]]) -> Result<[u8; SECRET_LEN]> {
    check(shares)?;
    let mut out = [0u8; SECRET_LEN];
    for (i, si) in shares.iter().enumerate() {
        // basis at 0: Π_{j≠i} x_j / (x_j − x_i), subtraction being xor
        let mut num = 1u8;
        let mut den = 1u8;
        for (j, sj) in shares.iter().enumerate() {
            if i != j {
                num = mul(num, sj[0]);
                den = mul(den, sj[0] ^ si[0]);
            }
        }
        let l = mul(num, inv(den));
        for (o, &y) in out.iter_mut().zip(&si[1..]) {
            *o ^= mul(l, y);
        }
    }
    Ok(out)
}

/// What [`recover`] found: the secret, the x of the shares that gave it, and how many subsets
/// were tried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovered {
    pub secret: [u8; SECRET_LEN],
    pub used: Vec<u8>,
    pub tries: usize,
}

/// How many shares [`recover`] looks at at once: ten holders. With ten shares the search is at
/// most the 252 subsets of ten taken five at a time, whatever the threshold.
pub const MAX_HOLDERS: usize = 10;

/// With more releases than the threshold and one possibly bad, try every subset of `t` shares
/// in lexicographic order of their positions in `shares` until `is_right` accepts a candidate
/// (for example: it opens the recovery private half).
///
/// At most [`MAX_HOLDERS`] shares are considered (more is [`Error::BadInput`] before any
/// interpolation) and the threshold is between 1 and that count, so the search is bounded and
/// `tries` cannot overflow.
pub fn recover(
    shares: &[[u8; SHARE_LEN]],
    t: u8,
    mut is_right: impl FnMut(&[u8; SECRET_LEN]) -> bool,
) -> Result<Recovered> {
    if shares.len() > MAX_HOLDERS {
        return Err(Error::BadInput(format!("recover looks at at most {MAX_HOLDERS} shares, got {}", shares.len())));
    }
    let t = usize::from(t);
    if t == 0 {
        return Err(Error::BadInput("threshold 0".into()));
    }
    check(shares)?;
    if shares.len() < t {
        return Err(Error::NotEnough);
    }
    let mut idx: Vec<usize> = (0..t).collect();
    let mut tries = 0;
    loop {
        let subset: Vec<[u8; SHARE_LEN]> = idx.iter().map(|&i| shares[i]).collect();
        tries += 1;
        let secret = combine(&subset)?;
        if is_right(&secret) {
            return Ok(Recovered { secret, used: subset.iter().map(|s| s[0]).collect(), tries });
        }
        // next combination
        let n = shares.len();
        let Some(i) = (0..t).rev().find(|&i| idx[i] != i + n - t) else {
            return Err(Error::NoSubset);
        };
        idx[i] += 1;
        for k in i + 1..t {
            idx[k] = idx[k - 1] + 1;
        }
    }
}

/// A share from its 33 bytes.
pub fn share_from(bytes: &[u8]) -> Result<[u8; SHARE_LEN]> {
    <[u8; SHARE_LEN]>::try_from(bytes).map_err(|_| Error::BadLength { what: "share", got: bytes.len() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field() {
        // FIPS 197 §4.2: {57} • {83} = {c1}, {57} • {13} = {fe}
        assert_eq!(mul(0x57, 0x83), 0xc1);
        assert_eq!(mul(0x57, 0x13), 0xfe);
        for a in 1..=255u8 {
            assert_eq!(mul(a, inv(a)), 1, "{a}");
        }
    }

    fn secret() -> [u8; 32] {
        core::array::from_fn(|i| (i * 7 + 3) as u8)
    }

    #[test]
    fn every_subset_of_the_threshold() {
        for (t, n) in [(2u8, 3u8), (3, 5), (1, 2), (5, 5)] {
            let rand: Vec<u8> = (0..32 * (usize::from(t) - 1)).map(|i| (i * 31 + 5) as u8).collect();
            let shares = split(&secret(), t, n, &rand).unwrap();
            assert_eq!(shares.len(), usize::from(n));
            for mask in 0u32..(1 << n) {
                let subset: Vec<_> = (0..n).filter(|i| mask & (1 << i) != 0).map(|i| shares[usize::from(i)]).collect();
                if subset.is_empty() {
                    continue;
                }
                let got = combine(&subset).unwrap();
                assert_eq!(got == secret(), subset.len() >= usize::from(t), "t={t} subset {mask:b}");
            }
        }
        // t = 1: every share's y is the secret
        assert_eq!(split(&secret(), 1, 2, &[]).unwrap()[1][1..], secret());
    }

    #[test]
    fn search_skips_a_bad_share() {
        let rand: Vec<u8> = (0..32).map(|i| (i * 13 + 1) as u8).collect();
        let mut shares = split(&secret(), 2, 3, &rand).unwrap();
        shares[0][5] ^= 1;
        let want = secret();
        let r = recover(&shares, 2, |c| *c == want).unwrap();
        assert_eq!((r.used, r.tries), (vec![2, 3], 3));
        assert_eq!(recover(&shares[..1], 2, |_| true).unwrap_err(), Error::NotEnough);
        assert_eq!(recover(&shares, 2, |_| false).unwrap_err(), Error::NoSubset);
    }

    #[test]
    fn recover_looks_at_at_most_ten_holders() {
        // 64 distinct, well-formed shares: more than ten is refused before any interpolation, so
        // this returns at once instead of searching C(64, t) subsets
        let shares: Vec<[u8; SHARE_LEN]> = (1..=64u8)
            .map(|x| {
                let mut s = [9u8; SHARE_LEN];
                s[0] = x;
                s
            })
            .collect();
        assert_eq!(recover(&shares, 4, |_| false).unwrap_err().code(), "bad_input");
        assert_eq!(recover(&shares[..11], 4, |_| false).unwrap_err().code(), "bad_input");
        // ten is allowed, and a search over ten shares is at most C(10, 5) = 252 subsets
        let mut calls = 0;
        assert_eq!(
            recover(&shares[..10], 5, |_| {
                calls += 1;
                false
            })
            .unwrap_err(),
            Error::NoSubset
        );
        assert!(calls <= 252, "{calls} subsets tried");
        assert!(calls > 0);
    }

    #[test]
    fn refusals() {
        assert!(split(&secret(), 3, 2, &[0; 64]).is_err());
        assert!(split(&secret(), 2, 3, &[0; 31]).is_err());
        // a threshold of 0 is no threshold
        assert_eq!(split(&secret(), 0, 2, &[]).unwrap_err().code(), "bad_input");
        let s = split(&secret(), 2, 3, &[0; 32]).unwrap();
        assert_eq!(recover(&s, 0, |_| true).unwrap_err().code(), "bad_input");
        assert!(combine(&[s[0], s[0]]).is_err());
        assert!(combine(&[]).is_err());
        // a share with x = 0 is well formed in length and impossible as a point
        let mut zero = s[0];
        zero[0] = 0;
        assert_eq!(combine(&[zero, s[1]]).unwrap_err().code(), "bad_input");
        assert_eq!(recover(&[zero, s[1]], 2, |_| true).unwrap_err().code(), "bad_input");
    }
}
