//! Chorus core: every rule that must behave identically on the server, Android and web.
//!
//! This crate is pure — no IO, no clocks, no randomness. Callers pass in the current time and
//! random bytes. See `docs/SYNC.md` and `docs/DATA_MODEL.md`.

pub mod api;
pub mod color;
pub mod emoji;
pub mod feed;
pub mod front;
pub mod front_effective;
pub mod front_history;
pub mod front_projection;
pub mod front_system;
pub mod handles;
pub mod handover;
pub mod hlc;
pub mod id;
pub mod identity;
pub mod import;
pub mod json;
pub mod keys;
pub mod lww;
pub mod map;
pub mod member_state;
pub mod mentions;
pub mod model;
pub mod notify;
pub mod op;
pub mod perms;
pub mod poll;
pub mod projector;
pub mod reading;
pub mod relationship_view;
pub mod replica;
pub mod restore;
pub mod revisions;
pub mod schedule;
pub mod seal;
pub mod search;
pub mod server_auth;
pub mod sort;
pub mod speaker;
pub mod stage;
pub mod sync;
pub mod tagged;
pub mod text;
pub mod ticks;
pub mod time;

/// D-445 pure access reference evaluator (slice 1a). Test-only until slice 3 exports it to the
/// clients (ACCESS.md §3.3): the `access-reference` feature, which no shipped build enables.
#[cfg(any(test, feature = "access-reference"))]
pub mod access;
/// D-091 portable member-position reference; client fallbacks share its fixtures.
pub mod member_order;
