//! Consolidated chorus-server `sync` integration test suite.

#[allow(unused_imports)]
#[path = "../common/mod.rs"]
mod common;

mod blob_streaming;
mod blobs;
mod chaos;
mod db_pool;
mod early_answer;
mod handover;
mod held_answers_e2e;
mod held_e2e;
mod held_placement_e2e;
mod held_restore_e2e;
mod held_upgrade_e2e;
mod home_setup;
mod home_tls;
mod load;
mod metrics;
mod op_count;
mod push_delivery;
mod remap_unpack_e2e;
mod server_auth_format;
mod sync_e2e;
mod turn_on_e2e;
mod version_gate;
