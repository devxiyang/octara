//! Synchronous layout batches on the runtime's interactive lane.

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use octara_core::runtime::task::{WorkerJob, WorkerPool, WorkerQos};
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
    use std::sync::mpsc;

    struct Batch<T>(mpsc::Receiver<T>);

    impl<T> Drop for Batch<T> {
        fn drop(&mut self) {
            // All senders belong to this batch. Drain even if submission or result
            // collection unwinds, so no worker can outlive the borrowed inputs.
            for _ in &self.0 {}
        }
    }

    pub(super) fn worker_count() -> usize {
        WorkerPool::native().parallelism(WorkerQos::UserInteractive)
    }

    pub(super) fn map<T: Send, R: Send + 'static>(items: impl ExactSizeIterator<Item = T>, run: impl Fn(T) -> R + Sync) -> Vec<R> {
        let pool = WorkerPool::native();
        let qos = WorkerQos::UserInteractive;
        let (done, results) = mpsc::channel();
        let batch = Batch(results);
        let run = &run;
        let parts = items.len();
        let mut ordered: Vec<_> = (0..parts).map(|_| None).collect();
        // Drop the submitting sender before Batch on every exit path.
        let submit = done;
        for (order, part) in items.enumerate() {
            let done = submit.clone();
            let job: Box<dyn FnOnce() + Send + '_> = Box::new(move || {
                let result = catch_unwind(AssertUnwindSafe(|| run(part)));
                let _ = done.send((order, result));
            });
            // SAFETY: the job owns its completion sender. Batch drains until all
            // such senders are dropped, including on unwind. It is dropped before
            // items and run go out of scope, so all their accesses have finished.
            let job: WorkerJob = unsafe { std::mem::transmute(job) };
            if let Err(job) = pool.try_submit(qos, job) {
                job();
            }
        }
        drop(submit);
        for (order, result) in &batch.0 {
            ordered[order] = Some(result);
        }
        ordered.into_iter().map(|value| value.expect("layout batch completion").unwrap_or_else(|panic| resume_unwind(panic))).collect()
    }
}

pub(super) fn worker_count() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        native::worker_count()
    }
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
}

pub(super) fn map<T: Send, R: Send + 'static>(items: impl ExactSizeIterator<Item = T>, run: impl Fn(T) -> R + Sync) -> Vec<R> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        native::map(items, run)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (items, run);
        unreachable!("the layout worker lane is unavailable")
    }
}
