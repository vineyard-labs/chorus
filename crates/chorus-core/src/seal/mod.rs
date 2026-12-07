//! Sealed values (track E, ENCRYPTION.md §3): the envelope, its associated data, padding and the
//! file layout, plus the encodings of §4.9 they share with `keys`.
//!
//! Everything here is pure and always compiled (the web core includes it). The ciphers are in
//! [`cipher`], behind the `seal` feature. Nonces, content keys and file prefixes are parameters:
//! core makes no randomness.

pub mod ad;
#[cfg(feature = "seal")]
pub mod cipher;
pub mod classes;
pub mod enc;
pub mod envelope;
pub mod error;
pub mod file;
pub mod op;
pub mod pad;

pub use error::{Error, Result};

/// ENCRYPTION §2's classes, at `seal::SEALED` as §2.1 names them.
pub use classes::{
    Classified, KeyRule, OpParts, OwnedCoordinates, PLAIN_PATHS, SEALED, SEALED_AHEAD, bound_values, bound_values_opt,
    classify, coordinates,
};
