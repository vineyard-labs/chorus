//! Router and HTTP handlers.

use super::*;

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
            AuthError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        };
        if matches!(e, AuthError::Internal(_)) {
            tracing::error!(error = %e, "internal error");
        }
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
        tracing::error!(error = %e, "internal error");
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error".into())
    }
}

// ─── http ────────────────────────────────────────────────────────────────────

async fn server_info(State(s): State<AppState>) -> Json<serde_json::Value> {
    // Chorus Home phones pin the home certificate (tls.rs): reading or creating it is file IO, so it
    // happens off the async worker once — the certificate does not change while the server runs.
    // Keyed by the data directory, because a test process can serve several instances.
    static PIN: std::sync::Mutex<Option<(std::path::PathBuf, Option<String>)>> = std::sync::Mutex::new(None);
    let mut pin = None;
    if s.cfg.server.lan_listen.is_some() {
        let dir = s.cfg.server.data_dir.clone();
        let cached =
            PIN.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(at, _)| *at == dir).map(|(_, p)| p.clone());
        pin = match cached {
            Some(pin) => pin,
            None => {
                let known = dir.clone();
                let value =
                    tokio::task::spawn_blocking(move || crate::tls::load_or_create(&known).ok().map(|id| id.pin))
                        .await
                        .unwrap_or(None);
                *PIN.lock().unwrap_or_else(|e| e.into_inner()) = Some((dir, value.clone()));
                value
            }
        };
    }
    Json(json!({
        "name": "Chorus",
        "version": env!("CARGO_PKG_VERSION"),
        "core": chorus_core::api::version(),
        "instance_id": s.instance_id,
        "core_min": "0.1.0",
        // "fcm": phones may register an FCM token as their push endpoint (fcm.rs)
        "capabilities": if crate::fcm::get().is_some() { json!(["channel_images", "fcm"]) } else { json!(["channel_images"]) },
        "tls_pin": pin,
    }))
}

#[derive(Deserialize)]
struct RedeemIn {
    code: String,
    device: auth::DeviceIn,
    #[serde(default)]
    account: Option<auth::AccountIn>,
}

async fn redeem(State(s): State<AppState>, Json(b): Json<RedeemIn>) -> Result<Response, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let e = {
            let mut conn = s.db.write(crate::metrics::current_class());
            auth::redeem(&mut conn, &b.code, &b.device, b.account.as_ref(), now_ms(), s.session_ttl())?
        };
        Ok((StatusCode::CREATED, Json(e)).into_response())
    })
    .await?
}

#[derive(Deserialize)]
struct PeekIn {
    code: String,
}

/// What an invite is for, before using it (D-093): onboarding asks "system or just you?" only for
/// new accounts. Under the sign-in rate limit, like redeeming.
async fn peek_invite(State(s): State<AppState>, Json(b): Json<PeekIn>) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Read, move |s| {
        let peek = auth::peek_invite(&s.db.read(crate::metrics::current_class()), &b.code, now_ms())?;
        let mut out = json!({ "kind": peek.kind });
        // a device link names its account (D-153), so a signed-out device can tell it is its own
        if let Some(account) = peek.account_id {
            out["account_id"] = json!(account);
        }
        Ok(Json(out))
    })
    .await?
}

#[derive(Deserialize)]
struct ChallengeIn {
    device_id: String,
}

async fn challenge(State(s): State<AppState>, Json(b): Json<ChallengeIn>) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let nonce = auth::challenge(&s.db.write(crate::metrics::current_class()), &b.device_id, now_ms())?;
        Ok(Json(json!({"nonce": nonce, "instance_id": s.instance_id})))
    })
    .await?
}

#[derive(Deserialize)]
struct SessionIn {
    device_id: String,
    nonce: String,
    signature: String,
}

