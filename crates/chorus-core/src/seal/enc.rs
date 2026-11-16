//! The encodings of ENCRYPTION.md §4.9: fixed-width big-endian integers, `lp`, `lp32`, `ls`,
//! base64url without padding and Crockford base32.
//!
//! Statements and associated data are built with [`Buf`], whose length-prefixed writers refuse
//! anything that doesn't fit their prefix instead of truncating.

use super::error::{Error, Result};

/// A byte string under construction. Every `lp`/`ls` write checks its bound.
#[derive(Debug, Default, Clone)]
pub struct Buf(pub Vec<u8>);

impl Buf {
    pub fn new() -> Self {
        Buf(Vec::new())
    }

    /// A buffer that starts with a domain label and its `0x00` terminator
    /// (`"chorus-seal/1" 0x00`, `"chorus-mac/1" 0x00`, …).
    pub fn labelled(label: &str) -> Self {
        let mut b = Vec::with_capacity(label.len() + 64);
        b.extend_from_slice(label.as_bytes());
        b.push(0);
        Buf(b)
    }

    pub fn raw(&mut self, x: &[u8]) -> &mut Self {
        self.0.extend_from_slice(x);
        self
    }
    pub fn u8(&mut self, x: u8) -> &mut Self {
        self.0.push(x);
        self
    }
    pub fn u16(&mut self, x: u16) -> &mut Self {
        self.raw(&x.to_be_bytes())
    }
    pub fn u32(&mut self, x: u32) -> &mut Self {
        self.raw(&x.to_be_bytes())
    }
    pub fn u64(&mut self, x: u64) -> &mut Self {
        self.raw(&x.to_be_bytes())
    }

    /// `lp(x) = u16be(len) ‖ x`; an error over 65 535 bytes.
    pub fn lp(&mut self, x: impl AsRef<[u8]>) -> Result<&mut Self> {
        let x = x.as_ref();
        let n = u16::try_from(x.len()).map_err(|_| Error::TooLong("an lp value"))?;
        Ok(self.u16(n).raw(x))
    }

    /// `lp32(x) = u32be(len) ‖ x`; an error over 4 GiB.
    pub fn lp32(&mut self, x: impl AsRef<[u8]>) -> Result<&mut Self> {
        let x = x.as_ref();
        let n = u32::try_from(x.len()).map_err(|_| Error::TooLong("an lp32 value"))?;
        Ok(self.u32(n).raw(x))
    }

    /// `ls(xs) = u16be(count) ‖ lp(x₁) ‖ …` in the order given (sort first where the document
    /// says "sorted"; [`sorted`] does that bytewise). Every element's length is checked before the
    /// count is written, so a refusal leaves the buffer untouched.
    pub fn ls<S: AsRef<str>>(&mut self, xs: &[S]) -> Result<&mut Self> {
        let n = u16::try_from(xs.len()).map_err(|_| Error::TooLong("an ls list"))?;
        for x in xs {
            u16::try_from(x.as_ref().len()).map_err(|_| Error::TooLong("an lp value"))?;
        }
        self.u16(n);
        for x in xs {
            self.lp(x.as_ref())?;
        }
        Ok(self)
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.0
    }
}

