//! Token-or-session data, admin/metrics, export, post, activity, and feed handlers.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;

use super::{
    ApiError, bearer, lazy_repair, may_write, principal, principal_lazy, require_admin, require_admin_lazy,
    writing_principal,
};
use crate::app::{AppState, WorkLane, fan_out};
use crate::metrics::Class;
use crate::{db, now_ms};

impl From<crate::api_data::DataError> for ApiError {
    fn from(e: crate::api_data::DataError) -> Self {
        use crate::api_data::DataError as D;
        let (s, c) = match &e {
            D::Unauthenticated => (StatusCode::UNAUTHORIZED, "unauthenticated"),
            D::Scope(_) => (StatusCode::FORBIDDEN, "forbidden"),
            D::Bad(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            D::Internal(e) => return super::internal(e),
        };
        ApiError(s, c, e.to_string())
    }
}

pub(super) async fn admin_health(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let worker = s.clone();
    let class = crate::metrics::current_class();
    // A read unless the restore window has to be closed (or a credential's bookkeeping is due).
    let mut health = worker
        .clone()
        .db_task_lazy_write(class, move |s, writer| {
            let class = crate::metrics::current_class();
            let mut conn = if writer { s.db.write(class) } else { s.db.read(class) };
            let token = bearer(&headers)?;
            let who = match s.authenticate_on_read(&conn, token, now_ms())? {
                Some(who) => who,
                None if !writer => return Ok(None),
                // on the writer, authenticate again (it refreshes and rechecks there)
                None => s.authenticate(&mut conn, token, now_ms())?,
            };
            let is_admin: bool =
                conn.query_row("SELECT is_admin FROM account WHERE id=?1", [&who.account_id], |r| r.get(0))?;
            if !is_admin {
                return Err(ApiError(StatusCode::FORBIDDEN, "forbidden", "admin account required".into()));
            }
            let connected = s.peers.lock().unwrap_or_else(|e| e.into_inner()).len();
            match crate::health::snapshot_db(&conn, connected) {
                Ok(value) => Ok(Some(value)),
                // closing the restore window is a write: run this again where writing is allowed
                Err(_) if !writer => Ok(None),
                Err(error) => Err(error.into()),
            }
        })
        .await?;
    // The disk part (sizes, last backup, free space) runs with no database guard held, entirely on
    // the blocking pool (`health::snapshot_disk`): none of its syscalls may touch the async worker.
    for (key, value) in crate::health::snapshot_disk(&s.cfg).await?.as_object().cloned().unwrap_or_default() {
        health[key] = value;
    }
    if let Some(url) = &s.cfg.push.ntfy_url {
        let reachable = reqwest::Client::new()
            .head(url)
            .timeout(std::time::Duration::from_secs(2))
            .send()
            .await
            .is_ok_and(|response| response.status().is_success());
        health["ntfy_reachable"] = json!(reachable);
    } else {
        health["ntfy_reachable"] = serde_json::Value::Null;
    }
    Ok(Json(health))
}

/// Aggregate metrics, Prometheus text (OPS.md §7). Off unless `[server] metrics = true`; admin
/// sessions only, like `/admin/health`. Numbers only: no account, device or scope appears.
pub(super) async fn metrics_text(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ApiError> {
    if !s.cfg.server.metrics {
        return Err(ApiError(StatusCode::NOT_FOUND, "not_found", "no such route".into()));
    }
    // Neither lock is taken on the async worker: the count and the rest of /metrics run on the
    // blocking lane (B1). A `/metrics` scrape during a cold digest refold must not stall the only
    // async worker, and `fan_out` holds the peers lock across SQL for a while.
    let sockets: Vec<_> = s.queues.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
    // Counting a large op log belongs on the blocking pool, like the existing export reads.
    let live = s
        .clone()
        .db_task_lazy_write(Class::Other, move |_, writer| -> Result<Option<crate::metrics::Live>, ApiError> {
            let peers = s.peers.lock().unwrap_or_else(|e| e.into_inner()).len();
            let mut conn = if writer { s.db.write(Class::Other) } else { s.db.read(Class::Other) };
            if require_admin_lazy(&s, &mut conn, &headers, writer)?.is_none() {
                return Ok(None);
            }
            let size = |p: std::path::PathBuf| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            let db_path = s.cfg.db_path();
            Ok(Some(crate::metrics::Live {
                peers,
                queue_max: sockets.iter().map(|q| q.queued_ops()).max().unwrap_or(0),
                queue_bytes: sockets.iter().map(|q| q.queued_bytes()).sum(),
                queue_ops: sockets.iter().map(|q| q.queued_ops()).sum(),
                snapshot_oldest_ms: s.db.oldest_snapshot_ms(),
                spool_permits: s.spools.permits_in_use(),
                spool_files: s.spools.get().0,
                spool_bytes: s.spools.get().1,
                db_bytes: size(db_path.clone()),
                wal_bytes: size(db_path.with_extension("db-wal")),
                op_count: crate::oplog::applied_count(&conn).map_err(ApiError::from)?,
                disk: crate::disk::report(&s.cfg),
                disk_free: crate::export_job::free_space(&s.cfg.server.data_dir),
            }))
        })
        .await?;
    let body = crate::metrics::render(&live);
    Ok(([(axum::http::header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")], body).into_response())
}

/// Close the restore window now (`chorus-server reconcile-close`; SYNC.md §7.3, D-067).
pub(super) async fn admin_reconcile_close(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let admin = require_admin(&s, &mut conn, &headers)?;
        may_write(&conn, &admin.account_id, Some(&admin.device_id))?;
        crate::reconcile::close(&conn)?;
        tracing::info!("restore window closed from the admin view");
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

pub(super) async fn export_ops(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ApiError> {
    let account = s
        .db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
            lazy_repair(s, &headers, writer, |_, p| {
                if !p.allows("export") {
                    return Err(crate::api_data::DataError::Scope("export").into());
                }
                Ok(p.account_id.clone())
            })
        })
        .await?;
    let path = s.cfg.db_path();
    let export_slot = s.export_slots.clone().acquire_owned().await.map_err(anyhow::Error::from)?;
    let bytes = tokio::task::spawn_blocking(move || {
        let _slot = export_slot;
        let reader = crate::exports::read_snapshot(&path)?;
        crate::exports::ops_jsonl(&reader, &account)
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "application/x-ndjson"),
            (axum::http::header::CONTENT_DISPOSITION, "attachment; filename=\"ops.jsonl\""),
        ],
        bytes,
    )
        .into_response())
}

pub(super) async fn export_csv(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let account = s
        .db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
            lazy_repair(s, &headers, writer, |_, p| {
                if !p.allows("export") {
                    return Err(crate::api_data::DataError::Scope("export").into());
                }
                Ok(p.account_id.clone())
            })
        })
        .await?;
    let path = s.cfg.db_path();
    let csv_name = name.clone();
    let export_slot = s.export_slots.clone().acquire_owned().await.map_err(anyhow::Error::from)?;
    let bytes = tokio::task::spawn_blocking(move || {
        let _slot = export_slot;
        let reader = crate::exports::read_snapshot(&path)?;
        crate::exports::csv(&reader, &account, &csv_name)
    })
    .await
    .map_err(anyhow::Error::from)??
    .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "not_found", "unknown CSV export".into()))?;
    let mut response = bytes.into_response();
    response
        .headers_mut()
        .insert(axum::http::header::CONTENT_TYPE, axum::http::HeaderValue::from_static("text/csv; charset=utf-8"));
    response.headers_mut().insert(
        axum::http::header::CONTENT_DISPOSITION,
        axum::http::HeaderValue::from_str(&format!("attachment; filename=\"{name}.csv\""))
            .map_err(anyhow::Error::from)?,
    );
    Ok(response)
}

