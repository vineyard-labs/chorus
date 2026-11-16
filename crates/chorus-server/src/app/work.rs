//! Bounded SQLite work off Tokio's async workers. A lane remains occupied until the blocking
//! closure actually ends, even if its awaiting socket/request is cancelled.
use super::*;

#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum WorkLane {
    Read,
    Write,
    Catchup,
}

impl Shared {
    pub(crate) async fn db_task<T: Send + 'static>(
        self: &Arc<Self>,
        class: Class,
        lane: WorkLane,
        work: impl FnOnce(AppState) -> T + Send + 'static,
    ) -> anyhow::Result<T> {
        let permit = self.work_slots[lane as usize].clone().acquire_owned().await?;
        let state = self.clone();
        Ok(tokio::task::spawn_blocking(move || {
            let _permit = permit;
            crate::metrics::CLASS.sync_scope(class, || work(state))
        })
        .await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(flavor = "current_thread")]
    async fn blocked_and_cancelled_catchups_leave_reads_and_the_runtime_available() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let state = Shared::new(conn, Config::default()).unwrap();
        let (started_tx, started) = tokio::sync::oneshot::channel();
        let (release_tx, release) = std::sync::mpsc::channel();
        let worker = state.clone();
        let task = tokio::spawn(async move {
            worker
                .db_task(Class::Catchup, WorkLane::Catchup, move |_| {
                    started_tx.send(()).unwrap();
                    release.recv().unwrap();
                })
                .await
        });
        started.await.unwrap();
        task.abort(); // cancellation must not release the running closure's lane.
        let read = state.db_task(Class::RestRead, WorkLane::Read, |_| 42);
        assert_eq!(tokio::time::timeout(std::time::Duration::from_secs(2), read).await.unwrap().unwrap(), 42);
        assert!(state.work_slots[WorkLane::Catchup as usize].clone().try_acquire_owned().is_err());
        release_tx.send(()).unwrap();
        state.db_task(Class::Catchup, WorkLane::Catchup, |_| ()).await.unwrap();
        state.shutdown();
    }
}
