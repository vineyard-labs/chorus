//! The ordered map and set of core: `Map<K, V>` and `Set<T>`.
//!
//! The standard library's B-tree is one more copy of its insert, split, rebalance, iterate and drop
//! code for every key and value type: a quarter of the web core's code when this was measured
//! (D-524, NOTES.md). So on wasm these are [`compact`]: the entries in a plain `Vec`, and one
//! shared, non-generic index that keeps their order. Everywhere else (the server, Android) they
//! *are* `BTreeMap` and `BTreeSet`, re-exported.
//!
//! The two behave the same: order, equality, lookups and serialized bytes. The property tests in
//! `compact` hold them to that, so it is compiled for tests here too.
//!
//! In core, import them under the standard names, and never the standard ones
//! (`tests/choke_points.rs` scans for it):
//!
//! ```ignore
//! use crate::map::{Map as BTreeMap, Set as BTreeSet};
//! ```

#[cfg(any(test, target_arch = "wasm32"))]
mod compact;

#[cfg(target_arch = "wasm32")]
pub use compact::{Map, Set};
#[cfg(not(target_arch = "wasm32"))]
pub use std::collections::{BTreeMap as Map, BTreeSet as Set};