#[derive(Deserialize)]
pub(super) struct ExportStart {
    kind: String,
}

/// `POST /exports {kind: "full"}`: build the export bundle in the background (export_job.rs).
pub(super) async fn export_start(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(b): Json<ExportStart>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    if b.kind != "full" {
        return Err(ApiError(StatusCode::BAD_REQUEST, "bad_request", "kind must be \"full\"".into()));
    }
    let (id, account) = s
        .db_task(crate::metrics::current_class(), WorkLane::Write, move |s| -> Result<_, ApiError> {
            Ok({
                let mut conn = s.db.write(crate::metrics::current_class());
                let p = principal(&s, &mut conn, &headers)?;
                if !p.allows("export") {
                    return Err(crate::api_data::DataError::Scope("export").into());
                }
                match crate::export_job::create(&conn, &p.account_id, now_ms())? {
                    crate::export_job::Created::New(id) => (id, p.account_id),
                    crate::export_job::Created::Busy(_) => {
                        let message = "an export is already being prepared for this account".to_string();
                        return Err(ApiError(StatusCode::CONFLICT, "conflict", message));
                    }
                }
            })
        })
        .await??;
    let st = s.clone();
    let job = id.clone();
    tokio::spawn(async move {
        let Ok(_slot) = st.export_slots.clone().acquire_owned().await else { return };
        let worker = st.clone();
        let jid = job.clone();
        let built = tokio::task::spawn_blocking(move || {
            let reader = crate::exports::read_snapshot(&worker.cfg.db_path())?;
            let mut progress = |p: &crate::export_job::Progress| {
                crate::export_job::report(&worker.db.write(crate::metrics::current_class()), &jid, p).unwrap_or(false)
            };
            crate::export_job::build(&worker.cfg, &reader, &jid, &account, now_ms(), &mut progress)
        })
        .await;
        let outcome = match built {
            Ok(Ok(done)) => Ok(done),
            Ok(Err(e)) => Err(e.to_string()),
            Err(e) => Err(format!("the export stopped: {e}")),
        };
        if let Err(e) = &outcome {
            tracing::warn!(job = %job, error = %e, "export failed");
        }
        let completed_job = job.clone();
        if let Err(e) = st
            .db_task(Class::Other, WorkLane::Write, move |s| {
                crate::export_job::finish(&s.db.write(Class::Other), &completed_job, outcome, now_ms())
            })
            .await
            .and_then(|r| r.map_err(anyhow::Error::from))
        {
            tracing::error!(job = %job, error = %e, "export: can't record the outcome");
        }
    });
    Ok((StatusCode::ACCEPTED, Json(json!({"id": id}))))
}

