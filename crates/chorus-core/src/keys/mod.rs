//! Keys (track E, ENCRYPTION.md §4): the statements that wraps, MACs and signatures cover, the
//! codes people compare and type, and Shamir's sharing for recovery with friends.
//!
//! Always compiled, apart from [`crypto`] (HKDF, wraps, ECIES, HMAC, ECDSA), which is behind the
//! `seal` feature. Ephemeral keys, nonces and Shamir coefficients are parameters.

pub mod alg;
pub mod approve;
pub mod code;
#[cfg(feature = "seal")]
pub mod crypto;
pub mod device;
pub mod records;
pub mod recovery;
pub mod root;
pub mod shamir;
pub mod statement;
pub mod token;
