//! Follow requests, views, and preference handlers (API.md §3).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;

use super::{ApiError, session_repair, writing};
use crate::app::{AppState, WorkLane, fan_out};
use crate::follows::{self, FollowError};
use crate::now_ms;

impl From<FollowError> for ApiError {
    fn from(e: FollowError) -> Self {
        let (s, c) = match &e {
            FollowError::NoSuchAccount | FollowError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            FollowError::SelfFollow | FollowError::BadPrefs(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            FollowError::NotFollower => (StatusCode::FORBIDDEN, "forbidden"),
            FollowError::Internal(e) => return super::internal(e),
        };
        ApiError(s, c, e.to_string())
    }
}

pub(super) async fn follows_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| Ok(Json(follows::list(conn, &me.account_id)?)))
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct FollowIn {
    /// A handle (`@stars`) or account id.
    target: String,
}

pub(super) async fn follow_request(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(b): Json<FollowIn>,
) -> Result<Response, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        let asked = follows::ask(&conn, &me.account_id, &b.target, now_ms())?;
        if let Some(o) = asked.op {
            fan_out(&s, &conn, &[o], None)?;
        }
        // a request held back by the cooldown (D-150) answers exactly like a new one
        let status = if asked.new { StatusCode::CREATED } else { StatusCode::OK };
        Ok((status, Json(json!({"id": asked.id}))).into_response())
    })
    .await?
}

pub(super) async fn follow_prefs(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Json(prefs): Json<serde_json::Value>,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        let o = follows::set_prefs(&conn, &me.account_id, &id, prefs, now_ms())?;
        fan_out(&s, &conn, &[o], None)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

/// What one of our followers sees of us right now (F7.9); only the followed account may ask.
pub(super) async fn follow_view(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| {
            crate::notifier::view_of_follower(conn, &me.account_id, &id)?
                .map(Json)
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "not_found", "not one of your followers".into()))
        })
    })
    .await
}

pub(super) async fn follow_end(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        if let Some(o) = follows::end(&conn, &me.account_id, &id, now_ms())? {
            fan_out(&s, &conn, &[o], None)?;
        }
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}