/// The account's latest export job (the web page picks up where it was), or 204.
pub(super) async fn export_latest(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| {
            if !p.allows("export") {
                return Err(crate::api_data::DataError::Scope("export").into());
            }
            Ok(match crate::export_job::latest(conn, &p.account_id)? {
                Some(v) => Json(v).into_response(),
                None => StatusCode::NO_CONTENT.into_response(),
            })
        })
    })
    .await
}

pub(super) async fn job_get(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| {
            if !p.allows("export") {
                return Err(crate::api_data::DataError::Scope("export").into());
            }
            crate::export_job::view(conn, &p.account_id, &id)?
                .map(Json)
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "not_found", "no such job".into()))
        })
    })
    .await
}

/// Cancel a job, or delete its finished file now.
pub(super) async fn job_delete(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let p = principal(&s, &mut conn, &headers)?;
        if !p.allows("export") {
            return Err(crate::api_data::DataError::Scope("export").into());
        }
        if crate::export_job::cancel(&conn, &s.cfg, &p.account_id, &id, now_ms())? {
            Ok(StatusCode::NO_CONTENT)
        } else {
            Err(ApiError(StatusCode::NOT_FOUND, "not_found", "no such job".into()))
        }
    })
    .await?
}

#[derive(Deserialize)]
pub(super) struct DownloadKey {
    #[serde(default)]
    key: String,
}

