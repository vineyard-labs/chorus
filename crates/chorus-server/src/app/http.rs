//! Router and HTTP handlers.

use super::*;

mod auth;
mod data;
mod follows;
mod integrations;
mod reads;
mod remaps;
mod spaces;

use auth::*;
use data::*;
use follows::*;
use integrations::*;
use reads::*;
use remaps::*;
use spaces::*;

/// Name the lock class of a request by its method and path (the `/api/v1` prefix is stripped by
/// the nesting: paths here start at the route). The sync socket names its own.
async fn classify(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let class = if req.uri().path().starts_with("/blobs") || req.uri().path().contains("/blobs/") {
        Class::Blob
    } else if matches!(*req.method(), axum::http::Method::GET | axum::http::Method::HEAD) {
        Class::RestRead
    } else {
        Class::RestWrite
    };
    crate::metrics::CLASS.scope(class, next.run(req)).await
}

pub fn router(state: AppState) -> Router {
    if let Some(rx) = state.hook_rx.lock().unwrap_or_else(|e| e.into_inner()).take() {
        run_webhooks(state.clone(), rx);
    }
    let api = Router::new()
        .route("/server", get(server_info))
        .route("/auth/invite", post(peek_invite))
        .route("/auth/redeem", post(redeem))
        .route("/auth/challenge", post(challenge))
        .route("/auth/session", post(session))
        .route("/devices/invite", post(device_invite))
        .route("/devices/seal-key", put(seal_key))
        .route("/devices/links", get(device_links))
        .route("/devices/{id}/revoke", post(device_revoke))
        .route("/follows", get(follows_list).post(follow_request))
        .route("/follows/{id}/prefs", put(follow_prefs))
        .route("/follows/{id}/view", get(follow_view))
        .route("/follows/{id}", delete(follow_end))
        .route("/devices/push", put(push_register).delete(push_unregister))
        .route("/devices/push/test", post(push_test))
        .route("/push/vapid", get(push_vapid))
        .route("/android/latest", get(android_latest))
        .route("/notifications", get(notifications))
        .route("/tokens", get(tokens_list).post(tokens_create))
        .route("/tokens/{id}", delete(tokens_revoke))
        .route("/exports/ops.jsonl", get(export_ops))
        .route("/exports/csv/{name}", get(export_csv))
        .route("/exports/account.sqlite", get(export_sqlite))
        .route("/exports", post(export_start))
        .route("/exports/latest", get(export_latest))
        .route("/exports/{id}/download", get(export_download))
        .route("/jobs/{id}", get(job_get).delete(job_delete))
        .route("/admin/health", get(admin_health))
        .route("/metrics", get(metrics_text))
        .route("/admin/reconcile/close", post(admin_reconcile_close))
        .route("/webhooks", get(webhooks_list).post(webhooks_create))
        .route("/webhooks/{id}", put(webhooks_update).delete(webhooks_remove))
        .route("/webhooks/{id}/test", post(webhooks_test))
        .route("/front", get(front_now))
        .route("/front/switches", get(front_switches))
        .route("/front/intervals", get(front_intervals))
        .route("/members", get(members_list))
        .route("/members/{id}", get(member_one))
        .route("/groups", get(groups_list))
        .route("/fields", get(fields_list))
        .route("/states", get(states_list))
        .route("/front/switch", post(front_switch))
        .route("/front/daily", get(front_daily))
        .route("/front/reviews", get(front_reviews))
        .route("/search/messages", get(search_messages))
        .route("/search/posts", get(search_posts))
        .route("/feeds", get(feeds_list))
        .route("/profiles/{id}", get(profile_one))
        .route("/lists", get(lists_list))
        .route("/lists/{id}/timeline", get(list_timeline))
        .route("/feeds/{id}/items", get(feed_items))
        .route("/messages/{id}", get(search_message))
        .route("/messages/{id}/thread", get(message_thread))
        .route("/messages/{id}/revisions", get(message_revisions))
        .route("/spaces/{id}/channels", get(space_channels))
        .route("/channels/{id}/messages", get(channel_messages).post(channel_send))
        .route("/channels/{id}/reads", get(channel_reads))
        .route("/posts", get(posts_list))
        .route("/posts/activity", get(posts_activity))
        .route("/posts/{id}", get(post_one))
        .route("/posts/{id}/revisions", get(post_revisions))
        .route("/relationship-targets", get(relationship_targets))
        .route("/me", get(me))
        .route("/stream", get(stream))
        .route("/spaces", get(spaces_list).post(spaces_create))
        .route("/spaces/{id}/members", post(spaces_add))
        .route("/spaces/{id}/members/me", delete(spaces_leave))
        .route("/spaces/{id}/authors", get(spaces_authors))
        .route("/spaces/{id}/fronts", get(spaces_fronts))
        .route("/emoji", get(emoji_list))
        .route("/accounts/{id}/view", get(account_view))
        .route("/accounts/{id}/members", get(account_members))
        .route("/accounts/{id}/members/{member}", get(account_member))
        .route("/accounts/{id}/members/{member}/alerts", put(alert_request).delete(alert_cancel))
        .route("/accounts/{id}/alerts", get(person_alerts).put(person_alert_request).delete(person_alert_cancel))
        .route("/alerts", get(alerts_incoming))
        .route("/alerts/{member}/{account}", put(alert_approve).delete(alert_decline))
        .route("/remaps/sharing", get(remaps_sharing_list).layer(axum::middleware::map_response(remaps::no_store)))
        .route(
            "/remaps/{id}/sharing",
            put(remaps_sharing_put)
                .delete(remaps_sharing_delete)
                .layer(axum::middleware::map_response(remaps::no_store)),
        )
        .route(
            "/blobs/{hash}",
            get(blobs::get_blob)
                .head(blobs::head_blob)
                .put(blobs::put_blob)
                .layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
        )
        .route("/sync", get(sync_ws))
        .layer(axum::middleware::from_fn_with_state(state.clone(), crate::ratelimit::limit))
        .layer(axum::middleware::from_fn(classify));
    // Chorus Home's setup and settings, for this PC only (home.rs, D-071)
    let api = if state.cfg.server.home { api.merge(crate::home::routes()) } else { api };
    let mut app = Router::new()
        .nest("/api/v1", api)
        .route("/download/android", get(android_download))
        .route("/overlay/front", get(overlay_front))
        .with_state(state.clone());
    if let Some(dir) = state.cfg.server.web_dir.clone() {
        let index = dir.join("index.html");
        let spa = Router::new()
            .fallback_service(
                tower_http::services::ServeDir::new(dir).fallback(tower_http::services::ServeFile::new(index)),
            )
            .layer(axum::middleware::map_response(web_app_headers));
        app = app.fallback_service(spa);
    }
    // outermost, so it also sees the rate limiter's early answers
    app.layer(axum::middleware::from_fn(crate::drain::layer))
}

