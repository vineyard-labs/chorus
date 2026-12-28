//! Consolidated chorus-server `storage` integration test suite.

#[allow(unused_imports)]
#[path = "../common/mod.rs"]
mod common;

/// Command fixtures have already had their first server start (D-558).
fn started(data: &std::path::Path) -> rusqlite::Connection {
    let mut cfg = chorus_server::config::Config::default();
    cfg.server.data_dir = data.to_owned();
    let lock = chorus_server::server_lock::ServerLock::hold(&cfg).unwrap();
    chorus_server::open_for_server(&cfg, &lock).unwrap()
}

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
mod let_in;
mod operator;
mod projection;
mod projector_scale;
mod purge_cli;
mod purge_stores;
mod remap_records;
mod seed_cli;
mod visibility_digest;