/// The finished zip, streamed from disk, with Range so a phone can resume. The URL's key is
/// the credential (no Authorization header: browsers download it natively).
pub(super) async fn export_download(
    State(s): State<AppState>,
    Path(id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<DownloadKey>,
    headers: axum::http::HeaderMap,
) -> Response {
    use axum::http::{HeaderValue, header};
    let job = id.clone();
    let found = s
        .db_task(crate::metrics::current_class(), WorkLane::Read, move |s| {
            crate::export_job::download(&s.db.read(crate::metrics::current_class()), &s.cfg, &job, &q.key)
                .map_err(anyhow::Error::from)
        })
        .await
        .unwrap_or_else(Err);
    let Ok(Some((path, name))) = found else {
        return ApiError(StatusCode::NOT_FOUND, "not_found", "no such export (or it has expired)".into())
            .into_response();
    };
    let Ok(file) = tokio::fs::File::open(&path).await else {
        return ApiError(StatusCode::NOT_FOUND, "not_found", "no such export (or it has expired)".into())
            .into_response();
    };
    let size = match file.metadata().await {
        Ok(m) => m.len(),
        Err(e) => return ApiError::from(anyhow::Error::from(e)).into_response(),
    };
    let range = match crate::blobs::read_range(&headers, size) {
        Ok(r) => r,
        Err(e) => return e.into_response(),
    };
    let (start, end) = range.unwrap_or((0, size.saturating_sub(1)));
    let whole_tail = end + 1 == size; // this response runs to the end of the file
    let mut file = file;
    if start > 0 {
        use tokio::io::AsyncSeekExt;
        if let Err(e) = file.seek(std::io::SeekFrom::Start(start)).await {
            return ApiError::from(anyhow::Error::from(e)).into_response();
        }
    }
    let length = if size == 0 { 0 } else { end - start + 1 };
    let st = s.clone();
    let job = id.clone();
    // read in 256 KiB chunks; reaching the end of the file counts as a complete download
    let body = futures_util::stream::unfold((file, length), move |(mut file, left)| {
        let st = st.clone();
        let job = job.clone();
        async move {
            use tokio::io::AsyncReadExt;
            if left == 0 {
                return None;
            }
            let mut buf = vec![0u8; left.min(256 * 1024) as usize];
            match file.read_exact(&mut buf).await {
                Ok(_) => {
                    let left = left - buf.len() as u64;
                    if left == 0 && whole_tail {
                        let _ = st
                            .db_task(Class::Other, WorkLane::Write, move |s| {
                                crate::export_job::downloaded(&s.db.write(Class::Other), &job, now_ms())
                            })
                            .await;
                    }
                    Some((Ok::<_, std::io::Error>(axum::body::Bytes::from(buf)), (file, left)))
                }
                Err(e) => Some((Err(e), (file, 0))),
            }
        }
    });
    let mut response = axum::body::Body::from_stream(body).into_response();
    *response.status_mut() = if range.is_some() { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK };
    let h = response.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{}\"", name.replace('"', ""))) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    if range.is_some()
        && let Ok(v) = HeaderValue::from_str(&format!("bytes {start}-{end}/{size}"))
    {
        h.insert(header::CONTENT_RANGE, v);
    }
    response
}

pub(super) async fn export_sqlite(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ApiError> {
    let account = s
        .db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
            lazy_repair(s, &headers, writer, |_, p| {
                if !p.allows("export") {
                    return Err(crate::api_data::DataError::Scope("export").into());
                }
                Ok(p.account_id.clone())
            })
        })
        .await?;
    let path = s.cfg.db_path();
    let work_dir = s.cfg.server.data_dir.join("export-work");
    let export_slot = s.export_slots.clone().acquire_owned().await.map_err(anyhow::Error::from)?;
    let bytes = tokio::task::spawn_blocking(move || {
        let _slot = export_slot;
        let reader = crate::exports::read_snapshot(&path)?;
        crate::exports::sqlite_copy(&reader, &account, &work_dir)
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "application/vnd.sqlite3"),
            (axum::http::header::CONTENT_DISPOSITION, "attachment; filename=\"account.sqlite\""),
        ],
        bytes,
    )
        .into_response())
}

