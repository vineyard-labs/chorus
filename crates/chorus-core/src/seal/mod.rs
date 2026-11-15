//! Sealed values (track E, ENCRYPTION.md §3): the envelope, its associated data, padding and the
//! file layout, plus the encodings of §4.9 they share with `keys`.
//!
//! Everything here is pure and always compiled (the web core includes it). The ciphers are in
//! [`cipher`], behind the `seal` feature. Nonces, content keys and file prefixes are parameters:
//! core makes no randomness.

pub mod ad;
#[cfg(feature = "seal")]
pub mod cipher;
pub mod enc;
pub mod envelope;
pub mod error;
pub mod file;
pub mod pad;

pub use error::{Error, Result};
