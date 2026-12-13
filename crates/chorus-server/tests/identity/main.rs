//! Consolidated chorus-server `identity` integration test suite.

#[path = "../access_common/mod.rs"]
mod access_common;
#[allow(unused_imports)]
#[path = "../common/mod.rs"]
mod common;

mod access_damaged;
mod identity_agreement;
mod identity_consumers_activity;
mod identity_consumers_notifier;
mod identity_consumers_perms;
mod identity_consumers_polls_ingest;
mod identity_consumers_presence;
mod identity_consumers_profiles;
mod identity_consumers_search;
mod identity_cost;
mod identity_r7_invariants;
mod identity_switch_perms;