#[derive(Deserialize)]
pub(super) struct TokenIn {
    name: String,
    scopes: Vec<String>,
}

pub(super) async fn tokens_create(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(b): Json<TokenIn>,
) -> Result<Response, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let p = writing_principal(&s, &mut conn, &headers)?;
        let v = crate::api_data::create_token(&conn, &p, &b.name, &b.scopes, now_ms())?;
        Ok((StatusCode::CREATED, Json(v)).into_response())
    })
    .await?
}

pub(super) async fn tokens_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_data::list_tokens(conn, p)?)))
    })
    .await
}

pub(super) async fn tokens_revoke(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let p = principal(&s, &mut conn, &headers)?;
        crate::api_data::revoke_token(&conn, &p, &id, now_ms())?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

pub(super) async fn front_now(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        // fronts::current may repair a stale named-front projection: read first, escalate if so.
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_data::current_front(conn, p)?)))
    })
    .await
}

pub(super) async fn front_switches(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<crate::api_fronts::SwitchQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_fronts::switches(conn, p, &q)?)))
    })
    .await
}

pub(super) async fn front_intervals(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<crate::api_fronts::IntervalQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_fronts::intervals(conn, p, &q)?)))
    })
    .await
}

pub(super) async fn members_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_data::members(conn, p)?)))
    })
    .await
}

pub(super) async fn search_messages(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<crate::search::MessageQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::search::messages(conn, p, &q)?)))
    })
    .await
}

pub(super) async fn search_posts(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<crate::posts::PostSearch>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::posts::search(conn, p, &q)?)))
    })
    .await
}

/// Your feeds and the ones shared with you (feeds.rs, SPEC §6.4).
pub(super) async fn feeds_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::feeds::list(conn, p)?)))
    })
    .await
}

pub(super) async fn feed_items(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<crate::feeds::ItemsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| {
            crate::feeds::items(conn, p, &id, &q)?.map(Json).ok_or_else(|| not_found("feed"))
        })
    })
    .await
}

pub(super) async fn search_message(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| {
            let message = crate::search::message_by_id(conn, p, &id)?
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "not_found", "message unavailable".into()))?;
            Ok(Json(message))
        })
    })
    .await
}

pub(super) fn not_found(what: &str) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "not_found", format!("{what} unavailable"))
}

pub(super) async fn space_channels(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| {
            Ok(Json(crate::messages::channels(conn, p, &id)?.ok_or_else(|| not_found("space"))?))
        })
    })
    .await
}

pub(super) async fn channel_messages(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<crate::messages::Page>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| {
            Ok(Json(crate::messages::list(conn, p, &id, &q)?.ok_or_else(|| not_found("channel"))?))
        })
    })
    .await
}

/// Other accounts' reads of our messages (D-131): only when both accounts opted in, never cached.
pub(super) async fn channel_reads(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| {
            let body = crate::receipts::reads(conn, p, &id)?.ok_or_else(|| not_found("channel"))?;
            Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], Json(body)).into_response())
        })
    })
    .await
}

pub(super) async fn message_thread(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<crate::messages::Page>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| {
            Ok(Json(crate::messages::thread(conn, p, &id, &q)?.ok_or_else(|| not_found("message"))?))
        })
    })
    .await
}

pub(super) async fn message_revisions(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| {
            Ok(Json(crate::messages::revisions(conn, p, &id)?.ok_or_else(|| not_found("message"))?))
        })
    })
    .await
}

pub(super) async fn channel_send(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<crate::messages::MessageIn>,
) -> Result<Response, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let p = writing_principal(&s, &mut conn, &headers)?;
        let o = crate::messages::send(&conn, &p, &id, &b, now_ms())?.ok_or_else(|| not_found("channel"))?;
        fan_out(&s, &conn, std::slice::from_ref(&o), None)?;
        let message = crate::messages::one(&conn, &p, o.entity().unwrap_or_default())?;
        Ok((StatusCode::CREATED, Json(json!({"message_id": o.entity_id, "op_id": o.id, "message": message})))
            .into_response())
    })
    .await?
}

