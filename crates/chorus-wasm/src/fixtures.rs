//! Exports that only the shared fixtures call through the web's bindings; the app calls none of them. They are in
//! the core `web/build-core.mjs` writes to `web/fixture-core/`, and not in the one it ships (SPEC §9).

use super::wrap;
use chorus_core::api;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_name = foldFront)]
pub fn fold_front(ops_json: &str) -> Result<String, JsError> {
    wrap(api::fold_front(ops_json))
}

/// Own-account named-front state. Follower views require separate reveal-time filtering.
#[wasm_bindgen(js_name = resolveFrontSystem)]
pub fn resolve_front_system(system_json: &str) -> Result<String, JsError> {
    wrap(api::resolve_front_system(system_json))
}

#[wasm_bindgen(js_name = foldFrontSystem)]
pub fn fold_front_system(account_id: &str, ops_json: &str) -> Result<String, JsError> {
    wrap(api::fold_front_system(account_id, ops_json))
}

#[wasm_bindgen(js_name = frontEffectiveHistory)]
pub fn front_effective_history(account_id: &str, front_id: &str, ops_json: &str) -> Result<String, JsError> {
    wrap(api::front_effective_history(account_id, front_id, ops_json))
}

#[wasm_bindgen(js_name = validateOp)]
pub fn validate_op(op_json: &str) -> Result<String, JsError> {
    wrap(api::validate_op(op_json))
}

/// IDENTITY §4.2: what a recorded member id reads as (see `chorus_core::api::lineage_resolve`).
/// `reading` is `record` or `current`; times are milliseconds.
#[wasm_bindgen(js_name = lineageResolve)]
pub fn lineage_resolve(rows_json: &str, id: &str, written_at: f64, at: f64, reading: &str) -> Result<String, JsError> {
    wrap(api::lineage_resolve(rows_json, id, written_at as i64, at as i64, reading))
}
