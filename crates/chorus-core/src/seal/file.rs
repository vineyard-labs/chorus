//! The file layout (ENCRYPTION.md §3.6), without the cipher: which bytes to encrypt with which
//! nonce, and how to cut a blob back into chunks. A platform with its own AES-GCM uses these and
//! needs nothing else from core; core's own cipher (`cipher::file_seal`) uses them too.
//!
//! ```text
//! blob   = "CHF1" ‖ prefix (7 random bytes) ‖ chunk₀ ‖ chunk₁ ‖ …
//! chunkᵢ = AES-256-GCM(key, nonce = prefix ‖ u32be(i) ‖ (last ? 0x01 : 0x00), AD = "CHF1", plain chunkᵢ)
//! ```

use std::ops::Range;

use super::envelope::TAG_LEN;
use super::error::{Error, Result};
use super::pad::{is_padded_len, padded_len};

pub const MAGIC: &[u8; 4] = b"CHF1";
/// The chunks' associated data.
pub const CHUNK_AD: &[u8; 4] = MAGIC;
pub const PREFIX_LEN: usize = 7;
pub const HEADER_LEN: usize = MAGIC.len() + PREFIX_LEN;
pub const CHUNK: u64 = 65_536;
const MAX_CHUNKS: u64 = 1 << 32;
/// The largest padded file one call handles (§3.6): 2^32 bytes, 4 GiB. It also bounds a plan to
/// 65 536 chunk descriptors, so a length from a caller can never ask for a huge allocation.
pub const MAX_PADDED: u64 = 1 << 32;

/// The 12-byte nonce of chunk `i`.
pub fn chunk_nonce(prefix: &[u8; PREFIX_LEN], i: u32, last: bool) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..PREFIX_LEN].copy_from_slice(prefix);
    n[PREFIX_LEN..11].copy_from_slice(&i.to_be_bytes());
    n[11] = u8::from(last);
    n
}

/// The blob's first 11 bytes.
pub fn header(prefix: &[u8; PREFIX_LEN]) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[..4].copy_from_slice(MAGIC);
    h[4..].copy_from_slice(prefix);
    h
}

/// One chunk: the range of the padded plain file it holds, the range it takes in the blob, and
/// its nonce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub index: u32,
    pub last: bool,
    pub nonce: [u8; 12],
    pub plain: Range<u64>,
    pub blob: Range<u64>,
}

/// What sealing a file of `len` plain bytes does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The padded plain length (§3.4's padding, so never empty).
    pub padded_len: u64,
    pub blob_len: u64,
    pub chunks: Vec<Chunk>,
}

/// The chunk list of a padded file. Refuses no chunks at all, more than the format's 2^32, and a
/// padded length over [`MAX_PADDED`]; the descriptor vector is reserved with a checked count, never
/// `count as usize`, so a 32-bit target answers `bad_size` instead of truncating or trapping.
fn chunks_for(padded: u64, prefix: &[u8; PREFIX_LEN]) -> Result<Vec<Chunk>> {
    let count = padded.div_ceil(CHUNK);
    if count == 0 || count > MAX_CHUNKS || padded > MAX_PADDED {
        return Err(Error::BadSize("file"));
    }
    let n = usize::try_from(count).map_err(|_| Error::BadSize("file"))?;
    let mut out: Vec<Chunk> = Vec::new();
    out.try_reserve_exact(n).map_err(|_| Error::BadSize("file"))?;
    for i in 0..count {
        let last = i + 1 == count;
        let start = i * CHUNK;
        let end = if last { padded } else { start + CHUNK };
        let bstart = HEADER_LEN as u64 + start + i * TAG_LEN as u64;
        out.push(Chunk {
            index: i as u32,
            last,
            nonce: chunk_nonce(prefix, i as u32, last),
            plain: start..end,
            blob: bstart..bstart + (end - start) + TAG_LEN as u64,
        });
    }
    Ok(out)
}

/// The layout for sealing a plain file of `len` bytes with the given 7-byte prefix: pad it
/// (`pad::pad`), encrypt each `plain` range with its nonce and [`CHUNK_AD`], and write
/// [`header`] followed by the ciphertexts in order. `bad_size` for a file whose padded length is
/// over [`MAX_PADDED`], and for one whose padding cannot be computed at all.
pub fn plan(len: u64, prefix: &[u8; PREFIX_LEN]) -> Result<Plan> {
    let padded = padded_len(len);
    let chunks = chunks_for(padded, prefix)?;
    let blob_len = HEADER_LEN as u64 + padded + TAG_LEN as u64 * chunks.len() as u64;
    Ok(Plan { padded_len: padded, blob_len, chunks })
}

