//! Remap sharing register routes (D-565, D-566, D-567; I3x A3, A4; API.md).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, session_repair, writing};
use crate::app::{AppState, WorkLane};
use crate::now_ms;
use crate::remap::share::{self, ShareError};

pub(super) async fn no_store(mut res: Response) -> Response {
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    res
}

fn share_error_response(e: ShareError) -> Response {
    match e {
        ShareError::SwitchedOff => crate::app::failure::switched_off("not_on_this_server_yet", share::ERR_SWITCHED_OFF),
        ShareError::NotFound => {
            ApiError(StatusCode::NOT_FOUND, "not_found", share::ERR_NOT_FOUND.into()).into_response()
        }
        ShareError::Changed(item) => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": {
                    "code": "sharing_changed",
                    "message": share::ERR_CHANGED,
                    "retry": false,
                },
                "item": item,
            })),
        )
            .into_response(),
        ShareError::BadAudience => {
            ApiError(StatusCode::BAD_REQUEST, "bad_request", share::ERR_BAD_AUDIENCE.into()).into_response()
        }
        ShareError::CannotShare(msg) => ApiError(StatusCode::UNPROCESSABLE_ENTITY, "cannot_share", msg).into_response(),
        ShareError::Internal(err) => super::internal(&err).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct SharePutIn {
    #[serde(default)]
    expect: Option<String>,
    #[serde(default)]
    audience: Value,
}

/// `GET /remaps/sharing`: device session only (`who`), private, no-store (applied at route level).
pub(super) async fn remaps_sharing_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ApiError> {
    let list = s
        .db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
            session_repair(s, &headers, writer, |conn, me| Ok(share::list(conn, &me.account_id, now_ms())?))
        })
        .await?;
    Ok(Json(list).into_response())
}

/// `PUT /remaps/{id}/sharing`: device session only (`writing`), private, no-store (applied at
/// route level). Body JSON is decoded after auth, write-bar, and feature-switch checks so
/// malformed input never bypasses the write bar or off switch.
pub(super) async fn remaps_sharing_put(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        if !share::is_enabled() {
            return Ok(share_error_response(ShareError::SwitchedOff));
        }
        let body: SharePutIn = serde_json::from_slice(&body)
            .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "bad_request", "the body must be JSON".into()))?;
        match share::put(&conn, &me.account_id, &id, body.expect.as_deref(), &body.audience, now_ms()) {
            Ok(item) => Ok(Json(item).into_response()),
            Err(e) => Ok(share_error_response(e)),
        }
    })
    .await?
}

/// `DELETE /remaps/{id}/sharing`: device session only (`writing`), no `expect`, Stop always wins.
pub(super) async fn remaps_sharing_delete(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        match share::stop(&conn, &me.account_id, &id, now_ms()) {
            Ok(item) => Ok(Json(item).into_response()),
            Err(e) => Ok(share_error_response(e)),
        }
    })
    .await?
}