async fn session(State(s): State<AppState>, Json(b): Json<SessionIn>) -> Result<Response, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let ttl = s.session_ttl();
        let now = now_ms();
        let conn = s.db.write(crate::metrics::current_class());
        let token = match auth::verify(&conn, &b.device_id, &b.nonce, &b.signature, &s.instance_id, now, ttl) {
            Ok(token) => token,
            // D-152: the error, plus when it was signed out and when it erases its copy
            Err(e @ AuthError::SignedOut { at, wipe_at }) => {
                let body = json!({
                    "error": {"code": "signed_out", "message": e.to_string(), "retry": false},
                    "signed_out": {"at": at, "wipe_at": wipe_at},
                });
                return Ok((StatusCode::FORBIDDEN, Json(body)).into_response());
            }
            Err(e) => return Err(e.into()),
        };
        // D-152/D-167 (G5): an enrolled device of a suspended account signs in as usual — a long
        // suspension outlives its session, and the account still reads and exports — and learns of
        // the suspension here, after proving it holds the device's key. Every write is refused
        // (`suspended`) until the operator resumes it.
        let (is_admin, account_id): (bool, String) = conn
            .query_row(
                "SELECT a.is_admin, a.id FROM account a JOIN device d ON d.account_id = a.id WHERE d.id = ?1",
                [&b.device_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(anyhow::Error::from)?;
        let suspended = crate::accounts::suspended(&conn, &account_id)?;
        Ok(Json(json!({
            "session": token,
            "expires_at": now + ttl,
            "is_admin": is_admin,
            "suspended": suspended,
        }))
        .into_response())
    })
    .await?
}

fn bearer(headers: &axum::http::HeaderMap) -> Result<&str, ApiError> {
    crate::auth::bearer(headers)
        .ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "unauthenticated", "missing session".into()))
}

/// Server-wide active emoji for clients and integrations that do not read the sync log.
async fn emoji_list(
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

/// A key-record refusal over HTTP (E2a): `conflict` is 409, `forbidden` 403, the rest 400.
fn key_refused(r: crate::keys::Refused) -> ApiError {
    let status = match r.code {
        "conflict" => StatusCode::CONFLICT,
        "forbidden" => StatusCode::FORBIDDEN,
        "internal" => return ApiError::from(anyhow::anyhow!(r.message)),
        _ => StatusCode::BAD_REQUEST,
    };
    ApiError(status, r.code, r.message)
}

/// `PUT /devices/seal-key` (ENCRYPTION §4.1, API.md §2.1): register the calling device's seal key,
/// or add or replace its approval tag beside the same key. A suspended account registers nothing.
async fn seal_key(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        // §4.9 "Algorithm checks": an HTTP call with no gate (a device registers its seal key
        // before it states `seal1`); a suspension still stops it
        let me = who(&s, &mut conn, &headers)?;
        may_write(&conn, &me.account_id, None)?;
        let v: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "bad_request", "the body must be JSON".into()))?;
        let public_key: String =
            conn.query_row("SELECT public_key FROM device WHERE id = ?1", [&me.device_id], |r| r.get(0))?;
        crate::keys::register_seal(&conn, &me.device_id, &public_key, &v).map_err(key_refused)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

/// `GET /devices/links` (ENCRYPTION §5.2 step 6, API.md §2.1): the state of each Link the asking
/// account made.
async fn device_links(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = who(&s, &mut conn, &headers)?;
        Ok(Json(json!({"items": crate::keys::links(&conn, &me.account_id, now_ms())?})))
    })
    .await?
}

/// A one-use, 1-day invite that links another device to the caller's account (API.md §2.1). An
/// optional `{link, link_kid}` body keeps the device's Link with it (ENCRYPTION §5.2).
async fn device_invite(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let now = now_ms();
        let mut conn = s.db.write(crate::metrics::current_class());
        // the caller first: an unauthenticated request is 401 whatever its body (`early_answer`)
        let who = s.authenticate(&mut conn, bearer(&headers)?, now)?;
        may_write(&conn, &who.account_id, Some(&who.device_id))?;
        let link = crate::keys::parse_link(&body).map_err(key_refused)?;
        let code = auth::create_invite(
            &conn,
            auth::InviteKind::Device,
            Some(&who.account_id),
            &who.device_id,
            86_400_000,
            1,
            now,
        )?;
        if let Some((link, link_kid)) = &link {
            crate::keys::add_link(&conn, &auth::hash(&code), &who.account_id, link, link_kid, now)?;
        }
        let url = format!("{}/i/{code}", s.cfg.server.public_url.trim_end_matches('/'));
        // Chorus Home: phones join over the home wifi, pinning this server's certificate (tls.rs)
        let lan_url = crate::tls::home_invite(&s.cfg, &code);
        // scan with the other device's camera instead of copying the link across (qr.rs)
        let qr_svg = crate::qr::encode(lan_url.as_deref().unwrap_or(&url)).map(|q| q.svg());
        Ok(Json(
            json!({"code": code, "url": url, "lan_url": lan_url, "qr_svg": qr_svg, "expires_at": now + 86_400_000}),
        ))
    })
    .await?
}

