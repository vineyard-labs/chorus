//! Bounded SQLite work off Tokio's async workers. A lane remains occupied until the blocking
//! closure actually ends, even if its awaiting socket/request is cancelled.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum WorkLane {
    Read,
    Write,
    Catchup,
}

thread_local! {
    /// The Read-lane permit of the blocking task on this thread, while it may be given back: a
    /// read that turns out to need the writer must not keep other reads waiting for its permit
    /// (`Guard::promote`). A write or catch-up lane is never released this way — a write waiting
    /// for the writer is exactly what its lane is for.
    static READ_LANE: std::cell::RefCell<Option<tokio::sync::OwnedSemaphorePermit>> =
        const { std::cell::RefCell::new(None) };
}

/// Give back this task's Read-lane permit before blocking on something else. A no-op on a thread
/// that holds no releasable permit (a socket task, a write or catch-up lane task, a test).
pub(crate) fn release_read_lane() {
    READ_LANE.with(|slot| {
        slot.borrow_mut().take();
    });
}

/// Clears the thread-local on the way out, so a reused pool thread never carries a stale permit.
struct LaneSlot;

impl Drop for LaneSlot {
    fn drop(&mut self) {
        release_read_lane();
    }
}

impl Shared {
    /// A GET that is a read unless a lazy repair turns out to be needed: `work` runs on the Read
    /// lane and asks for the writer by returning `Ok(None)`; it is then run again on the Write lane,
    /// so both attempts run the same code and the answer is the same. An API token's use or a due
    /// session refresh takes the same path (see [`Shared::principal_on_read`]); so does a lazy
    /// named-front repair, which fails on a read-only snapshot and is retried where writing is
    /// allowed.
    pub(crate) async fn db_task_lazy_write<T: Send + 'static>(
        self: &Arc<Self>,
        class: Class,
        work: impl Fn(&AppState, bool) -> Result<Option<T>, ApiError> + Send + Sync + 'static,
    ) -> Result<T, ApiError> {
        let work = Arc::new(work);
        let reads = work.clone();
        let stage =
            self.db_task(class, WorkLane::Read, move |state| reads(&state, false)).await.map_err(ApiError::from)??;
        if let Some(value) = stage {
            return Ok(value);
        }
        let writes = work.clone();
        let done =
            self.db_task(class, WorkLane::Write, move |state| writes(&state, true)).await.map_err(ApiError::from)??;
        done.ok_or_else(|| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "internal", "writer did not answer".into()))
    }

    pub(crate) async fn db_task<T: Send + 'static>(
        self: &Arc<Self>,
        class: Class,
        lane: WorkLane,
        work: impl FnOnce(AppState) -> T + Send + 'static,
    ) -> anyhow::Result<T> {
        let permit = self.work_slots[lane as usize].clone().acquire_owned().await?;
        let state = self.clone();
        let releasable = matches!(lane, WorkLane::Read);
        Ok(tokio::task::spawn_blocking(move || {
            let mut held = Some(permit);
            if releasable {
                READ_LANE.with(|slot| slot.borrow_mut().replace(held.take().expect("lane permit")));
            }
            let _slot = LaneSlot;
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
