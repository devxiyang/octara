use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::pin::Pin;
use std::sync::Weak;
use std::task::{Context, Poll};

use super::scheduler::WakeInbox;
use super::worker_pool::WorkerWaiter;
use super::{Receiver, WorkerJob, WorkerPool, WorkerQos, channel};

pub(super) type Failure = Box<dyn std::any::Any + Send + 'static>;

/// The result of blocking work started by a task.
///
/// The task keeps ownership while waiting for space in the selected lane.
/// Dropping the wait discards the result. Work already running can continue
/// independently of the app.
pub struct Background<T> {
    receive: Receiver<std::thread::Result<T>>,
    waiting: Option<WorkerJob>,
    waiter: WorkerWaiter,
    pool: WorkerPool,
    qos: WorkerQos,
}

impl<T> Future for Background<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        if let Some(job) = self.waiting.take()
            && let Err(job) = self.pool.submit_or_wake(self.qos, job, cx.waker(), &mut self.waiter)
        {
            self.waiting = Some(job);
            return Poll::Pending;
        }
        match self.receive.poll_recv(cx) {
            Poll::Ready(Some(Ok(value))) => Poll::Ready(value),
            Poll::Ready(Some(Err(panic))) => resume_unwind(panic),
            Poll::Ready(None) => panic!("background future polled after completion"),
            Poll::Pending => Poll::Pending,
        }
    }
}

pub(super) fn start<T: Send + 'static>(
    pool: WorkerPool,
    qos: WorkerQos,
    work: impl FnOnce() -> T + Send + 'static,
    inbox: Weak<WakeInbox>,
) -> Background<T> {
    let (send, receive) = channel();
    let job = Box::new(move || {
        // A panicking host wake or result destructor belongs to the app,
        // even if the task has already dropped its receiver.
        let completion = catch_unwind(AssertUnwindSafe(move || {
            if !send.is_closed() {
                let outcome = catch_unwind(AssertUnwindSafe(work));
                let _ = send.send(outcome);
            }
        }));
        if let Err(failure) = completion
            && let Some(inbox) = inbox.upgrade()
        {
            inbox.report_background_failure(failure);
        }
    });
    let waiting = pool.try_submit(qos, job).err();
    Background { receive, waiting, waiter: WorkerWaiter::default(), pool, qos }
}
