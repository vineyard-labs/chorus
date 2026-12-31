//! The one access module (`docs/ACCESS.md` §4.1, D-443, D-445): the only place in the server that
//! answers "may this account see, hear about or change this, now". Every reader and ingest call it;
//! `tests/access_choke_point.rs` fails when an access question is answered anywhere else.
//!
//! | Question | Module |
//! | --- | --- |
//! | What is this op about? | [`subject`] |
//! | What is this thread's chain (and its recorded root)? | [`chain`] |
//! | Rights on a space or root channel | [`rights`] |
//! | Item visibility, leaf or ancestor | [`item`] |
//! | When a guest was let into a channel | [`let_in`] |
//! | Read a message, a channel; does this op reach this reader? | [`read`] |
//! | Chain state (archived, deleted, erased parent) | [`state`] |
//! | May this write be accepted? | [`write`] |

pub mod blob;
pub mod chain;
pub mod export;
pub mod identity;
pub mod item;
pub mod let_in;
pub(crate) mod notices;
pub mod notify;
pub mod read;
pub mod redact;
pub mod rights;
pub mod scope;
pub mod state;
pub mod subject;
pub mod write;