/// The body of [`device_revoke`], inside its transaction: authenticate, check the device is the
/// caller's (a signed-out one too: D-352's repeat answers 204, a stranger's is 404 either way), and
/// revoke it. The first successful request fixes the revocation time and the wipe choice, with the
/// session invalidation; a repeat - a lost reply retried with either choice - changes neither.
fn revoke_owned_device(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
    id: &str,
    wipe: bool,
) -> Result<(), ApiError> {
    let me = who(s, conn, headers)?;
    if id == me.device_id {
        return Err(ApiError(StatusCode::BAD_REQUEST, "bad_request", "this is the device you're using".into()));
    }
    let owner: Option<String> = rusqlite::OptionalExtension::optional(conn.query_row(
        "SELECT account_id FROM device WHERE id = ?1",
        [id],
        |r| r.get(0),
    ))
    .map_err(anyhow::Error::from)?;
    if owner.as_deref() != Some(me.account_id.as_str()) {
        return Err(ApiError(StatusCode::NOT_FOUND, "not_found", "no such device".into()));
    }
    auth::revoke_device(conn, id, now_ms(), wipe)?;
    Ok(())
}

/// Sign out another device of the same account (a lost phone): its sessions end, its socket is
/// dropped from the fan-out and closed on its next frame, and it can't renew.
async fn device_revoke(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        // optional `{"wipe": true}`: the device erases its copy at once instead of after two days (D-152)
        #[derive(Deserialize, Default)]
        struct RevokeIn {
            #[serde(default)]
            wipe: bool,
        }
        let RevokeIn { wipe } = if body.iter().all(u8::is_ascii_whitespace) {
            RevokeIn::default()
        } else {
            serde_json::from_slice(&body)
                .map_err(|e| ApiError(StatusCode::BAD_REQUEST, "bad_request", e.to_string()))?
        };
        let mut conn = s.db.write(crate::metrics::current_class());
        // D-352: who asks, whose device it is and the revocation are one IMMEDIATE transaction. The
        // operator CLI writes through its own SQLite connection, so a lookup outside it could see a
        // device that is deleted (or a session that is revoked) before the update runs - and the
        // handler would answer 204 for a revocation that matched nothing (review round 2, Sol-8).
        conn.execute_batch("BEGIN IMMEDIATE").map_err(anyhow::Error::from)?;
        let decided = revoke_owned_device(&s, &mut conn, &headers, &id, wipe)
            .and_then(|()| conn.execute_batch("COMMIT").map_err(|e| ApiError::from(anyhow::Error::from(e))));
        if decided.is_err() {
            // a refusal, or a commit that failed: the writer must not be left inside the transaction
            let _ = conn.execute_batch("ROLLBACK");
        }
        decided?;
        let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
        typing::disconnect(&conn, &mut peers.by_device, &id, now_ms());
        peers.remove(&id);
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

// ─── follows (API.md §3) ────────────────────────────────────────────────────

impl From<FollowError> for ApiError {
    fn from(e: FollowError) -> Self {
        let (s, c) = match &e {
            FollowError::NoSuchAccount | FollowError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            FollowError::SelfFollow | FollowError::BadPrefs(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            FollowError::NotFollower => (StatusCode::FORBIDDEN, "forbidden"),
            FollowError::Internal(e) => {
                tracing::error!(error = %e, "internal error");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal")
            }
        };
        ApiError(s, c, e.to_string())
    }
}

fn who(s: &AppState, conn: &mut db::Guard<'_>, headers: &axum::http::HeaderMap) -> Result<auth::Authed, ApiError> {
    Ok(s.authenticate(conn, bearer(headers)?, now_ms())?)
}

/// [who] for a GET that starts on the Read lane: None when the session is due for its once-a-minute
/// refresh (that writes its expiry and the device's touch), so the caller asks for the writer and
/// authenticates again there rather than promoting its snapshot in place (D2).
fn who_lazy(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
    writer: bool,
) -> Result<Option<auth::Authed>, ApiError> {
    if writer {
        return Ok(Some(who(s, conn, headers)?));
    }
    Ok(s.authenticate_on_read(conn, bearer(headers)?, now_ms())?)
}

/// The check every REST write makes (`accounts::write_bar`, the one answer): a suspended account's
/// devices and tokens read and export and write nothing (D-167), and a device below its sealed
/// account's version gate writes nothing (ENCRYPTION §9.1, D-487), each with a code an app can
/// recognise. `device` is the calling device, `None` for an API token. The op path has its own
/// answers in `ingest`.
fn may_write(conn: &rusqlite::Connection, account: &str, device: Option<&str>) -> Result<(), ApiError> {
    match crate::accounts::write_bar(conn, account, device)? {
        None => Ok(()),
        Some(crate::accounts::Bar::Suspended) => Err(ApiError(
            StatusCode::FORBIDDEN,
            "suspended",
            "this account is suspended: it can read and export, but not write".into(),
        )),
        Some(crate::accounts::Bar::UpgradeRequired) => {
            Err(ApiError(StatusCode::FORBIDDEN, "upgrade_required", chorus_core::sync::UPGRADE_REQUIRED_TEXT.into()))
        }
    }
}

/// [`who`], then [`may_write`]: for a handler that changes stored state on the account's behalf.
/// Reads keep calling `who`.
fn writing(s: &AppState, conn: &mut db::Guard<'_>, headers: &axum::http::HeaderMap) -> Result<auth::Authed, ApiError> {
    let me = who(s, conn, headers)?;
    may_write(conn, &me.account_id, Some(&me.device_id))?;
    Ok(me)
}

/// [`principal`], then [`may_write`] for the device or the token it is.
fn writing_principal(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
) -> Result<crate::api_data::Principal, ApiError> {
    let p = principal(s, conn, headers)?;
    may_write(conn, &p.account_id, p.device_id.as_deref())?;
    Ok(p)
}

async fn follows_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| Ok(Json(follows::list(conn, &me.account_id)?)))
    })
    .await
}

