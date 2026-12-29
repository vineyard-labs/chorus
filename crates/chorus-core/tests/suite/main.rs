//! Consolidated chorus-core integration test suite.

mod access_depth;
mod choke_points;
mod converge;
#[cfg(feature = "editor")]
mod editor_source_map;
mod fixtures;
mod front_props;
mod identity;
mod identity_conditions;
mod identity_held;
mod identity_held_frontier;
mod identity_maintainer;
mod identity_preview;
mod identity_props;
mod identity_release;
mod member_order;
mod notify_props;
mod payload_fuzz;
mod perf;
mod projector_props;
mod purity;
mod reaction_counts;
mod remap_batch;
mod remap_records;
#[cfg(feature = "seal")]
mod seal_cost;
mod seal_known_answers;
#[cfg(feature = "seal")]
mod seal_op_props;
mod stage1_vectors;
mod subsystem_switches;
mod text_props;
mod upgrade_recovery;
mod welcome_caps;