/// The web app loads nothing from elsewhere: a strict policy keeps an injected script (or a
/// hostile page framing it) from reaching the session it keeps. `wasm-unsafe-eval` is the core.
const WEB_CSP: &str = concat!(
    "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; ",
    "img-src 'self' blob: data:; media-src 'self' blob:; font-src 'self' data:; connect-src 'self'; ",
    "worker-src 'self'; manifest-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; ",
    "frame-ancestors 'self'"
);

async fn web_app_headers(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert(axum::http::header::CONTENT_SECURITY_POLICY, axum::http::HeaderValue::from_static(WEB_CSP));
    h.insert(axum::http::header::X_CONTENT_TYPE_OPTIONS, axum::http::HeaderValue::from_static("nosniff"));
    r
}

// ─── errors ──────────────────────────────────────────────────────────────────

pub struct ApiError(pub StatusCode, pub &'static str, pub String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": {"code": self.1, "message": self.2, "retry": self.0.is_server_error()}})))
            .into_response()
    }
}

impl From<AuthError> for ApiError {
    fn from(e: AuthError) -> Self {
        let (s, c) = match &e {
            AuthError::BadInvite | AuthError::BadRequest(_) | AuthError::BadKey => {
                (StatusCode::BAD_REQUEST, "bad_request")
            }
            AuthError::HandleTaken => (StatusCode::CONFLICT, "conflict"),
            AuthError::BadSignature | AuthError::BadSession => (StatusCode::UNAUTHORIZED, "unauthenticated"),
            AuthError::KeyMismatch => (StatusCode::UNAUTHORIZED, "bad_key"),
            AuthError::UnknownDevice => (StatusCode::FORBIDDEN, "forbidden"),
            AuthError::SignedOut { .. } => (StatusCode::FORBIDDEN, "signed_out"),
            AuthError::Internal(error) => return super::failure::api(error),
        };
        ApiError(s, c, e.to_string())
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(e: rusqlite::Error) -> Self {
        ApiError::from(anyhow::Error::from(e))
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        super::failure::api(&e)
    }
}

// ─── http ────────────────────────────────────────────────────────────────────

pub(super) fn bearer(headers: &axum::http::HeaderMap) -> Result<&str, ApiError> {
    crate::auth::bearer(headers)
        .ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "unauthenticated", "missing session".into()))
}