/// Cut a blob into its chunks. The last flag goes to the last chunk the blob holds, so a blob
/// cut short at a chunk boundary fails to open (that chunk was sealed without the flag), and
/// one with chunks swapped fails on the counter. Refuses a wrong header, an empty body, a tail
/// too short to hold a byte and its tag, and a length no padded file can give.
pub fn parse(blob: &[u8]) -> Result<([u8; PREFIX_LEN], Vec<Chunk>)> {
    if blob.len() < HEADER_LEN || &blob[..4] != MAGIC {
        return Err(Error::BadHeader);
    }
    let mut prefix = [0u8; PREFIX_LEN];
    prefix.copy_from_slice(&blob[4..HEADER_LEN]);
    let body = (blob.len() - HEADER_LEN) as u64;
    let sealed = CHUNK + TAG_LEN as u64;
    let count = body.div_ceil(sealed);
    let tail = body - (count.saturating_sub(1)) * sealed;
    if count == 0 || tail <= TAG_LEN as u64 {
        return Err(Error::BadFile);
    }
    let padded = body - count * TAG_LEN as u64;
    if !is_padded_len(padded) {
        return Err(Error::BadSize("file"));
    }
    Ok((prefix, chunks_for(padded, &prefix)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: [u8; 7] = [1, 2, 3, 4, 5, 6, 7];

    #[test]
    fn nonce_layout() {
        assert_eq!(chunk_nonce(&P, 0x0102_0304, true), [1, 2, 3, 4, 5, 6, 7, 1, 2, 3, 4, 1]);
        assert_eq!(chunk_nonce(&P, 0, false)[7..], [0, 0, 0, 0, 0]);
    }

    #[test]
    fn plans() {
        let empty = plan(0, &P).unwrap();
        assert_eq!((empty.padded_len, empty.blob_len, empty.chunks.len()), (32, 11 + 32 + 16, 1));
        assert!(empty.chunks[0].last);
        // a padded length that is an exact multiple of 65 536 ends in a full chunk
        let exact = plan(65_535, &P).unwrap();
        assert_eq!(exact.padded_len, 65_536);
        assert_eq!(exact.chunks.len(), 1);
        let two = plan(131_071, &P).unwrap();
        assert_eq!(two.padded_len, 131_072);
        assert_eq!(two.chunks.len(), 2);
        assert_eq!(two.chunks[1].plain, 65_536..131_072);
        assert!(!two.chunks[0].last && two.chunks[1].last);
        let three = plan(150_000, &P).unwrap();
        assert_eq!(three.chunks.len(), 3);
        assert_eq!(three.chunks[2].blob.end, three.blob_len);
        assert_eq!(three.chunks[1].blob.start, 11 + 65_552);
    }

    #[test]
    fn refuses_a_file_over_4_gib_and_never_allocates_from_it() {
        // 4 GiB of padded plaintext is the largest one call handles: 4 GiB - 1 bytes exactly fit
        let biggest = plan((1 << 32) - 1, &P).unwrap();
        assert_eq!(biggest.padded_len, 1 << 32);
        assert_eq!(biggest.chunks.len(), 65_536);
        assert_eq!(biggest.blob_len, 11 + (1 << 32) + 65_536 * TAG_LEN as u64);
        // one byte more pads past 4 GiB, and a length no u64 can pad is refused rather than wrapped
        assert_eq!(plan(1 << 32, &P).unwrap_err().code(), "bad_size");
        assert_eq!(plan(u64::MAX, &P).unwrap_err().code(), "bad_size");
        assert_eq!(plan(u64::MAX - 1, &P).unwrap_err().code(), "bad_size");
        assert_eq!(chunks_for(MAX_PADDED + CHUNK, &P).unwrap_err().code(), "bad_size");
        assert_eq!(chunks_for(0, &P).unwrap_err().code(), "bad_size");
    }

    #[test]
    fn parse_matches_plan() {
        for len in [0u64, 31, 65_535, 65_536, 150_000, 200_000] {
            let p = plan(len, &P).unwrap();
            let blob = [&header(&P)[..], &vec![0u8; (p.blob_len - 11) as usize]].concat();
            let (prefix, chunks) = parse(&blob).unwrap();
            assert_eq!(prefix, P);
            assert_eq!(chunks, p.chunks, "{len}");
        }
        assert_eq!(parse(b"CHF2abcdefg").unwrap_err(), Error::BadHeader);
        assert_eq!(parse(b"CHF1abcdefg").unwrap_err(), Error::BadFile);
        let short = [&header(&P)[..], &[0u8; 16]].concat();
        assert_eq!(parse(&short).unwrap_err(), Error::BadFile);
        let unpadded = [&header(&P)[..], &[0u8; 16 + 33]].concat();
        assert_eq!(parse(&unpadded).unwrap_err().code(), "bad_size");
    }
}
