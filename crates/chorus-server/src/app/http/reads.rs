//! REST read, profile, notification, emoji catalogue, and SSE stream handlers.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;

use super::{ApiError, lazy_repair, principal, principal_lazy, session_repair, who_lazy};
use crate::app::AppState;
use crate::now_ms;

/// Server-wide active emoji for clients and integrations that do not read the sync log.
pub(super) async fn emoji_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let class = crate::metrics::current_class();
    s.db_task_lazy_write(class, move |s, writer| {
        let mut conn = if writer { s.db.write(class) } else { s.db.read(class) };
        if who_lazy(s, &mut conn, &headers, writer)?.is_none() {
            return Ok(None);
        }
        let mut stmt = conn
            .prepare(
                "SELECT id, name, aliases, category, blob_hash, is_animated FROM custom_emoji
         WHERE deleted_at IS NULL ORDER BY coalesce(category, ''), name",
            )
            .map_err(anyhow::Error::from)?;
        let rows = stmt
            .query_map([], |r| {
                let aliases: String = r.get(2)?;
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "name": r.get::<_, String>(1)?,
                    "aliases": serde_json::from_str::<serde_json::Value>(&aliases).unwrap_or_else(|_| json!([])),
                    "category": r.get::<_, Option<String>>(3)?,
                    "blob_hash": r.get::<_, String>(4)?,
                    "is_animated": r.get::<_, bool>(5)?,
                }))
            })
            .map_err(anyhow::Error::from)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(anyhow::Error::from)?;
        Ok(Some(Json(json!({"emoji": rows}))))
    })
    .await
}

pub(super) async fn me(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_reads::me(conn, p)?)))
    })
    .await
}

pub(super) async fn member_one(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| {
            crate::api_reads::member(conn, p, &id)?
                .map(Json)
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "not_found", "no such member".into()))
        })
    })
    .await
}

pub(super) async fn groups_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_reads::groups(conn, p)?)))
    })
    .await
}

pub(super) async fn fields_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_reads::fields(conn, p)?)))
    })
    .await
}

pub(super) async fn states_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_reads::states(conn, p)?)))
    })
    .await
}

pub(super) async fn front_daily(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<crate::api_fronts::DailyQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_fronts::daily(conn, p, &q, now_ms())?)))
    })
    .await
}

pub(super) async fn front_reviews(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<crate::api_fronts::ReviewQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_fronts::reviews(conn, p, &q)?)))
    })
    .await
}

#[derive(Deserialize, Default)]
pub(super) struct Range {
    /// EventSource can't send headers, so the stream (only) also takes `?token=`.
    token: Option<String>,
    /// Stream: which events (`front`, `message`; comma-separated). Default: all you may read.
    events: Option<String>,
    /// Stream: only messages in these channels (ids, comma-separated).
    channels: Option<String>,
}

