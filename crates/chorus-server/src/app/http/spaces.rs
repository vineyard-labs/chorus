//! Shared space and DM handlers.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;

use super::{ApiError, session_repair, writing};
use crate::app::{AppState, WorkLane, fan_out};
use crate::now_ms;

impl From<crate::spaces::SpaceError> for ApiError {
    fn from(e: crate::spaces::SpaceError) -> Self {
        use crate::spaces::SpaceError as E;
        match e {
            E::Bad(m) => ApiError(StatusCode::BAD_REQUEST, "bad_request", m),
            E::NotFound => ApiError(StatusCode::NOT_FOUND, "not_found", "no such space".into()),
            E::Forbidden(m) => ApiError(StatusCode::FORBIDDEN, "forbidden", m),
            E::Internal(e) => e.into(),
        }
    }
}

#[derive(Deserialize)]
pub(super) struct SpaceIn {
    kind: String,
    name: Option<String>,
    #[serde(default)]
    accounts: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct AccountsIn {
    accounts: Vec<String>,
}

pub(super) async fn spaces_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| Ok(Json(crate::spaces::list(conn, &me.account_id)?)))
    })
    .await
}

pub(super) async fn spaces_create(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(b): Json<SpaceIn>,
) -> Result<Response, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        let (id, ops) =
            crate::spaces::create(&conn, &me.account_id, &b.kind, b.name.as_deref(), &b.accounts, now_ms())?;
        let created = !ops.is_empty();
        fan_out(&s, &conn, &ops, None)?;
        let status = if created { StatusCode::CREATED } else { StatusCode::OK };
        Ok((status, Json(json!({"id": id}))).into_response())
    })
    .await?
}

pub(super) async fn spaces_add(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<AccountsIn>,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        let ops = crate::spaces::add(&conn, &me.account_id, &id, &b.accounts, now_ms())?;
        fan_out(&s, &conn, &ops, None)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

pub(super) async fn spaces_leave(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        let ops = crate::spaces::leave(&conn, &me.account_id, &id, now_ms())?;
        fan_out(&s, &conn, &ops, None)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

pub(super) async fn spaces_authors(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| {
            Ok(Json(crate::access::redact::authors(conn, &me.account_id, &id)?))
        })
    })
    .await
}

/// D-133: the fronting status other accounts share with this space, as revealed (space_fronts.rs).
pub(super) async fn spaces_fronts(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| Ok(Json(crate::space_fronts::list(conn, &me.account_id, &id)?)))
    })
    .await
}
