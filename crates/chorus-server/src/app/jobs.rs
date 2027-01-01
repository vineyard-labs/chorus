//! Background jobs and server lifecycle.

use super::*;

/// Deliver webhooks: new deliveries arrive on `rx`; due ones go out once a second, each on its own
/// task so a slow receiver can't hold up others. Retries come back through the same channel.
pub(super) fn run_webhooks(state: AppState, mut rx: mpsc::UnboundedReceiver<crate::webhooks::Delivery>) {
    let mut stop = state.stop.subscribe();
    // the task holds the state only weakly: dropping every other handle ends it too
    let weak = Arc::downgrade(&state);
    drop(state);
    tokio::spawn(async move {
        let mut pending: Vec<crate::webhooks::Delivery> = Vec::new();
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            tokio::select! {
                d = rx.recv() => match d {
                    Some(d) => pending.push(d),
                    None => break,
                },
                _ = tick.tick() => {}
                _ = stop.wait_for(|stopped| *stopped) => break,
            }
            let Some(state) = weak.upgrade() else { break };
            let now = now_ms();
            let (due, later): (Vec<_>, Vec<_>) = pending.drain(..).partition(|d| d.due <= now);
            pending = later;
            for d in due {
                let state = state.clone();
                tokio::spawn(async move {
                    let id = d.webhook_id.clone();
                    if !state
                        .db_task(Class::Other, WorkLane::Read, move |s| {
                            crate::webhooks::still_enabled(&s.db.read(Class::Other), &id)
                        })
                        .await
                        .unwrap_or(false)
                    {
                        return;
                    }
                    let outcome = crate::webhooks::send(&d, state.cfg.security.webhook_targets(), now_ms()).await;
                    match state
                        .db_task(Class::Other, WorkLane::Write, move |s| {
                            crate::webhooks::record(&s.db.write(Class::Other), &d, &outcome, now_ms())
                        })
                        .await
                        .and_then(|r| r)
                    {
                        Ok(Some(retry)) => {
                            let _ = state.hooks.send(retry);
                        }
                        Ok(None) => {}
                        Err(e) => tracing::error!(error = %e, "webhooks: can't record outcome"),
                    }
                });
            }
        }
    });
}

/// Reveal and deliver due follower notifications every few seconds (notifier.rs).
fn run_notifier(state: AppState, every: std::time::Duration) {
    let mut stop = state.stop.subscribe();
    let weak = Arc::downgrade(&state);
    drop(state);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // What it knows goes into each pass and comes back out of it. After a pass that panicked it is a new
        // one, which repairs every account again before it reveals anything (D-531).
        let mut worker = crate::notifier::Worker::default();
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = stop.wait_for(|stopped| *stopped) => break,
            }
            let Some(state) = weak.upgrade() else { break };
            let mut before = std::mem::take(&mut worker);
            let pushes = match state
                .db_task(Class::Notifier, WorkLane::Write, move |state| {
                    let conn = state.db.write(Class::Notifier);
                    let now = now_ms();
                    if let Err(e) = crate::export_job::expire(&conn, &state.cfg, now) {
                        tracing::error!(error = %e, "export expiry failed");
                    }
                    // abandoned uploads stop holding quota; once a minute is enough
                    static LAST_SWEEP: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
                    use std::sync::atomic::Ordering;
                    if now / 60_000 != LAST_SWEEP.load(Ordering::Relaxed) / 60_000 {
                        LAST_SWEEP.store(now, Ordering::Relaxed);
                        if let Err(e) = crate::remap::share::minute_pass(&conn, now) {
                            tracing::error!(error = %e, "remap sharing pass failed");
                        }
                        if let Err(e) = crate::blobs::expire_uploads_with(
                            &conn,
                            &state.cfg,
                            now,
                            crate::blobs::UPLOAD_TTL_MS,
                            &state.open_uploads,
                            &state.blob_sweep,
                        ) {
                            tracing::error!(error = %e, "upload expiry failed");
                        }
                    }
                    let pass = before.pass(&conn, now);
                    (before, pass)
                })
                .await
            {
                Ok((after, pass)) => {
                    worker = after;
                    if let Some(e) = pass.failed {
                        tracing::error!(error=%e,"notifier failed");
                    }
                    pass.pushes
                }
                Err(e) => {
                    tracing::error!(error=%e,"notifier failed");
                    continue;
                }
            };
            // send without holding the database lock, at most `push.concurrency` devices at a time,
            // each with `push.timeout_seconds` (push::deliver)
            crate::push::deliver(
                &state,
                pushes,
                state.cfg.security.webhook_targets(),
                state.cfg.push.ntfy_url.as_deref(),
                state.cfg.push.limits(),
            )
            .await;
        }
    });
}