#[derive(Deserialize)]
struct FollowIn {
    /// A handle (`@stars`) or account id.
    target: String,
}

async fn follow_request(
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

async fn follow_prefs(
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
async fn follow_view(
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

async fn follow_end(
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

/// This device's UnifiedPush endpoint and Web Push keys (NOTIFICATIONS.md §1).
async fn push_register(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(b): Json<crate::push::Registration>,
) -> Result<StatusCode, ApiError> {
    let preliminary = headers.clone();
    // The credential is checked before the endpoint is resolved; a due session refresh runs on the
    // writer instead of promoting this read (D2).
    let class = crate::metrics::current_class();
    let _ = s
        .db_task_lazy_write(class, move |s, writer| {
            let mut conn = if writer { s.db.write(class) } else { s.db.read(class) };
            who_lazy(s, &mut conn, &preliminary, writer)
        })
        .await?;
    if let Some(token) = b.endpoint.trim().strip_prefix("fcm:") {
        // an FCM token, sent through Google's API, never as a URL (fcm.rs)
        if crate::fcm::get().is_none() {
            return Err(ApiError(StatusCode::BAD_REQUEST, "bad_request", "this server doesn't send FCM pushes".into()));
        }
        if !crate::fcm::valid_token(token) {
            return Err(ApiError(StatusCode::BAD_REQUEST, "bad_request", "not an FCM registration token".into()));
        }
    } else {
        // where it points is checked before the database lock is taken (it resolves names)
        crate::push::check_endpoint(
            b.endpoint.trim(),
            s.cfg.security.webhook_targets(),
            s.cfg.push.ntfy_url.as_deref(),
        )
        .await
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, "bad_request", e))?;
    }
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        crate::push::register(&conn, &me.device_id, &b)
            .map_err(|e| ApiError(StatusCode::BAD_REQUEST, "bad_request", e.to_string()))?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

/// The server's VAPID public key, for a browser's `pushManager.subscribe` (push.rs).
async fn push_vapid(State(s): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        let class = crate::metrics::current_class();
        let conn = if writer { s.db.write(class) } else { s.db.read(class) };
        // The public key is a read once a key pair exists, and creating one fails on a read-only
        // snapshot — which is exactly when the writer is needed.
        match crate::push::vapid_public(&conn) {
            Ok(key) => Ok(Some(Json(json!({"public_key": key})))),
            Err(_) if !writer => Ok(None),
            Err(error) => Err(error.into()),
        }
    })
    .await
}

async fn push_unregister(State(s): State<AppState>, headers: axum::http::HeaderMap) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        crate::push::unregister(&conn, &me.device_id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

/// Send a test notification to this device only (push.rs `prepare_test`).
async fn push_test(State(s): State<AppState>, headers: axum::http::HeaderMap) -> Result<StatusCode, ApiError> {
    let outbound = s
        .db_task(crate::metrics::current_class(), WorkLane::Write, move |s| -> Result<_, ApiError> {
            Ok({
                let mut conn = s.db.write(crate::metrics::current_class());
                let me = writing(&s, &mut conn, &headers)?;
                crate::push::prepare_test(&conn, &me.account_id, &me.device_id)?
            })
        })
        .await??;
    let Some(o) = outbound else {
        let message = "this device hasn't turned notifications on".to_string();
        return Err(ApiError(StatusCode::CONFLICT, "no_push", message));
    };
    let limits = s.cfg.push.limits();
    let started = std::time::Instant::now();
    let sent = tokio::time::timeout(
        limits.timeout,
        crate::push::send(&o, s.cfg.security.webhook_targets(), s.cfg.push.ntfy_url.as_deref(), limits.timeout),
    )
    .await
    .unwrap_or(crate::push::Sent::Timeout);
    let timed_out = matches!(sent, crate::push::Sent::Timeout);
    crate::push::note_metrics(&o, &sent, started.elapsed(), timed_out);
    let device = o.device_id.clone();
    let sent = s
        .db_task(crate::metrics::current_class(), WorkLane::Write, move |s| -> anyhow::Result<_> {
            crate::push::record(&s.db.write(crate::metrics::current_class()), &device, &sent)?;
            Ok(sent)
        })
        .await??;
    match sent {
        crate::push::Sent::Ok => Ok(StatusCode::NO_CONTENT),
        crate::push::Sent::Gone => {
            let message = "the push service no longer knows this device; turn notifications off and on".to_string();
            Err(ApiError(StatusCode::BAD_GATEWAY, "push_gone", message))
        }
        crate::push::Sent::Timeout => {
            let message = "the push service did not answer in time; the server log has details".to_string();
            Err(ApiError(StatusCode::BAD_GATEWAY, "push_failed", message))
        }
        crate::push::Sent::Failed => {
            let message = "the push service refused or couldn't be reached; the server log has details".to_string();
            Err(ApiError(StatusCode::BAD_GATEWAY, "push_failed", message))
        }
    }
}

/// The released Android build, if the owner deployed one (`chorus.json` beside `chorus.apk`).
fn android_release(s: &AppState) -> Option<serde_json::Value> {
    let dir = s.cfg.android_dir()?;
    let meta: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("chorus.json")).ok()?).ok()?;
    dir.join("chorus.apk").is_file().then_some(meta)
}

