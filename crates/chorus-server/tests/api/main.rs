//! Consolidated chorus-server `api` integration test suite.

#[allow(unused_imports)]
#[path = "../common/mod.rs"]
mod common;

mod activity;
mod activity_scale;
mod admin_health;
mod authors_scale;
mod fanout_agreement;
mod notifier;
mod notifier_scale;
mod perf;
mod permissions;
mod polls;
mod post_alerts;
mod posts;
mod privacy_audit;
mod private_chats;
mod profiles;
mod read_receipts;
mod rest_fuzz;
mod search;
mod search_scale;
mod targets_scale;
