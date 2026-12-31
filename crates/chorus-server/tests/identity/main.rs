//! Consolidated chorus-server `identity` integration test suite.

#[path = "../access_common/mod.rs"]
mod access_common;
#[allow(unused_imports)]
#[path = "../common/mod.rs"]
mod common;

mod access_damaged;
mod external_release_reader;
mod identity_agreement;
mod identity_consumers_activity;
mod identity_consumers_notifier;
mod identity_consumers_perms;
mod identity_consumers_polls_ingest;
mod identity_consumers_presence;
mod identity_consumers_profiles;
mod identity_consumers_search;
mod identity_cost;
mod identity_fast_path;
mod identity_held;
mod identity_held_device;
mod identity_held_effects;
mod identity_held_repair;
mod identity_held_replay;
mod identity_lineage_access;
mod identity_needs;
mod identity_next_privacy;
mod identity_r7_invariants;
mod identity_release;
mod identity_switch_perms;
mod identity_time_rules;
mod remap_share;
mod remap_unpack;
mod remap_unpack_privacy;
mod remap_unpack_trash;
mod switch_rebuild;
