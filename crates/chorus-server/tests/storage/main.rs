//! Consolidated chorus-server `storage` integration test suite.

#[allow(unused_imports)]
#[path = "../common/mod.rs"]
mod common;

mod backup_cli;
mod channel_root;
mod export_bundle;
mod exports;
mod held_begin;
mod held_key;
mod import;
mod incremental_digests;
mod ingest;
mod ingest_fuzz;
mod keys_ops;
mod operator;
mod projection;
mod projector_scale;
mod purge_cli;
mod purge_stores;
mod remap_records;
mod seed_cli;
mod visibility_digest;
