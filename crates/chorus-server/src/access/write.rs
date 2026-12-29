//! `access::write` (`docs/ACCESS.md` §2, §4.1): may this write be accepted? Stage C of slice 1b moves every such
//! check here.
//!
//! | Part | Question |
//! | --- | --- |
//! | [`target`] | May the author see, and so act on or refer to, what the op names (G2 to G4)? |

pub mod target;