/// When `CHORUS_RESTART_ON_CHANGE=1` (set by the service installer), exit as soon as our own
/// executable is replaced, so the service manager starts the new build. `scripts/deploy.ps1`
/// renames the running exe (Windows allows that) and copies the new one into its place.
fn watch_own_binary() {
    if std::env::var("CHORUS_RESTART_ON_CHANGE").as_deref() != Ok("1") {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let stamp = |p: &std::path::Path| std::fs::metadata(p).ok().map(|m| (m.len(), m.modified().ok()));
    let start = stamp(&exe);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            let now = stamp(&exe);
            if now.is_some() && now != start {
                tracing::info!("new build deployed; exiting so the service restarts it");
                std::process::exit(0);
            }
        }
    });
}

/// Ctrl-C, or SIGTERM on Unix (what systemd sends to stop the service).
async fn stop_signal() {
    #[cfg(unix)]
    {
        let mut term = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, "can't listen for SIGTERM; only Ctrl-C stops cleanly");
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Bind and serve until Ctrl-C (or SIGTERM).
pub async fn serve(state: AppState) -> anyhow::Result<()> {
    let addr = state.cfg.server.listen.clone();
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!(%addr, "chorus-server listening");
    watch_own_binary();
    crate::fcm::init(state.cfg.push.fcm_service_account.as_deref());
    run_notifier(state.clone(), std::time::Duration::from_secs(5));
    crate::backup::start_nightly(state.cfg.clone())?;
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let shared = state.clone();
    let mut lan_task = None;
    if let Some(lan) = state.cfg.server.lan_listen.clone() {
        // Chorus Home (D-071): the same app over TLS for phones on the home wifi
        let id = crate::tls::load_or_create(&state.cfg.server.data_dir)?;
        let listener = crate::tls::TlsListener::bind(&lan, &id).await?;
        tracing::info!(addr = %lan, pin = %id.pin, "home-wifi TLS listening");
        let app =
            crate::tls::with_peer(router(state.clone())).into_make_service_with_connect_info::<crate::tls::Peer>();
        lan_task = Some(tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                tracing::error!(error = %e, "home-wifi listener stopped");
            }
        }));
    }
    let app = router(state).into_make_service_with_connect_info::<std::net::SocketAddr>();
    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
        tokio::select! {
            () = stop_signal() => tracing::info!("stopping"),
            () = crate::home::stop_requested() => tracing::info!("stopping (service)"),
            // Chorus Home's settings changed: main starts again with the new config
            () = crate::home::restart_requested() => tracing::info!("restarting with new settings"),
        }
        shared.shutdown();
        let _ = stop_tx.send(());
    });
    // Open sync sockets would hold a graceful shutdown forever; give them a moment, then go.
    let deadline = async {
        let _ = stop_rx.await;
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    };
    tokio::select! {
        r = server => r?,
        _ = deadline => tracing::info!("sockets still open after 2 s; exiting anyway"),
    }
    // frees the home-wifi port for a restart (tls.rs stops accepting once its listener is gone)
    if let Some(t) = lan_task {
        t.abort();
        let _ = t.await;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