/// `{version_code, version_name, sha256, size, changelog}` for the in-app updater (CLIENTS.md §5a).
async fn android_latest(State(s): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
    // `android_release` reads `chorus.json` from disk: keep that off the async worker. It is not
    // cached — the owner deploys a new build by replacing that file, and a stale answer would be
    // wrong (tests replace it between requests too).
    let worker = s.clone();
    let release = tokio::task::spawn_blocking(move || android_release(&worker)).await.map_err(anyhow::Error::from)?;
    let mut meta =
        release.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "not_found", "no Android build published".into()))?;
    meta["url"] = json!(format!("{}/download/android", s.cfg.server.public_url.trim_end_matches('/')));
    Ok(Json(meta))
}

async fn android_download(State(s): State<AppState>) -> Result<Response, ApiError> {
    let dir =
        s.cfg.android_dir().ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "not_found", "no Android build".into()))?;
    let bytes = tokio::fs::read(dir.join("chorus.apk"))
        .await
        .map_err(|_| ApiError(StatusCode::NOT_FOUND, "not_found", "no Android build".into()))?;
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "application/vnd.android.package-archive"),
            (axum::http::header::CONTENT_DISPOSITION, "attachment; filename=\"chorus.apk\""),
        ],
        bytes,
    )
        .into_response())
}

