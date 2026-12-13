//! Post-alert and outbound webhook handlers.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;

use super::{ApiError, lazy_repair, session_repair, writing, writing_principal};
use crate::app::{AppState, WorkLane};
use crate::now_ms;

impl From<crate::post_alerts::AlertError> for ApiError {
    fn from(e: crate::post_alerts::AlertError) -> Self {
        use crate::post_alerts::AlertError;
        let (s, c) = match &e {
            AlertError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            AlertError::Own => (StatusCode::BAD_REQUEST, "bad_request"),
            AlertError::Internal(e) => return super::internal(e),
        };
        ApiError(s, c, e.to_string())
    }
}

/// Ask to hear about a friend's member's new posts; their account answers.
pub(super) async fn alert_request(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path((id, member)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        let status = crate::post_alerts::request(&conn, &me.account_id, &id, &member, now_ms())?;
        Ok(Json(json!({"post_alerts": status})))
    })
    .await?
}

/// Stop asking, or turn post alerts off.
pub(super) async fn alert_cancel(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path((_id, member)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        crate::post_alerts::cancel(&conn, &me.account_id, &member)?;
        Ok(Json(json!({"post_alerts": crate::post_alerts::status(&conn, &me.account_id, &member)?})))
    })
    .await?
}

/// A person you follow: their own member and whether you hear about their posts (404 otherwise).
pub(super) fn person_member_of(conn: &Connection, me: &str, id: &str) -> Result<String, ApiError> {
    crate::post_alerts::person_member(conn, me, id)?
        .filter(|_| me != id)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "not_found", "you don't follow this person".into()))
}

pub(super) async fn person_alerts(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| {
            let member = person_member_of(conn, &me.account_id, &id)?;
            let status = crate::post_alerts::status(conn, &me.account_id, &member)?;
            Ok(Json(json!({"member_id": member, "post_alerts": status})))
        })
    })
    .await
}

/// Ask to hear about a followed person's posts (their own member).
pub(super) async fn person_alert_request(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        let member = person_member_of(&conn, &me.account_id, &id)?;
        let status = crate::post_alerts::request(&conn, &me.account_id, &id, &member, now_ms())?;
        Ok(Json(json!({"member_id": member, "post_alerts": status})))
    })
    .await?
}

pub(super) async fn person_alert_cancel(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        let member = person_member_of(&conn, &me.account_id, &id)?;
        crate::post_alerts::cancel(&conn, &me.account_id, &member)?;
        Ok(Json(
            json!({"member_id": member, "post_alerts": crate::post_alerts::status(&conn, &me.account_id, &member)?}),
        ))
    })
    .await?
}

/// Who asked about, or hears about, this account's members.
pub(super) async fn alerts_incoming(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| Ok(Json(crate::post_alerts::incoming(conn, &me.account_id)?)))
    })
    .await
}

/// Say yes to a request (the asker is told).
pub(super) async fn alert_approve(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path((member, account)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        crate::post_alerts::decide(&conn, &me.account_id, &account, &member, true, now_ms())?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

/// Say no, or stop someone's alerts (they aren't told).
pub(super) async fn alert_decline(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path((member, account)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        crate::post_alerts::decide(&conn, &me.account_id, &account, &member, false, now_ms())?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

// ─── webhooks (webhooks.rs) ──────────────────────────────────────────────────

#[derive(Deserialize)]
pub(super) struct WebhookIn {
    url: String,
    events: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct WebhookPatch {
    enabled: Option<bool>,
    events: Option<Vec<String>>,
}

pub(super) async fn webhooks_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::webhooks::list(conn, p)?)))
    })
    .await
}

pub(super) async fn webhooks_create(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(b): Json<WebhookIn>,
) -> Result<Response, ApiError> {
    // resolve the host before taking the db lock
    let url = crate::webhooks::check_url(b.url.trim(), s.cfg.security.webhook_targets())
        .await
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, "bad_request", e))?
        .url;
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let p = writing_principal(&s, &mut conn, &headers)?;
        let v = crate::webhooks::create(&conn, &p, url.as_str(), &b.events, now_ms())?;
        Ok((StatusCode::CREATED, Json(v)).into_response())
    })
    .await?
}

pub(super) async fn webhooks_update(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<WebhookPatch>,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let p = writing_principal(&s, &mut conn, &headers)?;
        crate::webhooks::update(&conn, &p, &id, b.enabled, b.events.as_deref())?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

pub(super) async fn webhooks_remove(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let p = writing_principal(&s, &mut conn, &headers)?;
        crate::webhooks::remove(&conn, &p, &id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

/// Send a `ping` now and say how it went. A failed test is shown but never retried and never
/// counts towards turning the webhook off.
pub(super) async fn webhooks_test(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let d = s
        .db_task(crate::metrics::current_class(), WorkLane::Write, move |s| -> Result<_, ApiError> {
            Ok({
                let mut conn = s.db.write(crate::metrics::current_class());
                let p = writing_principal(&s, &mut conn, &headers)?;
                crate::webhooks::test(&conn, &p, &id, now_ms())?
            })
        })
        .await??;
    let outcome = crate::webhooks::send(&d, s.cfg.security.webhook_targets(), now_ms()).await;
    let (status, error) = match &outcome {
        Ok(st) => (Some(*st), None),
        Err((st, e)) => (*st, Some(e.clone())),
    };
    let stored_error = error.clone();
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| -> Result<(), ApiError> {
        s.db.write(crate::metrics::current_class())
            .execute(
                "UPDATE webhook SET last_status = ?2, last_error = ?3 WHERE id = ?1",
                rusqlite::params![d.webhook_id, status, stored_error],
            )
            .map_err(anyhow::Error::from)?;
        Ok(())
    })
    .await??;
    Ok(Json(json!({"ok": error.is_none(), "status": status, "error": error})))
}
