//! Scope-owned futures and time driven exclusively by the app's clock.

mod background;
mod channel;
mod clock;
mod priority;
mod resource;
mod scheduler;
mod worker_pool;

pub use background::Background;
pub use channel::{Receiver, Recv, Sender, bounded_channel, channel};
pub use clock::{Interval, Sleep, VirtualClock, coalesced_deadline};
pub use priority::{WORK_QUANTUM, WorkPriority};
pub use resource::{Resource, ResourceState};
pub use scheduler::{TaskId, TaskInfo, TaskScheduler, TaskSpawner};
pub use worker_pool::{WorkerJob, WorkerPool, WorkerQos};

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::marker::PhantomData;
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::Duration;

use crate::runtime::arena::ScopeId;
use crate::runtime::cx::{BuildCx, WriteCx};

/// The capabilities available to a scope-owned future.
///
/// Keep or clone this handle across awaits. A call to [`Self::write`] borrows
/// the app only for its synchronous callback.
#[derive(Clone)]
pub struct TaskCx {
    state: Arc<TaskState>,
    clock: VirtualClock,
}

impl TaskCx {
    /// Runs `f` during this task's poll, returning `None` when the task or its
    /// scope has retired, the task isn't being polled, or a write is in progress.
    ///
    /// ```compile_fail
    /// # use octara_core::runtime::TaskCx;
    /// fn leak(task: TaskCx) {
    ///     let _escaped = task.write(|w| w);
    /// }
    /// ```
    ///
    /// ```compile_fail
    /// # use octara_core::runtime::TaskCx;
    /// async fn across_await(task: TaskCx) {
    ///     task.write(|w| async move {
    ///         std::future::ready(()).await;
    ///         w.scope()
    ///     }).unwrap().await;
    /// }
    /// ```
    pub fn write<R>(&self, f: impl FnOnce(&mut WriteCx<'_>) -> R) -> Option<R> {
        if !self.state.live.get() {
            return None;
        }

        let pointer = self.state.write.take()?;
        let _restore = RestoreWrite { slot: &self.state.write, pointer };
        // SAFETY: The scheduler installed the pointer to this poll's live WriteCx.
        // Taking the slot excludes all cloned handles during this call. The callback
        // accepts a fresh borrow and cannot return anything that borrows the context.
        let write = unsafe { &mut *pointer.cast::<WriteCx<'_>>().as_ptr() };
        write.world.is_scope_alive(self.state.info.scope).then(|| f(write))
    }

    /// The app's elapsed virtual time.
    pub fn now(&self) -> Duration {
        self.clock.now()
    }

    /// Checks the cooperative quantum between bounded units of work. After an
    /// overrun, the host can dispatch input before polling this task again.
    pub async fn checkpoint(&self) {
        if !matches!(self.state.info.priority(), WorkPriority::P1 | WorkPriority::P2) {
            return;
        }
        let Some(inbox) = self.state.inbox.upgrade() else { return };
        if !self.state.quantum.borrow().expired(self.now()) && !inbox.has_urgent() {
            return;
        }
        let mut first = true;
        std::future::poll_fn(|_| {
            if std::mem::take(&mut first) {
                inbox.yield_to_host(self.state.info.id);
                return std::task::Poll::Pending;
            }
            std::task::Poll::Ready(())
        })
        .await
    }

    /// Waits until this app's clock advances by `duration`.
    pub fn sleep(&self, duration: Duration) -> Sleep {
        self.sleep_until(self.now().saturating_add(duration))
    }

    /// Waits at least `duration`, aligning the wake when the delay fits in `slack_ms`.
    pub fn sleep_with_slack(&self, duration: Duration, slack_ms: u64) -> Sleep {
        let deadline = self.now().saturating_add(duration);
        self.sleep_until(if duration.is_zero() { deadline } else { coalesced_deadline(deadline, slack_ms) })
    }

    /// Waits until this app's clock reaches `deadline`.
    pub fn sleep_until(&self, deadline: Duration) -> Sleep {
        self.clock.sleep_for_task(deadline, &self.state)
    }

    /// Returns a periodic wait whose deadlines are measured from the current time.
    #[track_caller]
    pub fn interval(&self, period: Duration) -> Interval {
        self.clock.interval_for_task(period, &self.state)
    }

    /// Borrows the channel's single receiver to wait for the next value.
    pub fn recv<'a, T>(&self, receiver: &'a mut Receiver<T>) -> Recv<'a, T> {
        receiver.recv()
    }

    /// Runs blocking work on the Utility lane, or inline on the task executor.
    pub fn background<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Background<T> {
        self.work(WorkerQos::Utility, work)
    }