pub(super) fn who(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
) -> Result<crate::auth::Authed, ApiError> {
    Ok(s.authenticate(conn, bearer(headers)?, now_ms())?)
}

/// [who] for a GET that starts on the Read lane: None when the session is due for its once-a-minute
/// refresh (that writes its expiry and the device's touch), so the caller asks for the writer and
/// authenticates again there rather than promoting its snapshot in place (D2).
pub(super) fn who_lazy(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
    writer: bool,
) -> Result<Option<crate::auth::Authed>, ApiError> {
    if writer {
        return Ok(Some(who(s, conn, headers)?));
    }
    Ok(s.authenticate_on_read(conn, bearer(headers)?, now_ms())?)
}

/// The check every REST write makes (`accounts::write_bar`, the one answer): a suspended account's
/// devices and tokens read and export and write nothing (D-167), and a device below its account's
/// version gate writes nothing (ENCRYPTION §9.1, D-487; IDENTITY §11.2), each with a code an app can
/// recognise. `device` is the calling device, `None` for an API token. The op path has its own
/// answers in `ingest`.
pub(super) fn may_write(conn: &rusqlite::Connection, account: &str, device: Option<&str>) -> Result<(), ApiError> {
    match crate::accounts::write_bar(conn, account, device)? {
        None => Ok(()),
        Some(crate::accounts::Bar::Suspended) => Err(ApiError(
            StatusCode::FORBIDDEN,
            "suspended",
            "this account is suspended: it can read and export, but not write".into(),
        )),
        Some(crate::accounts::Bar::UpgradeRequired(text)) => {
            Err(ApiError(StatusCode::FORBIDDEN, "upgrade_required", text.into()))
        }
    }
}

/// [`who`], then [`may_write`]: for a handler that changes stored state on the account's behalf.
/// Reads keep calling `who`.
pub(super) fn writing(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
) -> Result<crate::auth::Authed, ApiError> {
    let me = who(s, conn, headers)?;
    may_write(conn, &me.account_id, Some(&me.device_id))?;
    Ok(me)
}

/// [`principal`], then [`may_write`] for the device or the token it is.
pub(super) fn writing_principal(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
) -> Result<crate::api_data::Principal, ApiError> {
    let p = principal(s, conn, headers)?;
    may_write(conn, &p.account_id, p.device_id.as_deref())?;
    Ok(p)
}

pub(super) fn principal(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
) -> Result<crate::api_data::Principal, ApiError> {
    Ok(s.principal(conn, bearer(headers)?, now_ms())?)
}