/// Posts are account-scoped data with an explicit audience: a device can read the cross-account
/// view, an API token (with `read:posts`) only its own account's. This is [principal_lazy] for those
/// GETs - None when the request needs the writer (a due session refresh, or an API token, which
/// records its use on every call - D2) - and the scope is checked on whichever pass answered.
pub(super) fn posts_principal_lazy(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
    writer: bool,
) -> Result<Option<crate::api_data::Principal>, ApiError> {
    let Some(p) = principal_lazy(s, conn, headers, writer)? else { return Ok(None) };
    if !p.allows("read:posts") {
        return Err(crate::api_data::DataError::Scope("read:posts").into());
    }
    Ok(Some(p))
}

/// [lazy_repair] for the posts GETs, whose principal also carries the `read:posts` scope.
pub(super) fn posts_repair<T>(
    s: &AppState,
    headers: &axum::http::HeaderMap,
    writer: bool,
    body: impl FnOnce(&db::Guard<'_>, &crate::api_data::Principal) -> Result<T, ApiError>,
) -> Result<Option<T>, ApiError> {
    let class = crate::metrics::current_class();
    let mut conn = if writer { s.db.write(class) } else { s.db.read(class) };
    let Some(p) = posts_principal_lazy(s, &mut conn, headers, writer)? else { return Ok(None) };
    match body(&conn, &p) {
        Ok(value) => Ok(Some(value)),
        // a read that needs the writer (a projection repair) runs again where writing is allowed
        Err(_) if !writer => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) async fn posts_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<crate::posts::PostQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        posts_repair(s, &headers, writer, |conn, p| {
            if !p.is_device() && q.account.as_deref().is_some_and(|a| a != p.account_id) {
                return Ok(Json(json!({"items": []})));
            }
            // The token's own account is the only one it may list; a device keeps the query as sent.
            let q = crate::posts::PostQuery {
                author: q.author.clone(),
                kind: q.kind.clone(),
                before: q.before,
                limit: q.limit,
                account: if p.is_device() { q.account.clone() } else { Some(p.account_id.clone()) },
            };
            Ok(Json(crate::posts::list(conn, &p.account_id, &q)?))
        })
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct ActivityQuery {
    before: Option<i64>,
    limit: Option<usize>,
}

/// `GET /posts/activity` (D-127): other accounts' replies, quotes, reposts and reactions on this
/// account's posts. Devices only: an API token reads only its own account's posts.
pub(super) async fn posts_activity(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<ActivityQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        posts_repair(s, &headers, writer, |conn, p| {
            if !p.is_device() {
                return Ok(Json(json!({"items": [], "reply_counts": {}, "reactions": {}})));
            }
            Ok(Json(crate::posts::activity(conn, &p.account_id, q.before, q.limit.unwrap_or(50))?))
        })
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct PostDetailQuery {
    depth: Option<usize>,
}

pub(super) async fn post_one(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<PostDetailQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        posts_repair(s, &headers, writer, |conn, p| {
            let own_only = !p.is_device();
            let mut item = crate::posts::one(conn, &p.account_id, &id)?
                .filter(|item| !own_only || item["account_id"].as_str() == Some(p.account_id.as_str()))
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "not_found", "post unavailable".into()))?;
            let mut replies = crate::posts::replies(conn, &p.account_id, &id, q.depth.unwrap_or(1).min(3))?;
            if own_only {
                own_replies(&mut replies, &p.account_id);
            }
            // the thread view's context above a reply, under the same read rule (API.md §3)
            let mut ancestors = crate::posts::ancestors(conn, &p.account_id, &item)?;
            if own_only {
                // the chain ends at the first parent from another account, as own replies do
                let own = |a: &serde_json::Value| a["account_id"].as_str() == Some(p.account_id.as_str());
                let keep = ancestors.iter().rev().take_while(|a| own(a)).count();
                ancestors.drain(..ancestors.len() - keep);
                set_own_counts(&mut replies);
                item["reply_count"] = json!(replies.len());
            } else {
                item["reply_count"] = json!(crate::posts::reply_count(conn, &p.account_id, &id)?);
            }
            let mut quotes = crate::posts::quotes(conn, &p.account_id, &id)?;
            if own_only {
                quotes.retain(|q| q["account_id"].as_str() == Some(p.account_id.as_str()));
            }
            // every post the thread shows brings what it quotes, under the same read rule
            let viewer = p.account_id.as_str();
            let quoted = |post: &mut serde_json::Value| -> anyhow::Result<()> {
                crate::posts::attach_quoted(conn, viewer, post)?;
                if own_only && post["quoted"]["account_id"].as_str().is_some_and(|a| a != viewer) {
                    post.as_object_mut().map(|o| o.remove("quoted"));
                }
                Ok(())
            };
            quoted(&mut item)?;
            for post in ancestors.iter_mut().chain(replies.iter_mut()).chain(quotes.iter_mut()) {
                quoted(post)?;
            }
            item["replies"] = json!(replies);
            item["ancestors"] = json!(ancestors);
            item["quotes"] = json!(quotes);
            Ok(Json(item))
        })
    })
    .await
}