/// A copy of `xs` sorted bytewise ascending (Rust's `str` order is bytewise on UTF-8).
pub fn sorted<S: AsRef<str>>(xs: &[S]) -> Vec<&str> {
    let mut v: Vec<&str> = xs.iter().map(AsRef::as_ref).collect();
    v.sort_unstable();
    v
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64url without padding.
pub fn b64(x: &[u8]) -> String {
    let mut out = String::with_capacity(x.len().div_ceil(3) * 4);
    for c in x.chunks(3) {
        let n =
            (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        let chars = c.len() + 1;
        for i in 0..chars {
            out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

fn b64_val(c: u8) -> Option<u32> {
    Some(u32::from(match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'-' => 62,
        b'_' => 63,
        _ => return None,
    }))
}

/// Strict base64url without padding: no `=`, no whitespace, no `+`/`/`, and the unused low
/// bits of the last character must be zero, so every byte string has exactly one text.
pub fn unb64(s: &str, what: &'static str) -> Result<Vec<u8>> {
    let b = s.as_bytes();
    let rest = b.len() % 4;
    if rest == 1 {
        return Err(Error::BadBase64(what));
    }
    // capacity from the text length without an intermediate `len * 3` that a 32-bit target can
    // overflow: 4 characters are 3 bytes, a 2- or 3-character tail is 1 or 2
    let mut out = Vec::with_capacity(b.len() / 4 * 3 + rest.saturating_sub(1));
    for c in b.chunks(4) {
        let mut n = 0u32;
        for (i, &ch) in c.iter().enumerate() {
            n |= b64_val(ch).ok_or(Error::BadBase64(what))? << (18 - 6 * i);
        }
        let bytes = c.len() - 1;
        // bits beyond the encoded bytes must be zero (canonical text)
        if n & (0x00ff_ffff >> (8 * bytes)) != 0 {
            return Err(Error::BadBase64(what));
        }
        for i in 0..bytes {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    Ok(out)
}

/// The number of bytes a canonical base64url text of `chars` characters holds, or `None` for a
/// length no text can have.
fn unb64_len_of(chars: usize) -> Option<usize> {
    match chars % 4 {
        1 => None,
        rest => Some(chars / 4 * 3 + rest.saturating_sub(1)),
    }
}

/// [`unb64`] that also checks the decoded length — against the text's length first, so a huge text
/// for a small expected length is refused before anything is decoded.
pub fn unb64_len(s: &str, len: usize, what: &'static str) -> Result<Vec<u8>> {
    let got = unb64_len_of(s.len()).ok_or(Error::BadBase64(what))?;
    if got != len {
        return Err(Error::BadLength { what, got });
    }
    unb64(s, what)
}

/// [`unb64_len`] into a fixed array.
pub fn unb64_arr<const N: usize>(s: &str, what: &'static str) -> Result<[u8; N]> {
    let v = unb64_len(s, N, what)?;
    let mut a = [0u8; N];
    a.copy_from_slice(&v);
    Ok(a)
}

/// Crockford's alphabet (§4.9).
pub const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Crockford base32, bits most significant first; a last partial group is filled with zero bits.
pub fn crockford(x: &[u8]) -> String {
    // an upper bound on the output without an `len * 8` that a 32-bit target can overflow
    let mut out = String::with_capacity(x.len().div_ceil(5).saturating_mul(8));
    let (mut acc, mut bits) = (0u32, 0u32);
    for &b in x {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(CROCKFORD[((acc >> bits) & 31) as usize] as char);
        }
        acc &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(CROCKFORD[((acc << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// Decode Crockford base32 typed by a person: case, spaces and hyphens are ignored, `I`/`L`
/// read as 1 and `O` as 0. Exactly `len` bytes must come out, with the spare bits zero. The
/// symbol count is computed with checked arithmetic and the first symbol past it stops the walk, so
/// a long text costs no allocation.
pub fn uncrockford(s: &str, len: usize) -> Result<Vec<u8>> {
    let expected = len.checked_mul(8).ok_or(Error::BadCode)?.div_ceil(5);
    let mut vals: Vec<u32> = Vec::with_capacity(expected.min(s.len()));
    for ch in s.chars() {
        let c = match ch.to_ascii_uppercase() {
            ' ' | '-' => continue,
            'I' | 'L' => '1',
            'O' => '0',
            c => c,
        };
        let v = CROCKFORD.iter().position(|&a| char::from(a) == c).ok_or(Error::BadCode)?;
        if vals.len() == expected {
            return Err(Error::BadCode); // one symbol past the count `len` needs
        }
        vals.push(v as u32);
    }
    if vals.len() != expected {
        return Err(Error::BadCode);
    }
    let mut out = Vec::with_capacity(len);
    let (mut acc, mut bits) = (0u32, 0u32);
    for v in vals {
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
        acc &= (1 << bits) - 1;
    }
    if acc != 0 {
        return Err(Error::BadCode);
    }
    Ok(out)
}

/// `XXXX-XXXX-…`: hyphen every four characters, as codes are shown.
pub fn group4(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 4);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && i % 4 == 0 {
            out.push('-');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_are_big_endian() {
        let mut b = Buf::new();
        b.u8(1).u16(0x0203).u32(0x0405_0607).u64(0x0809_0a0b_0c0d_0e0f);
        assert_eq!(b.0, (1u8..=15).collect::<Vec<_>>());
    }

    #[test]
    fn lp_ls_refuse_rather_than_truncate() {
        let mut b = Buf::new();
        b.lp("héllo").unwrap();
        assert_eq!(b.0, [&[0, 6][..], "héllo".as_bytes()].concat());
        assert!(Buf::new().lp(vec![0u8; 65_535]).is_ok());
        assert_eq!(Buf::new().lp(vec![0u8; 65_536]).unwrap_err().code(), "too_long");
        let many = vec![""; 65_536];
        assert_eq!(Buf::new().ls(&many).unwrap_err().code(), "too_long");
        assert_eq!(Buf::new().ls(&many[..65_535]).unwrap().0.len(), 2 + 2 * 65_535);
        // one element over the bound leaves the buffer untouched: no count without its elements
        let mut b = Buf::new();
        let long = "x".repeat(65_536);
        assert_eq!(b.ls(&["ok", long.as_str()]).unwrap_err().code(), "too_long");
        assert!(b.0.is_empty());
        let mut b = Buf::new();
        b.lp32(vec![7u8; 70_000]).unwrap();
        assert_eq!(&b.0[..4], &70_000u32.to_be_bytes());
        let mut b = Buf::new();
        b.ls(&sorted(&["b", "a"])).unwrap();
        assert_eq!(b.0, [0, 2, 0, 1, b'a', 0, 1, b'b']);
    }

    #[test]
    fn base64url_round_trip_and_rfc4648() {
        // RFC 4648 §10, without padding
        for (plain, enc) in [
            ("", ""),
            ("f", "Zg"),
            ("fo", "Zm8"),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg"),
            ("fooba", "Zm9vYmE"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(b64(plain.as_bytes()), enc);
            assert_eq!(unb64(enc, "x").unwrap(), plain.as_bytes());
        }
        assert_eq!(b64(&[0xfb, 0xff]), "-_8");
        for n in 0..70 {
            let v: Vec<u8> = (0..n).map(|i| (i * 37 + 11) as u8).collect();
            assert_eq!(unb64(&b64(&v), "x").unwrap(), v);
        }
        // padding, the standard alphabet, a stray length and non-zero spare bits are refused —
        // in a 2-character tail ("Zh") and in a 3-character one ("Zm9": the last symbol's low
        // two bits must be zero, and '9' has 01 there)
        for bad in ["Zg==", "Zm9v+", "a", "Zh", "Zm9", "Zm/v", "Zm9v Yg"] {
            assert!(unb64(bad, "x").is_err(), "{bad}");
        }
        assert_eq!(unb64("Zm8", "x").unwrap(), b"fo");
        assert_eq!(b64(&[0u8; 16]).len(), 22);
        assert_eq!(b64(&[0u8; 12]).len(), 16);
        assert_eq!(b64(&[0u8; 32]).len(), 43);
        assert_eq!(b64(&[0u8; 60]).len(), 80);
        assert_eq!(b64(&[0u8; 64]).len(), 86);
        assert_eq!(b64(&[0u8; 125]).len(), 167);
        assert_eq!(b64(&[0u8; 126]).len(), 168);
    }

    #[test]
    fn unb64_len_checks_the_text_length_first() {
        assert_eq!(unb64_len("Zm9v", 3, "x").unwrap(), b"foo");
        assert_eq!(unb64_len("Zm8", 2, "x").unwrap(), b"fo");
        assert_eq!(unb64_len("Zg", 1, "x").unwrap(), b"f");
        assert_eq!(unb64_len("", 0, "x").unwrap(), b"");
        // a length no text can hold, and a text for a different length, without decoding it
        assert_eq!(unb64_len("Z", 1, "x").unwrap_err().code(), "bad_base64");
        assert_eq!(unb64_len("Zm9v", 2, "x").unwrap_err().code(), "bad_length");
        assert_eq!(unb64_len("Zm8", 3, "x").unwrap_err().code(), "bad_length");
        let huge = "A".repeat(100_000_000);
        assert_eq!(unb64_len(&huge, 32, "k").unwrap_err().code(), "bad_length");
    }

    #[test]
    fn crockford_reads_what_people_type() {
        assert_eq!(crockford(&[0u8; 10]), "0000000000000000");
        assert_eq!(crockford(&[0xff; 5]), "ZZZZZZZZ");
        assert_eq!(crockford(&[0x08]), "10"); // 00001 000(00)
        let x: Vec<u8> = (0..20).map(|i| (i * 53 + 7) as u8).collect();
        let s = crockford(&x);
        assert_eq!(s.len(), 32);
        assert_eq!(uncrockford(&s, 20).unwrap(), x);
        let typed = group4(&s).to_lowercase().replace('1', "l").replace('0', "o");
        assert_eq!(uncrockford(&format!(" {typed} "), 20).unwrap(), x);
        assert_eq!(uncrockford("u000000000000000", 10).unwrap_err(), Error::BadCode);
        assert_eq!(uncrockford("000000000000000", 10).unwrap_err(), Error::BadCode);
        assert_eq!(uncrockford("11", 1).unwrap_err(), Error::BadCode); // spare bits set
        assert_eq!(group4("ABCDEFGH"), "ABCD-EFGH");
    }

    #[test]
    fn crockford_spare_bits_case_and_count() {
        // 5 bytes are 40 bits: 8 symbols, no spare bits at all
        let five: Vec<u8> = (0..5).map(|i| (i * 51 + 3) as u8).collect();
        assert_eq!(uncrockford(&crockford(&five), 5).unwrap(), five);
        assert_eq!(crockford(&five).len(), 8);
        // 2 bytes are 16 bits in 4 symbols: 4 spare bits, and they must be zero
        assert_eq!(uncrockford("0000", 2).unwrap(), [0, 0]);
        assert_eq!(uncrockford("0001", 2).unwrap_err(), Error::BadCode);
        // a person types I, L and O for 1, 1 and 0, in any case
        assert_eq!(uncrockford("IL0O", 2).unwrap(), uncrockford("1100", 2).unwrap());
        assert_eq!(uncrockford("il0o", 2).unwrap(), uncrockford("1100", 2).unwrap());
        // no bytes at all is no symbols; one symbol is already too many
        assert_eq!(uncrockford("", 0).unwrap(), Vec::<u8>::new());
        assert_eq!(uncrockford("0", 0).unwrap_err(), Error::BadCode);
        // a symbol outside the alphabet, including non-ASCII, is refused
        assert_eq!(uncrockford("0000é000", 5).unwrap_err(), Error::BadCode);
        assert_eq!(uncrockford("é", 1).unwrap_err(), Error::BadCode);
        // a long text of symbols that are all valid costs one pass and no huge allocation
        let long = "0".repeat(10_000_000);
        assert_eq!(uncrockford(&long, 5).unwrap_err(), Error::BadCode);
    }
}