/// Server-sent events of the caller's own front (`stream` + `read:front`). The first event is the
/// current front, then one per change.
pub(super) async fn stream(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<Range>,
) -> Result<Response, ApiError> {
    use axum::response::sse::{Event, KeepAlive, Sse};
    let (account, first) = s
        .db_task_lazy_write(crate::metrics::current_class(), move |s, writer| -> Result<_, ApiError> {
            let class = crate::metrics::current_class();
            let mut conn = if writer { s.db.write(class) } else { s.db.read(class) };
            let p = {
                // A credential due for its bookkeeping needs the writer; so does a front repair.
                let lazy = match q.token.as_deref() {
                    Some(t) => s.principal_on_read(&conn, t, now_ms())?,
                    None => principal_lazy(s, &mut conn, &headers, writer)?,
                };
                match lazy {
                    Some(p) => p,
                    None if writer => match q.token.as_deref() {
                        Some(t) => s.principal(&mut conn, t, now_ms())?,
                        None => principal(s, &mut conn, &headers)?,
                    },
                    None => return Ok(None),
                }
            };
            let body = || -> Result<_, ApiError> {
                if !p.allows("stream") {
                    return Err(crate::api_data::DataError::Scope("stream").into());
                }
                // each event type needs its read scope; asking for one you can't read is a 403
                let may = |e: &str| match e {
                    "front" => p.allows("read:front"),
                    "message" => p.allows("read:messages"),
                    _ => false,
                };
                let wanted: Vec<String> = match q.events.as_deref() {
                    Some(list) => list.split(',').map(|e| e.trim().to_string()).filter(|e| !e.is_empty()).collect(),
                    None => ["front", "message"].iter().filter(|e| may(e)).map(|e| e.to_string()).collect(),
                };
                if wanted.is_empty() {
                    return Err(crate::api_data::DataError::Scope("read:front").into());
                }
                if let Some(e) = wanted.iter().find(|e| !may(e)) {
                    return Err(match e.as_str() {
                        "front" => crate::api_data::DataError::Scope("read:front"),
                        "message" => crate::api_data::DataError::Scope("read:messages"),
                        other => {
                            crate::api_data::DataError::Bad(format!("unknown event {other:?}; use front or message"))
                        }
                    }
                    .into());
                }
                let first = if wanted.iter().any(|e| e == "front") {
                    let v = crate::api_data::current_front(&conn, &p)?;
                    Some(json!({"type": "front", "at": now_ms(), "front": v["front"], "since": v["since"]}))
                } else {
                    None
                };
                Ok((p.account_id.clone(), (first, wanted)))
            };
            match body() {
                Ok(value) => Ok(Some(value)),
                Err(_) if !writer => Ok(None),
                Err(error) => Err(error),
            }
        })
        .await?;
    let (first, wanted) = first;
    let channels: Option<Vec<String>> =
        q.channels.as_deref().map(|c| c.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect());
    let rx = s.events.subscribe();
    let first = futures_util::stream::iter(
        first.map(|v| Ok::<_, std::convert::Infallible>(Event::default().event("front").data(v.to_string()))),
    );
    let rest = futures_util::stream::unfold(
        (rx, account, wanted, channels),
        |(mut rx, account, wanted, channels)| async move {
            loop {
                match rx.recv().await {
                    Ok((a, v)) if a == account => {
                        let kind = v["type"].as_str().unwrap_or("front").to_string();
                        let in_channel = kind != "message"
                            || channels.as_ref().is_none_or(|c| c.iter().any(|x| v["channel_id"] == x.as_str()));
                        if wanted.contains(&kind) && in_channel {
                            let event = Event::default().event(kind).data(v.to_string());
                            return Some((Ok(event), (rx, account, wanted, channels)));
                        }
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => return None,
                }
            }
        },
    );
    Ok(Sse::new(futures_util::StreamExt::chain(first, rest)).keep_alive(KeepAlive::default()).into_response())
}

/// A transparent "who's fronting" pill for OBS: `/overlay/front?token=chorus_…` (API.md §6).
pub(super) async fn overlay_front() -> Response {
    (
        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
        include_str!("../../../assets/overlay-front.html"),
    )
        .into_response()
}

#[derive(Deserialize)]
pub(super) struct NotificationsQ {
    /// Only what was delivered after this time (ms): a phone without push checking for new ones.
    after: Option<i64>,
}

pub(super) async fn notifications(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<NotificationsQ>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| {
            Ok(Json(crate::notifier::list_for(conn, &me.account_id, Some(&me.device_id), q.after.unwrap_or(0), 100)?))
        })
    })
    .await
}

/// A follower's view of another account: only what has been revealed (NOTIFICATIONS.md §5).
pub(super) async fn account_view(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| {
            crate::notifier::follower_view(conn, &me.account_id, &id)?
                .map(Json)
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "not_found", "you don't follow this account".into()))
        })
    })
    .await
}

/// Friend profiles (D-101): the members of an account this one may open.
pub(super) async fn account_members(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| Ok(Json(crate::profiles::members(conn, &me.account_id, &id)?)))
    })
    .await
}

pub(super) async fn relationship_targets(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| Ok(Json(crate::profiles::targets(conn, &me.account_id)?)))
    })
    .await
}

/// One friend profile: only the parts and fields shared with this account (D-101).
pub(super) async fn account_member(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path((id, member)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| {
            let mut profile = crate::profiles::profile(conn, &me.account_id, &id, &member)?.ok_or_else(|| {
                ApiError(StatusCode::NOT_FOUND, "not_found", "this profile isn't shared with you".into())
            })?;
            // whether this account hears about the member's posts (D-106)
            if me.account_id != id {
                profile["post_alerts"] = json!(crate::post_alerts::status(conn, &me.account_id, &member)?);
            }
            Ok(Json(profile))
        })
    })
    .await
}