// ─── your data: tokens, reads, stream (api_data.rs) ─────────────────────────

impl From<crate::api_data::DataError> for ApiError {
    fn from(e: crate::api_data::DataError) -> Self {
        use crate::api_data::DataError as D;
        let (s, c) = match &e {
            D::Unauthenticated => (StatusCode::UNAUTHORIZED, "unauthenticated"),
            D::Scope(_) => (StatusCode::FORBIDDEN, "forbidden"),
            D::Bad(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            D::Internal(e) => {
                tracing::error!(error = %e, "internal error");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal")
            }
        };
        ApiError(s, c, e.to_string())
    }
}

fn principal(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
) -> Result<crate::api_data::Principal, ApiError> {
    Ok(s.principal(conn, bearer(headers)?, now_ms())?)
}

/// [principal] for a GET that starts on the Read lane: None when the request needs the writer
/// (see [Shared::principal_on_read]).
fn principal_lazy(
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
fn lazy_repair<T>(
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
fn session_repair<T>(
    s: &AppState,
    headers: &axum::http::HeaderMap,
    writer: bool,
    body: impl FnOnce(&db::Guard<'_>, &auth::Authed) -> Result<T, ApiError>,
) -> Result<Option<T>, ApiError> {
    let class = crate::metrics::current_class();
    let mut conn = if writer { s.db.write(class) } else { s.db.read(class) };
    let Some(me) = who_lazy(s, &mut conn, headers, writer)? else { return Ok(None) };
    body(&conn, &me).map(Some)
}

/// Admin endpoints take a signed-in device of an admin account (not API tokens). Returns the
/// admin's account id, for callers that then check whether it may write (D-167).
fn require_admin(
    s: &AppState,
    conn: &mut db::Guard<'_>,
    headers: &axum::http::HeaderMap,
) -> Result<auth::Authed, ApiError> {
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
fn require_admin_lazy(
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

async fn admin_health(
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
async fn metrics_text(State(s): State<AppState>, headers: axum::http::HeaderMap) -> Result<Response, ApiError> {
    if !s.cfg.server.metrics {
        return Err(ApiError(StatusCode::NOT_FOUND, "not_found", "no such route".into()));
    }
    // Neither lock is taken on the async worker: the count and the rest of /metrics run on the
    // blocking lane (B1). A `/metrics` scrape during a cold digest refold must not stall the only
    // async worker, and `fan_out` holds the peers lock across SQL for a while.
    let sockets: Vec<queue::Queue> = s.queues.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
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
async fn admin_reconcile_close(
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

async fn export_ops(State(s): State<AppState>, headers: axum::http::HeaderMap) -> Result<Response, ApiError> {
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

async fn export_csv(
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
struct ExportStart {
    kind: String,
}

/// `POST /exports {kind: "full"}`: build the export bundle in the background (export_job.rs).
async fn export_start(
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
async fn export_latest(State(s): State<AppState>, headers: axum::http::HeaderMap) -> Result<Response, ApiError> {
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

async fn job_get(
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
async fn job_delete(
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
struct DownloadKey {
    #[serde(default)]
    key: String,
}

/// The finished zip, streamed from disk, with Range so a phone can resume. The URL's key is
/// the credential (no Authorization header: browsers download it natively).
async fn export_download(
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

async fn export_sqlite(State(s): State<AppState>, headers: axum::http::HeaderMap) -> Result<Response, ApiError> {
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
struct TokenIn {
    name: String,
    scopes: Vec<String>,
}

async fn tokens_create(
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

async fn tokens_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_data::list_tokens(conn, p)?)))
    })
    .await
}

async fn tokens_revoke(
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

#[derive(Deserialize, Default)]
struct Range {
    /// EventSource can't send headers, so the stream (only) also takes `?token=`.
    token: Option<String>,
    /// Stream: which events (`front`, `message`; comma-separated). Default: all you may read.
    events: Option<String>,
    /// Stream: only messages in these channels (ids, comma-separated).
    channels: Option<String>,
}

async fn front_now(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        // fronts::current may repair a stale named-front projection: read first, escalate if so.
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_data::current_front(conn, p)?)))
    })
    .await
}

async fn front_switches(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<crate::api_fronts::SwitchQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_fronts::switches(conn, p, &q)?)))
    })
    .await
}

async fn front_intervals(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<crate::api_fronts::IntervalQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_fronts::intervals(conn, p, &q)?)))
    })
    .await
}