/// [principal] for a GET that starts on the Read lane: None when the request needs the writer
/// (see [Shared::principal_on_read]).
pub(super) fn principal_lazy(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
    writer: bool,
) -> Result<Option<crate::api_data::Principal>, ApiError> {
    if writer {
        return Ok(Some(principal(s, conn, headers)?));
    }
    Ok(s.principal_on_read(conn, bearer(headers)?, now_ms())?)
}

/// The lazy-repair shape of the front, search, feed and stream GETs: read first; when a lazy cache
/// repair (which fails on a read-only snapshot) or a credential's bookkeeping turns out to be
/// needed, ask for the writer and let the same body run again there.
pub(super) fn lazy_repair<T>(
    s: &AppState,
    headers: &axum::http::HeaderMap,
    writer: bool,
    body: impl FnOnce(&db::Guard<'_>, &crate::api_data::Principal) -> Result<T, ApiError>,
) -> Result<Option<T>, ApiError> {
    let class = crate::metrics::current_class();
    let mut conn = if writer { s.db.write(class) } else { s.db.read(class) };
    let Some(p) = principal_lazy(s, &mut conn, headers, writer)? else { return Ok(None) };
    match body(&conn, &p) {
        Ok(value) => Ok(Some(value)),
        // A repair needs the writer: the same body runs again where writing is allowed, and any
        // real error then surfaces there with the same answer.
        Err(_) if !writer => Ok(None),
        Err(error) => Err(error),
    }
}

/// The lazy shape for session-authenticated GETs (D2): read first, and when the session turns out to
/// be due for its refresh, run the same body again on the writer. The body is a pure read, so any
/// error it raises is the answer - unlike [lazy_repair] there is no lazy repair to retry.
pub(super) fn session_repair<T>(
    s: &AppState,
    headers: &axum::http::HeaderMap,
    writer: bool,
    body: impl FnOnce(&db::Guard<'_>, &crate::auth::Authed) -> Result<T, ApiError>,
) -> Result<Option<T>, ApiError> {
    let class = crate::metrics::current_class();
    let mut conn = if writer { s.db.write(class) } else { s.db.read(class) };
    let Some(me) = who_lazy(s, &mut conn, headers, writer)? else { return Ok(None) };
    body(&conn, &me).map(Some)
}

/// Admin endpoints take a signed-in device of an admin account (not API tokens). Returns the
/// admin's account id, for callers that then check whether it may write (D-167).
pub(super) fn require_admin(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
) -> Result<crate::auth::Authed, ApiError> {
    let who = s.authenticate(conn, bearer(headers)?, now_ms())?;
    let is_admin: bool = conn
        .query_row("SELECT is_admin FROM account WHERE id=?1", [&who.account_id], |r| r.get(0))
        .map_err(anyhow::Error::from)?;
    if !is_admin {
        return Err(ApiError(StatusCode::FORBIDDEN, "forbidden", "admin account required".into()));
    }
    Ok(who)
}

/// [require_admin] for a GET that starts on the Read lane (D2): None when the session is due for its
/// once-a-minute refresh, so the caller asks for the writer instead of promoting its snapshot.
pub(super) fn require_admin_lazy(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
    writer: bool,
) -> Result<Option<()>, ApiError> {
    let Some(who) = who_lazy(s, conn, headers, writer)? else { return Ok(None) };
    let is_admin: bool = conn
        .query_row("SELECT is_admin FROM account WHERE id=?1", [&who.account_id], |r| r.get(0))
        .map_err(anyhow::Error::from)?;
    if !is_admin {
        return Err(ApiError(StatusCode::FORBIDDEN, "forbidden", "admin account required".into()));
    }
    Ok(Some(()))
}

pub(super) fn internal(e: &anyhow::Error) -> ApiError {
    super::failure::api(e)
}

pub(super) fn disconnect_device_typing(s: &AppState, conn: &Connection, id: &str, now: i64) {
    let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
    typing::disconnect(conn, &mut peers.by_device, id, now);
    peers.remove(id);
}
