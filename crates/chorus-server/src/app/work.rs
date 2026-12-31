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
    /// read that turns out to need the writer must not keep other reads waiting for its permit.
    /// A write or catch-up lane is never released this way - a write waiting for the writer is
    /// exactly what its lane is for.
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
        done.ok_or_else(|| super::failure::api(&anyhow::anyhow!("the writer lane answered nothing for a lazy write")))
    }

    pub(crate) async fn db_task<T: Send + 'static>(
        self: &Arc<Self>,
        class: Class,
        lane: WorkLane,
        work: impl FnOnce(AppState) -> T + Send + 'static,
    ) -> anyhow::Result<T> {
        let permit = self.work_slots[lane as usize].clone().acquire_owned().await?;
        let state = self.clone();
        let ident3 = self.lanes_have_ident3();
        let remap_sharing = self.lanes_have_remap_sharing();
        Ok(tokio::task::spawn_blocking(move || {
            run_in_lane(class, lane, permit, ident3, remap_sharing, || work(state))
        })
        .await?)
    }

    /// Like [`Shared::db_task`], but a task that is no longer wanted is not started: `wanted` is
    /// checked on the blocking thread, after the lane is acquired and before any database work. A
    /// socket whose client has gone uses this so a queued hello or catch-up is dropped instead of
    /// running for a dead device (and never registers it as a peer).
    pub(crate) async fn db_task_while<L, T>(
        self: &Arc<Self>,
        class: Class,
        lane: WorkLane,
        wanted: L,
        work: impl FnOnce(AppState) -> T + Send + 'static,
    ) -> anyhow::Result<Option<T>>
    where
        L: Fn() -> bool + Send + 'static,
        T: Send + 'static,
    {
        let permit = self.work_slots[lane as usize].clone().acquire_owned().await?;
        let state = self.clone();
        let ident3 = self.lanes_have_ident3();
        let remap_sharing = self.lanes_have_remap_sharing();
        Ok(tokio::task::spawn_blocking(move || {
            if !wanted() {
                // the permit is dropped with this closure, and no database work has happened
                return None;
            }
            Some(run_in_lane(class, lane, permit, ident3, remap_sharing, || work(state)))
        })
        .await?)
    }

    /// Whether this server's lane tasks run with held review on: the release's own switch, which a test can set for
    /// one server (`ident3_for_test`).
    pub(super) fn lanes_have_ident3(&self) -> bool {
        #[cfg(any(test, feature = "test-hooks"))]
        return self.ident3_for_test.load(std::sync::atomic::Ordering::Relaxed);
        #[cfg(not(any(test, feature = "test-hooks")))]
        crate::held::is_enabled()
    }

    pub(super) fn lanes_have_remap_sharing(&self) -> bool {
        #[cfg(any(test, feature = "test-hooks"))]
        return self.remap_sharing_for_test.load(std::sync::atomic::Ordering::Relaxed);
        #[cfg(not(any(test, feature = "test-hooks")))]
        crate::remap::share::is_enabled()
    }
}

/// The body every lane task runs on its blocking thread: the class and the permit are installed
/// where the closure can reach them.
fn run_in_lane<T>(
    class: Class,
    lane: WorkLane,
    permit: tokio::sync::OwnedSemaphorePermit,
    ident3: bool,
    remap_sharing: bool,
    work: impl FnOnce() -> T,
) -> T {
    #[cfg(any(test, feature = "test-hooks"))]
    let _ident3 = crate::held::set_ident3_for_test(ident3);
    #[cfg(not(any(test, feature = "test-hooks")))]
    let _ = ident3;
    #[cfg(any(test, feature = "test-hooks"))]
    let _remap_sharing = crate::remap::share::set_enabled_for_test(remap_sharing);
    #[cfg(not(any(test, feature = "test-hooks")))]
    let _ = remap_sharing;
    let mut held = Some(permit);
    if matches!(lane, WorkLane::Read) {
        READ_LANE.with(|slot| slot.borrow_mut().replace(held.take().expect("lane permit")));
    }
    let _slot = LaneSlot;
    crate::metrics::CLASS.sync_scope(class, work)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(flavor = "current_thread")]
    async fn the_three_lanes_are_bounded_as_designed() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let state = Shared::new(conn, Config::default()).unwrap();
        let slot = |lane: WorkLane| state.work_slots[lane as usize].clone();
        // Read: two at a time, a third waits.
        let r1 = slot(WorkLane::Read).try_acquire_owned().unwrap();
        let r2 = slot(WorkLane::Read).try_acquire_owned().unwrap();
        assert!(slot(WorkLane::Read).try_acquire_owned().is_err(), "the read lane is bounded at two");
        // Write: one at a time.
        let w1 = slot(WorkLane::Write).try_acquire_owned().unwrap();
        assert!(slot(WorkLane::Write).try_acquire_owned().is_err(), "the write lane is bounded at one");
        // Catch-up: one at a time (one bulk snapshot on the one core).
        let c1 = slot(WorkLane::Catchup).try_acquire_owned().unwrap();
        assert!(slot(WorkLane::Catchup).try_acquire_owned().is_err(), "the catch-up lane is bounded at one");
        drop((r1, r2, w1, c1));
        state.shutdown();
    }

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