async fn members_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_data::members(conn, p)?)))
    })
    .await
}

async fn search_messages(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<crate::search::MessageQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::search::messages(conn, p, &q)?)))
    })
    .await
}

async fn search_posts(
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
async fn feeds_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::feeds::list(conn, p)?)))
    })
    .await
}

async fn feed_items(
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

async fn search_message(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| {
            let message = crate::search_view::CurrentView::new(conn, p)?
                .card(&id)?
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "not_found", "message unavailable".into()))?;
            Ok(Json(message))
        })
    })
    .await
}

fn not_found(what: &str) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "not_found", format!("{what} unavailable"))
}

async fn space_channels(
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

async fn channel_messages(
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
async fn channel_reads(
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

async fn message_thread(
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

async fn message_revisions(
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

async fn channel_send(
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
fn posts_principal_lazy(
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
fn posts_repair<T>(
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

async fn posts_list(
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
struct ActivityQuery {
    before: Option<i64>,
    limit: Option<usize>,
}

/// `GET /posts/activity` (D-127): other accounts' replies, quotes, reposts and reactions on this
/// account's posts. Devices only: an API token reads only its own account's posts.
async fn posts_activity(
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
struct PostDetailQuery {
    depth: Option<usize>,
}

async fn post_one(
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
async fn post_revisions(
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
fn set_own_counts(replies: &mut [serde_json::Value]) {
    for r in replies.iter_mut() {
        if let Some(n) = r.get("replies").and_then(|v| v.as_array()).filter(|a| !a.is_empty()).map(Vec::len) {
            r["reply_count"] = json!(n);
        }
        if let Some(inner) = r.get_mut("replies").and_then(|v| v.as_array_mut()) {
            set_own_counts(inner);
        }
    }
}

fn own_replies(replies: &mut Vec<serde_json::Value>, account: &str) {
    replies.retain(|r| r["account_id"].as_str() == Some(account));
    for r in replies.iter_mut() {
        if let Some(inner) = r.get_mut("replies").and_then(|v| v.as_array_mut()) {
            own_replies(inner, account);
        }
    }
}

async fn profile_one(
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

async fn lists_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_journal::lists(conn, p)?)))
    })
    .await
}

async fn list_timeline(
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
async fn front_switch(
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

// ─── shared spaces and DMs (spaces.rs) ──────────────────────────────────────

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
struct SpaceIn {
    kind: String,
    name: Option<String>,
    #[serde(default)]
    accounts: Vec<String>,
}

#[derive(Deserialize)]
struct AccountsIn {
    accounts: Vec<String>,
}

async fn spaces_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| Ok(Json(crate::spaces::list(conn, &me.account_id)?)))
    })
    .await
}

async fn spaces_create(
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

async fn spaces_add(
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

async fn spaces_leave(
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

async fn spaces_authors(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| Ok(Json(crate::spaces::authors(conn, &me.account_id, &id)?)))
    })
    .await
}

/// D-133: the fronting status other accounts share with this space, as revealed (space_fronts.rs).
async fn spaces_fronts(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| Ok(Json(crate::space_fronts::list(conn, &me.account_id, &id)?)))
    })
    .await
}

// ─── more reads (api_reads.rs) ───────────────────────────────────────────────

async fn me(State(s): State<AppState>, headers: axum::http::HeaderMap) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_reads::me(conn, p)?)))
    })
    .await
}

