//! How a failed piece of server work is told to a device or a REST caller (D-443, D-519).
//!
//! The one place that decides what a failure looks like on the wire. A database another connection
//! held for longer than `busy_timeout` (a backup publishing, `purge --online`, an operator command)
//! is a retry, not a fault: the sync socket answers the error frame `busy` and closes, so the device
//! reconnects with its cursors and sends its outbox again (nothing is lost, SYNC §6.3); REST answers
//! `503 busy` with `retry: true`. Everything else is `internal`, logged in full here and never
//! described to the caller.

use axum::http::StatusCode;
use chorus_core::sync::Frame;

use super::ApiError;

/// The wire code of a database that stayed busy (API.md §1).
pub(crate) const BUSY: &str = "busy";
const BUSY_MESSAGE: &str = "the server is busy for a moment; connect again shortly";

/// What a failure is, as far as the other side is concerned.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// Retry later: the same request will succeed.
    Busy,
    /// The server's fault: retrying may not help.
    Internal,
}

pub(crate) fn classify(error: &anyhow::Error) -> Failure {
    if crate::db::is_busy(error) {
        Failure::Busy
    } else {
        Failure::Internal
    }
}

/// The error frame a sync socket sends before it closes on `error`; logs it.
pub(crate) fn frame(error: &anyhow::Error) -> Frame {
    match classify(error) {
        Failure::Busy => {
            tracing::warn!(error = %format!("{error:#}"), "sync: the database stayed busy; the device will retry");
            Frame::Error { code: BUSY.into(), message: BUSY_MESSAGE.into() }
        }
        Failure::Internal => {
            tracing::error!(error = %format!("{error:#}"), "sync error");
            Frame::Error { code: "internal".into(), message: "internal error".into() }
        }
    }
}

/// The REST answer for `error`; logs it.
pub(crate) fn api(error: &anyhow::Error) -> ApiError {
    match classify(error) {
        Failure::Busy => {
            tracing::warn!(error = %format!("{error:#}"), "the database stayed busy; the caller will retry");
            ApiError(StatusCode::SERVICE_UNAVAILABLE, BUSY, BUSY_MESSAGE.into())
        }
        Failure::Internal => {
            tracing::error!(error = %format!("{error:#}"), "internal error");
            ApiError(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error".into())
        }
    }
}

/// A feature that is switched off on this server (API.md, I3x A4/A12): 503 with `retry: false`.
pub(crate) fn switched_off(code: &'static str, message: impl Into<String>) -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        StatusCode::SERVICE_UNAVAILABLE,
        axum::Json(serde_json::json!({"error": {"code": code, "message": message.into(), "retry": false}})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sqlite(code: rusqlite::ErrorCode) -> anyhow::Error {
        anyhow::Error::from(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error { code, extended_code: 5 }, None))
    }

    /// A busy or locked database is a retry on both wires, also under added context; anything else
    /// (a corrupt file, a full disk, a plain bug) stays `internal`.
    #[test]
    fn only_a_busy_database_is_a_retry() {
        for busy in [
            sqlite(rusqlite::ErrorCode::DatabaseBusy),
            sqlite(rusqlite::ErrorCode::DatabaseLocked),
            sqlite(rusqlite::ErrorCode::DatabaseBusy).context("pushing a batch"),
        ] {
            assert_eq!(classify(&busy), Failure::Busy);
            assert!(matches!(frame(&busy), Frame::Error { code, .. } if code == BUSY));
            let rest = api(&busy);
            assert_eq!((rest.0, rest.1), (StatusCode::SERVICE_UNAVAILABLE, BUSY));
        }
        for other in [
            sqlite(rusqlite::ErrorCode::DatabaseCorrupt),
            sqlite(rusqlite::ErrorCode::DiskFull),
            anyhow::anyhow!("a plain bug"),
        ] {
            assert_eq!(classify(&other), Failure::Internal);
            assert!(
                matches!(frame(&other), Frame::Error { code, message } if code == "internal" && message == "internal error")
            );
            let rest = api(&other);
            assert_eq!((rest.0, rest.1), (StatusCode::INTERNAL_SERVER_ERROR, "internal"));
        }
    }
}
