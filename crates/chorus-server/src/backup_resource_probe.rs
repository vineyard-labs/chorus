use std::cell::Cell;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(crate) enum Lock {
    BackupCapture,
    BackupPool,
    PurgeFinisher,
    UploadPurge,
    BindingWriter,
}

const LOCK_COUNT: usize = Lock::BindingWriter as usize + 1;

thread_local! {
    static PEAK: Cell<Option<[Duration; LOCK_COUNT]>> = const { Cell::new(None) };
}

pub(crate) fn begin() {
    PEAK.set(Some([Duration::ZERO; LOCK_COUNT]));
}

pub(crate) fn finish() -> [f64; LOCK_COUNT] {
    PEAK.take().unwrap().map(|elapsed| elapsed.as_secs_f64() * 1000.0)
}

pub(crate) struct Held(Option<(Lock, Instant)>);

impl Held {
    pub(crate) fn new(lock: Lock) -> Self {
        Self(PEAK.get().map(|_| (lock, Instant::now())))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some((lock, since)) = self.0
            && let Some(mut peak) = PEAK.get()
        {
            let entry = &mut peak[lock as usize];
            *entry = (*entry).max(since.elapsed());
            PEAK.set(Some(peak));
        }
    }
}
