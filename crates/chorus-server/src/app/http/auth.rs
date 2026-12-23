//! Auth, device linking, push registration, and Android release handlers.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;

use super::{ApiError, bearer, may_write, who, who_lazy, writing};
use crate::app::{AppState, WorkLane};
use crate::auth::{self, AuthError};
use crate::{db, now_ms};

pub(super) async fn server_info(State(s): State<AppState>) -> Json<serde_json::Value> {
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
pub(super) struct RedeemIn {
    code: String,
    device: auth::DeviceIn,
    #[serde(default)]
    account: Option<auth::AccountIn>,
}

pub(super) async fn redeem(State(s): State<AppState>, Json(b): Json<RedeemIn>) -> Result<Response, ApiError> {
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
pub(super) struct PeekIn {
    code: String,
}

/// What an invite is for, before using it (D-093): onboarding asks "system or just you?" only for
/// new accounts. Under the sign-in rate limit, like redeeming.
pub(super) async fn peek_invite(
    State(s): State<AppState>,
    Json(b): Json<PeekIn>,
) -> Result<Json<serde_json::Value>, ApiError> {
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
pub(super) struct ChallengeIn {
    device_id: String,
}

pub(super) async fn challenge(
    State(s): State<AppState>,
    Json(b): Json<ChallengeIn>,
) -> Result<Json<serde_json::Value>, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let nonce = auth::challenge(&s.db.write(crate::metrics::current_class()), &b.device_id, now_ms())?;
        Ok(Json(json!({"nonce": nonce, "instance_id": s.instance_id})))
    })
    .await?
}

#[derive(Deserialize)]
pub(super) struct SessionIn {
    device_id: String,
    nonce: String,
    signature: String,
}

pub(super) async fn session(State(s): State<AppState>, Json(b): Json<SessionIn>) -> Result<Response, ApiError> {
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

/// A key-record refusal over HTTP (E2a): `conflict` is 409, `forbidden` 403, the rest 400.
pub(super) fn key_refused(r: crate::keys::Refused) -> ApiError {
    let status = match r.code {
        "conflict" | "stale_key" => StatusCode::CONFLICT,
        "forbidden" => StatusCode::FORBIDDEN,
        _ => StatusCode::BAD_REQUEST,
    };
    ApiError(status, r.code, r.message)
}

/// `PUT /devices/seal-key` (ENCRYPTION §4.1, API.md §2.1): register the calling device's seal key,
/// or add or replace its approval tag beside the same key. A suspended account registers nothing.
pub(super) async fn seal_key(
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
        crate::keys::register_seal(&conn, &me.device_id, &public_key, &v)?.map_err(key_refused)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

/// `GET /devices/links` (ENCRYPTION §5.2 step 6, API.md §2.1): the state of each Link the asking
/// account made.
pub(super) async fn device_links(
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
pub(super) async fn device_invite(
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
        let code =
            crate::keys::device_invite(&mut conn, &who.account_id, &who.device_id, link.as_ref(), 86_400_000, now)?
                .map_err(key_refused)?;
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
pub(super) fn revoke_owned_device(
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
pub(super) async fn device_revoke(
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
        super::disconnect_device_typing(&s, &conn, &id, crate::now_ms());
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

/// This device's UnifiedPush endpoint and Web Push keys (NOTIFICATIONS.md §1).
pub(super) async fn push_register(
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
pub(super) async fn push_vapid(State(s): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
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

pub(super) async fn push_unregister(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<StatusCode, ApiError> {
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
        let mut conn = s.db.write(crate::metrics::current_class());
        let me = writing(&s, &mut conn, &headers)?;
        crate::push::unregister(&conn, &me.device_id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await?
}

/// Send a test notification to this device only (push.rs `prepare_test`).
pub(super) async fn push_test(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<StatusCode, ApiError> {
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
pub(super) fn android_release(s: &AppState) -> Option<serde_json::Value> {
    let dir = s.cfg.android_dir()?;
    let meta: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("chorus.json")).ok()?).ok()?;
    dir.join("chorus.apk").is_file().then_some(meta)
}

/// `{version_code, version_name, sha256, size, changelog}` for the in-app updater (CLIENTS.md §5a).
pub(super) async fn android_latest(State(s): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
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

pub(super) async fn android_download(State(s): State<AppState>) -> Result<Response, ApiError> {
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