/// `GET /posts/{id}/revisions`: an edited post's earlier versions, same read rule as the post.
pub(super) async fn post_revisions(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        posts_repair(s, &headers, writer, |conn, p| {
            let own_only = !p.is_device();
            let item = crate::posts::one(conn, &p.account_id, &id)?
                .filter(|item| !own_only || item["account_id"].as_str() == Some(p.account_id.as_str()))
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "not_found", "post unavailable".into()))?;
            Ok(Json(crate::messages::post_revisions(conn, &item)?))
        })
    })
    .await
}

/// API tokens read only their own account's posts: drop other accounts' replies (and theirs).
/// An own-only view counts only the replies it shows (deeper levels keep the server's count).
pub(super) fn set_own_counts(replies: &mut [serde_json::Value]) {
    for r in replies.iter_mut() {
        if let Some(n) = r.get("replies").and_then(|v| v.as_array()).filter(|a| !a.is_empty()).map(Vec::len) {
            r["reply_count"] = json!(n);
        }
        if let Some(inner) = r.get_mut("replies").and_then(|v| v.as_array_mut()) {
            set_own_counts(inner);
        }
    }
}

pub(super) fn own_replies(replies: &mut Vec<serde_json::Value>, account: &str) {
    replies.retain(|r| r["account_id"].as_str() == Some(account));
    for r in replies.iter_mut() {
        if let Some(inner) = r.get_mut("replies").and_then(|v| v.as_array_mut()) {
            own_replies(inner, account);
        }
    }
}

pub(super) async fn profile_one(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| {
            crate::api_journal::profile(conn, p, &id)?.map(Json).ok_or_else(|| not_found("member"))
        })
    })
    .await
}

pub(super) async fn lists_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_journal::lists(conn, p)?)))
    })
    .await
}

pub(super) async fn list_timeline(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<crate::api_journal::TimelineQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| {
            crate::api_journal::list_timeline(conn, p, &id, &q)?.map(Json).ok_or_else(|| not_found("list"))
        })
    })
    .await
}

/// Log a switch from a script, NFC tag or Tasker (`write:front`, api_writes.rs).
pub(super) async fn front_switch(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(b): Json<crate::api_writes::SwitchIn>,
) -> Result<Response, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let p = writing_principal(&s, &mut conn, &headers)?;
        let o = crate::api_writes::switch(&conn, &p, &b, now_ms())?;
        fan_out(&s, &conn, std::slice::from_ref(&o), None)?;
        let mut v = json!({"switch_id": o.entity_id, "op_id": o.id, "occurred_at": o.occurred_at});
        if p.allows("read:front") {
            v["front"] = crate::api_data::current_front(&conn, &p)?["front"].take();
        }
        Ok((StatusCode::CREATED, Json(v)).into_response())
    })
    .await?
}
