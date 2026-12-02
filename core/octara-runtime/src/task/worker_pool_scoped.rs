//! Run one borrowed job to completion on a runtime worker lane.

use super::{WorkerJob, WorkerPool, WorkerQos};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::mpsc;

struct Completion<T>(mpsc::Receiver<T>);

impl<T> Drop for Completion<T> {
    fn drop(&mut self) {
        // Wait for the worker to drop its sender, including while unwinding.
        for _ in &self.0 {}
    }
}

impl WorkerPool {
    /// Run work that borrows the caller's data and return its result before continuing.
    ///
    /// The caller may run the job when the bounded native queue is saturated.
    pub fn run_scoped<R: Send>(self, qos: WorkerQos, run: impl FnOnce() -> R + Send) -> R {
        if !self.is_native() {
            return run();
        }
        let (send, receive) = mpsc::channel();
        let completion = Completion(receive);
        let job: Box<dyn FnOnce() + Send + '_> = Box::new(move || {
            let result = catch_unwind(AssertUnwindSafe(run));
            let _ = send.send(result);
        });
        // SAFETY: The worker owns the only sender. Completion waits until the
        // job has finished and dropped that sender, even if the caller unwinds.
        let job: WorkerJob = unsafe { std::mem::transmute(job) };
        if let Err(job) = self.try_submit(qos, job) {
            job();
        }
        completion.0.recv().expect("scoped worker completion").unwrap_or_else(|panic| resume_unwind(panic))
    }
}