    /// Runs blocking work in the selected scheduling class.
    pub fn work<T: Send + 'static>(&self, qos: WorkerQos, work: impl FnOnce() -> T + Send + 'static) -> Background<T> {
        assert!(self.state.live.get(), "retired task cannot start background work");
        background::start(self.state.workers, qos, work, self.state.inbox.clone())
    }
}

struct TaskState {
    info: TaskInfo,
    live: Cell<bool>,
    write: Cell<Option<NonNull<()>>>,
    inbox: std::sync::Weak<scheduler::WakeInbox>,
    workers: WorkerPool,
    quantum: RefCell<priority::Quantum>,
}

impl TaskState {
    fn enter<'poll>(&'poll self, write: &'poll mut WriteCx<'_>) -> PollWrite<'poll> {
        assert!(self.write.get().is_none(), "task poll reentered");
        self.write.set(Some(NonNull::from(write).cast()));
        PollWrite { slot: &self.write, borrow: PhantomData }
    }
}

struct PollWrite<'poll> {
    slot: &'poll Cell<Option<NonNull<()>>>,
    borrow: PhantomData<&'poll mut ()>,
}

impl Drop for PollWrite<'_> {
    fn drop(&mut self) {
        self.slot.set(None);
    }
}

struct RestoreWrite<'a> {
    slot: &'a Cell<Option<NonNull<()>>>,
    pointer: NonNull<()>,
}

impl Drop for RestoreWrite<'_> {
    fn drop(&mut self) {
        self.slot.set(Some(self.pointer));
    }
}

impl BuildCx<'_> {
    /// Schedules a future owned by the building scope.
    #[track_caller]
    pub fn spawn<Fut>(&mut self, label: &'static str, factory: impl FnOnce(TaskCx) -> Fut + 'static) -> TaskId
    where
        Fut: Future<Output = ()> + 'static,
    {
        self.tasks.as_ref().expect("BuildCx has no task scheduler").spawn(self.scope, self.window, label, factory)
    }

    /// Schedules work in this scope with an explicit UI priority.
    pub fn spawn_at<Fut>(&mut self, priority: WorkPriority, label: &'static str, factory: impl FnOnce(TaskCx) -> Fut + 'static) -> TaskId
    where
        Fut: Future<Output = ()> + 'static,
    {
        self.tasks.as_ref().expect("context has no task scheduler").spawn_at(priority, self.scope, self.window, label, factory)
    }
}

impl WriteCx<'_> {
    /// The app's elapsed virtual time.
    pub fn now(&self) -> Duration {
        self.tasks.as_ref().expect("WriteCx has no task scheduler").now()
    }

    /// Schedules a future owned by the writing scope.
    #[track_caller]
    pub fn spawn<Fut>(&mut self, label: &'static str, factory: impl FnOnce(TaskCx) -> Fut + 'static) -> TaskId
    where
        Fut: Future<Output = ()> + 'static,
    {
        self.tasks.as_ref().expect("WriteCx has no task scheduler").spawn(self.scope, self.window, label, factory)
    }

    /// Returns the shared wake deadline for a delay with a bounded tolerance.
    pub fn deadline_with_slack(&self, duration: Duration, slack_ms: u64) -> Duration {
        coalesced_deadline(self.now().saturating_add(duration), if duration.is_zero() { 0 } else { slack_ms })
    }

    /// Schedules work in this scope or an ancestor that must outlive the initiating handler.
    #[track_caller]
    pub fn spawn_in<Fut>(&mut self, owner: ScopeId, label: &'static str, factory: impl FnOnce(TaskCx) -> Fut + 'static) -> TaskId
    where
        Fut: Future<Output = ()> + 'static,
    {
        assert!(self.world.is_scope_alive(owner) && self.world.scope_is_within(self.scope, owner), "task owner must be a live ancestor");
        self.tasks.as_ref().expect("WriteCx has no task scheduler").spawn(owner, self.window, label, factory)
    }

    /// Cancels work from this app. The running callback can finish, but no
    /// subsequent task write or poll is admitted.
    pub fn cancel_task(&mut self, id: TaskId) -> bool {
        self.tasks.as_ref().is_some_and(|tasks| tasks.cancel(id))
    }

    /// Schedules work in this scope with an explicit UI priority.
    pub fn spawn_at<Fut>(&mut self, priority: WorkPriority, label: &'static str, factory: impl FnOnce(TaskCx) -> Fut + 'static) -> TaskId
    where
        Fut: Future<Output = ()> + 'static,
    {
        self.tasks.as_ref().expect("context has no task scheduler").spawn_at(priority, self.scope, self.window, label, factory)
    }
}
