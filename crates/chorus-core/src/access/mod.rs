//! Access control reference evaluator (`docs/ACCESS.md`, D-445..D-454).
//!
//! Strictly pure: no IO, no clocks, no randomness, no SQL, no caches. Every structure uses
//! deterministic ordered containers (`BTreeMap` / `BTreeSet`) so answers never depend on hash
//! seeds or arrival permutation beyond server sequence order.

pub mod reference;