async fn member_one(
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

async fn groups_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_reads::groups(conn, p)?)))
    })
    .await
}

async fn fields_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_reads::fields(conn, p)?)))
    })
    .await
}

async fn states_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_reads::states(conn, p)?)))
    })
    .await
}

async fn front_daily(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<crate::api_fronts::DailyQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_fronts::daily(conn, p, &q, now_ms())?)))
    })
    .await
}

async fn front_reviews(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<crate::api_fronts::ReviewQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::api_fronts::reviews(conn, p, &q)?)))
    })
    .await
}

/// Server-sent events of the caller's own front (`stream` + `read:front`). The first event is the
/// current front, then one per change.
async fn stream(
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
async fn overlay_front() -> Response {
    ([(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")], include_str!("../../assets/overlay-front.html"))
        .into_response()
}

#[derive(Deserialize)]
struct NotificationsQ {
    /// Only what was delivered after this time (ms): a phone without push checking for new ones.
    after: Option<i64>,
}

async fn notifications(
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
async fn account_view(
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
async fn account_members(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| Ok(Json(crate::profiles::members(conn, &me.account_id, &id)?)))
    })
    .await
}

async fn relationship_targets(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| Ok(Json(crate::profiles::targets(conn, &me.account_id)?)))
    })
    .await
}

/// One friend profile: only the parts and fields shared with this account (D-101).
async fn account_member(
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

// ─── post alerts (post_alerts.rs, D-106) ─────────────────────────────────────

impl From<crate::post_alerts::AlertError> for ApiError {
    fn from(e: crate::post_alerts::AlertError) -> Self {
        use crate::post_alerts::AlertError;
        let (s, c) = match &e {
            AlertError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            AlertError::Own => (StatusCode::BAD_REQUEST, "bad_request"),
            AlertError::Internal(e) => {
                tracing::error!(error = %e, "internal error");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal")
            }
        };
        ApiError(s, c, e.to_string())
    }
}

/// Ask to hear about a friend's member's new posts; their account answers.
async fn alert_request(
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
async fn alert_cancel(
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
fn person_member_of(conn: &Connection, me: &str, id: &str) -> Result<String, ApiError> {
    crate::post_alerts::person_member(conn, me, id)?
        .filter(|_| me != id)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "not_found", "you don't follow this person".into()))
}

async fn person_alerts(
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
async fn person_alert_request(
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

async fn person_alert_cancel(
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
async fn alerts_incoming(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        session_repair(s, &headers, writer, |conn, me| Ok(Json(crate::post_alerts::incoming(conn, &me.account_id)?)))
    })
    .await
}

/// Say yes to a request (the asker is told).
async fn alert_approve(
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
async fn alert_decline(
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
struct WebhookIn {
    url: String,
    events: Vec<String>,
}

#[derive(Deserialize)]
struct WebhookPatch {
    enabled: Option<bool>,
    events: Option<Vec<String>>,
}

async fn webhooks_list(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task_lazy_write(crate::metrics::current_class(), move |s, writer| {
        lazy_repair(s, &headers, writer, |conn, p| Ok(Json(crate::webhooks::list(conn, p)?)))
    })
    .await
}

async fn webhooks_create(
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

async fn webhooks_update(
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

async fn webhooks_remove(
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
async fn webhooks_test(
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
