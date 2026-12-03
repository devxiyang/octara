use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, btree_set};
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use crate::model::identity::WindowId;
use crate::tree::Tree;

use crate::runtime::app::AppCommands;
use crate::runtime::arena::{ReactiveWorld, ScopeId};

use super::{TaskCx, TaskState, VirtualClock, WorkerPool};

use super::WorkPriority;
use super::background::Failure;
use super::priority::{LANES, Quantum};

const TASK_POLLS_PER_BATCH: usize = 256;
static NEXT_SCHEDULER: crate::model::CacheLine<AtomicU32> = crate::model::CacheLine(AtomicU32::new(1));

type LocalFuture = Pin<Box<dyn Future<Output = ()>>>;
type HostWake = Arc<dyn Fn() + Send + Sync>;

/// An app-specific task identity that is never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskId {
    scheduler: u32,
    sequence: u64,
    priority: WorkPriority,
}

/// The owner and label of a queued or pending task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskInfo {
    pub id: TaskId,
    pub scope: ScopeId,
    pub window: Option<WindowId>,
    pub label: &'static str,
}

impl TaskInfo {
    pub fn priority(self) -> WorkPriority {
        self.id.priority
    }
}

struct Task {
    state: Arc<TaskState>,
    future: LocalFuture,
    waker: Waker,
}

#[derive(Default)]
struct WakeState {
    live: BTreeSet<TaskId>,
    ready: [BTreeSet<TaskId>; LANES],
    deferred: [BTreeSet<TaskId>; LANES],
    external: [BTreeSet<TaskId>; LANES],
    background_failures: std::collections::VecDeque<Failure>,
    closed: bool,
}

#[cfg_attr(target_family = "wasm", derive(Default))]
pub(super) struct WakeInbox {
    state: Mutex<WakeState>,
    host: Mutex<Option<HostWake>>,
    #[cfg(not(target_family = "wasm"))]
    owner: std::thread::ThreadId,
}

#[cfg(not(target_family = "wasm"))]
impl Default for WakeInbox {
    fn default() -> Self {
        Self { state: Mutex::default(), host: Mutex::default(), owner: std::thread::current().id() }
    }
}

impl WakeInbox {
    pub(super) fn has_urgent(&self) -> bool {
        let state = self.state.lock().expect("task wakes");
        !state.ready[0].is_empty() || !state.external[0].is_empty() || !state.deferred[0].is_empty()
    }

    pub(super) fn yield_to_host(&self, id: TaskId) {
        let lane = id.priority as usize;
        {
            let mut state = self.state.lock().expect("task wakes");
            state.ready[lane].remove(&id);
            state.external[lane].insert(id);
        }
        self.notify();
    }

    fn notify(&self) {
        let wake = self.host.lock().expect("task host wake").clone();
        if let Some(wake) = wake {
            wake();
        }
    }

    fn register(&self, id: TaskId) {
        let mut state = self.state.lock().expect("task wakes");
        state.live.insert(id);
        state.ready[id.priority as usize].insert(id);
    }

    fn retire(&self, id: TaskId) {
        let mut state = self.state.lock().expect("task wakes");
        state.live.remove(&id);
        state.ready[id.priority as usize].remove(&id);
        state.deferred[id.priority as usize].remove(&id);
        state.external[id.priority as usize].remove(&id);
    }

    pub(super) fn report_background_failure(&self, failure: Failure) {
        let mut state = self.state.lock().expect("task wakes");
        if !state.closed {
            state.background_failures.push_back(failure);
        }
    }

    fn resume_background_failure(&self) {
        let failure = self.state.lock().expect("task wakes").background_failures.pop_front();
        if let Some(failure) = failure {
            resume_unwind(failure);
        }
    }
}

struct TaskWake {
    inbox: Weak<WakeInbox>,
    id: TaskId,
}

impl Wake for TaskWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if let Some(inbox) = self.inbox.upgrade() {
            let admitted = {
                let mut state = inbox.state.lock().expect("task wakes");
                let lane = self.id.priority as usize;
                if !state.live.contains(&self.id) || state.deferred[lane].contains(&self.id) || state.external[lane].contains(&self.id) {
                    return;
                }
                #[cfg(not(target_family = "wasm"))]
                let external = std::thread::current().id() != inbox.owner;
                #[cfg(target_family = "wasm")]
                let external = false;
                if external { state.external[lane].insert(self.id) } else { state.ready[lane].insert(self.id) }
            };
            if admitted {
                inbox.notify();
            }
        }
    }
}

struct ReadyBatch {
    inbox: Arc<WakeInbox>,
    priority: usize,
    remaining: btree_set::IntoIter<TaskId>,
}

impl Drop for ReadyBatch {
    fn drop(&mut self) {
        let mut state = self.inbox.state.lock().expect("task wakes");
        let WakeState { live, deferred, .. } = &mut *state;
        deferred[self.priority].extend(self.remaining.by_ref().filter(|id| live.contains(id)));
    }
}

struct PendingTasks {
    scheduler: u32,
    next: Cell<u64>,
    closed: Cell<bool>,
    pending: RefCell<Vec<Task>>,
    live: RefCell<BTreeMap<TaskId, Arc<TaskState>>>,
    cancelled: RefCell<Vec<TaskId>>,
    inbox: Arc<WakeInbox>,
    clock: VirtualClock,
    workers: Cell<WorkerPool>,
}

/// Local task registration shared with capability contexts.
#[derive(Clone)]
pub struct TaskSpawner(Arc<PendingTasks>);

impl TaskSpawner {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn has_platform_background_workers(&self) -> bool {
        self.0.workers.get().is_native()
    }

    pub(crate) fn host_wake(&self) -> Option<HostWake> {
        self.0.inbox.host.lock().expect("task host wake").clone()
    }

    pub(crate) fn now(&self) -> Duration {
        self.0.clock.now()
    }

    pub(crate) fn spawn<Fut>(
        &self,
        scope: ScopeId,
        window: Option<WindowId>,
        label: &'static str,
        factory: impl FnOnce(TaskCx) -> Fut + 'static,
    ) -> TaskId
    where
        Fut: Future<Output = ()> + 'static,
    {
        self.spawn_at(WorkPriority::P1, scope, window, label, factory)
    }

    pub(crate) fn spawn_at<Fut>(
        &self,
        priority: WorkPriority,
        scope: ScopeId,
        window: Option<WindowId>,
        label: &'static str,
        factory: impl FnOnce(TaskCx) -> Fut + 'static,
    ) -> TaskId
    where
        Fut: Future<Output = ()> + 'static,
    {
        let queue = &self.0;
        let sequence = queue.next.get();
        queue.next.set(sequence.checked_add(1).expect("task sequence exhausted"));
        let id = TaskId { scheduler: queue.scheduler, sequence, priority };
        if queue.closed.get() {
            return id;
        }

        #[expect(clippy::arc_with_non_send_sync, reason = "task state is shared by local futures and the scheduler")]
        let state = Arc::new(TaskState {
            info: TaskInfo { id, scope, window, label },
            live: Cell::new(true),
            write: Cell::new(None),
            inbox: Arc::downgrade(&queue.inbox),
            workers: queue.workers.get(),
            quantum: RefCell::new(Quantum::new(queue.clock.now(), false)),
        });
        let cx = TaskCx { state: state.clone(), clock: queue.clock.clone() };
        let future = Box::pin(async move { factory(cx).await });
        let waker = Waker::from(Arc::new(TaskWake { inbox: Arc::downgrade(&queue.inbox), id }));
        queue.live.borrow_mut().insert(id, state.clone());
        queue.pending.borrow_mut().push(Task { state, future, waker });
        queue.inbox.register(id);
        queue.inbox.notify();
        id
    }

    /// Media transport starts after the authored projection has been published.
    pub(crate) fn defer_until_next_cycle(&self, id: TaskId) {
        let mut state = self.0.inbox.state.lock().expect("task wakes");
        if state.ready[id.priority as usize].remove(&id) {
            state.external[id.priority as usize].insert(id);
        }
    }

    pub(super) fn cancel(&self, id: TaskId) -> bool {
        let queue = &self.0;
        let retired = queue.live.borrow_mut().remove(&id);
        let Some(state) = retired else {
            return false;
        };
        state.live.set(false);
        queue.inbox.retire(id);
        queue.cancelled.borrow_mut().push(id);
        queue.clock.cancel_task(id);
        true
    }
}

/// The app's local task executor, with thread-safe wake delivery.
pub struct TaskScheduler {
    spawner: TaskSpawner,
    tasks: BTreeMap<TaskId, Task>,
}

impl Default for TaskScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskScheduler {
    pub fn new() -> Self {
        let scheduler = NEXT_SCHEDULER
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("task scheduler identity exhausted");
        #[expect(clippy::arc_with_non_send_sync, reason = "local task registration may own futures that cannot be sent across threads")]
        let spawner = TaskSpawner(Arc::new(PendingTasks {
            scheduler,
            next: Cell::new(0),
            closed: Cell::new(false),
            pending: RefCell::default(),
            live: RefCell::default(),
            cancelled: RefCell::default(),
            inbox: Arc::default(),
            clock: VirtualClock::new(),
            workers: Cell::default(),
        }));
        Self { spawner, tasks: BTreeMap::new() }
    }

    /// Configure the execution mode for subsequently spawned tasks.
    pub fn set_worker_pool(&mut self, workers: WorkerPool) {
        self.spawner.0.workers.set(workers);
    }

    pub fn worker_pool(&self) -> WorkerPool {
        self.spawner.0.workers.get()
    }

    pub fn spawner(&self) -> TaskSpawner {
        self.spawner.clone()
    }

    pub fn spawn<Fut>(
        &mut self,
        scope: ScopeId,
        window: Option<WindowId>,
        label: &'static str,
        factory: impl FnOnce(TaskCx) -> Fut + 'static,
    ) -> TaskId
    where
        Fut: Future<Output = ()> + 'static,
    {
        self.spawner.spawn(scope, window, label, factory)
    }

    /// Schedules a local, scope-owned task at the given priority.
    pub fn spawn_at<Fut>(
        &mut self,
        priority: WorkPriority,
        scope: ScopeId,
        window: Option<WindowId>,
        label: &'static str,
        factory: impl FnOnce(TaskCx) -> Fut + 'static,
    ) -> TaskId
    where
        Fut: Future<Output = ()> + 'static,
    {
        self.spawner.spawn_at(priority, scope, window, label, factory)
    }

    /// Provides the clock used for deterministic scheduling and timers.
    pub fn clock(&self) -> VirtualClock {
        self.spawner.0.clock.clone()
    }

    /// Sets the notification called when work becomes ready. The host may receive
    /// this notification from another thread and should arrange an app cycle.
    pub fn set_wake(&self, wake: Option<HostWake>) {
        if !self.spawner.0.closed.get() {
            let retired = std::mem::replace(&mut *self.spawner.0.inbox.host.lock().expect("task host wake"), wake);
            drop(retired);
        }
    }

    pub fn now(&self) -> Duration {
        self.spawner.0.clock.now()
    }

    pub fn advance_to(&self, now: Duration) {
        self.spawner.0.clock.advance_to(now);
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        self.spawner.0.clock.next_deadline()
    }

    pub fn has_ready(&self) -> bool {
        self.ready(0..LANES, true)
    }

    pub(crate) fn has_cycle_ready(&self) -> bool {
        self.ready(0..=1, false)
    }

    fn ready(&self, lanes: impl Iterator<Item = usize>, include_external: bool) -> bool {
        let state = self.spawner.0.inbox.state.lock().expect("task wakes");
        if !state.background_failures.is_empty() {
            return true;
        }
        lanes.into_iter().any(|lane| {
            !state.ready[lane].is_empty() || !state.deferred[lane].is_empty() || (include_external && !state.external[lane].is_empty())
        })
    }

    /// Snapshots producer-thread arrivals at the ingress of the next application cycle.
    pub(crate) fn begin_cycle(&self) {
        let mut state = self.spawner.0.inbox.state.lock().expect("task wakes");
        let WakeState { ready, external, .. } = &mut *state;
        for (ready, external) in ready.iter_mut().zip(external) {
            ready.append(external);
        }
    }

    pub fn pending(&self) -> Vec<TaskInfo> {
        self.spawner.0.live.borrow().values().map(|state| state.info).collect()
    }

    pub fn cancel(&mut self, id: TaskId) -> bool {
        let cancelled = self.spawner.cancel(id);
        self.sync_tasks();
        cancelled
    }

    pub fn cancel_scope(&mut self, scope: ScopeId) {
        self.cancel_matching(|task| task.scope == scope);
    }

    pub fn cancel_retired_scopes(&mut self, world: &ReactiveWorld) {
        self.cancel_matching(|task| !world.is_scope_alive(task.scope));
    }

    fn cancel_matching(&mut self, mut should_cancel: impl FnMut(TaskInfo) -> bool) {
        let retired: Vec<_> =
            self.spawner.0.live.borrow().values().filter(|state| should_cancel(state.info)).map(|state| state.info.id).collect();
        for id in retired {
            self.spawner.cancel(id);
        }
        self.sync_tasks();
    }

    /// Drops all task futures and rejects subsequent work from this scheduler.
    pub fn shutdown(&mut self) {
        self.spawner.0.closed.set(true);
        let retired = self.spawner.0.inbox.host.lock().expect("task host wake").take();
        let failures = {
            let mut state = self.spawner.0.inbox.state.lock().expect("task wakes");
            state.closed = true;
            std::mem::take(&mut state.background_failures)
        };
        drop(failures);
        self.cancel_matching(|_| true);
        drop(retired);
    }

    pub fn poll_ready(&mut self, world: &mut ReactiveWorld, commands: &mut AppCommands) -> usize {
        self.begin_cycle();
        self.poll_lanes(world, commands, |_| None, 0..LANES, false)
    }

    pub(crate) fn poll_cycle_ready<'a>(
        &mut self,
        world: &mut ReactiveWorld,
        commands: &mut AppCommands,
        tree: impl Fn(WindowId) -> Option<&'a Tree>,
        realtime: bool,
    ) -> usize {
        self.poll_lanes(world, commands, tree, 0..2, realtime)
    }

    pub(crate) fn poll_idle<'a>(
        &mut self,
        world: &mut ReactiveWorld,
        commands: &mut AppCommands,
        tree: impl Fn(WindowId) -> Option<&'a Tree>,
        realtime: bool,
    ) -> usize {
        self.poll_lanes(world, commands, tree, 2..LANES, realtime)
    }

    fn poll_lanes<'a>(
        &mut self,
        world: &mut ReactiveWorld,
        commands: &mut AppCommands,
        tree: impl Fn(WindowId) -> Option<&'a Tree>,
        lanes: std::ops::Range<usize>,
        realtime: bool,
    ) -> usize {
        self.spawner.0.inbox.resume_background_failure();

        self.sync_tasks();
        let inbox = self.spawner.0.inbox.clone();
        let mut polled = 0;
        let clock = &self.spawner.0.clock;
        let quantum = Quantum::new(clock.now(), realtime);
        let mut batch = None;
        let mut admitted = lanes.clone();
        while polled < TASK_POLLS_PER_BATCH {
            let preempt = {
                let mut state = inbox.state.lock().expect("task wakes");
                let WakeState { ready, external, deferred, .. } = &mut *state;
                ready[0].append(&mut external[0]);
                batch.as_ref().is_some_and(|active: &ReadyBatch| {
                    (0..active.priority).any(|lane| !ready[lane].is_empty() || !deferred[lane].is_empty())
                })
            };
            if preempt {
                drop(batch.take());
                admitted = 0..lanes.end;
            }
            if batch.is_none() {
                let mut state = inbox.state.lock().expect("task wakes");
                let pending = |lane: usize| !state.ready[lane].is_empty() || !state.deferred[lane].is_empty();
                let Some(priority) = (0..admitted.end).find(|&lane| (lane == 0 || lane >= admitted.start) && pending(lane)) else {
                    break;
                };
                let ready = if state.deferred[priority].is_empty() {
                    std::mem::take(&mut state.ready[priority])
                } else {
                    std::mem::take(&mut state.deferred[priority])
                };
                batch = Some(ReadyBatch { inbox: inbox.clone(), priority, remaining: ready.into_iter() });
            }
            let active = batch.as_mut().expect("selected task lane");
            if active.priority >= 1 && polled != 0 && quantum.expired(self.now()) {
                let mut state = inbox.state.lock().expect("task wakes");
                let lane = active.priority;
                let WakeState { ready, external, live, .. } = &mut *state;
                external[lane].append(&mut ready[lane]);
                external[lane].extend(active.remaining.by_ref().filter(|id| live.contains(id)));
                drop(state);
                inbox.notify();
                break;
            }
            let Some(id) = active.remaining.next() else { break };
            let Some(task) = self.tasks.get_mut(&id) else { continue };
            let TaskInfo { scope, window, .. } = task.state.info;
            if !world.is_scope_alive(scope) {
                self.cancel(id);
                continue;
            }

            inbox.state.lock().expect("task wakes").ready[id.priority as usize].remove(&id);
            polled += 1;
            *task.state.quantum.borrow_mut() = Quantum::new(self.spawner.0.clock.now(), realtime);
            let result = {
                let mut cx = Context::from_waker(&task.waker);
                let mut write = world.write(scope, window).with_tasks(self.spawner.clone()).with_commands(commands);
                write.tree = window.and_then(&tree);
                let _registered = task.state.enter(&mut write);
                catch_unwind(AssertUnwindSafe(|| task.future.as_mut().poll(&mut cx)))
            };

            match result {
                Ok(Poll::Pending) => self.sync_tasks(),
                Ok(Poll::Ready(())) => {
                    self.cancel(id);
                }
                Err(payload) => {
                    self.cancel(id);
                    resume_unwind(payload);
                }
            }
        }
        polled
    }

    fn sync_tasks(&mut self) {
        let queue = &self.spawner.0;
        let pending = queue.pending.take();
        let cancelled = queue.cancelled.take();
        let mut retired = Vec::new();
        for task in pending {
            if task.state.live.get() {
                self.tasks.insert(task.state.info.id, task);
            } else {
                retired.push(task);
            }
        }
        for id in cancelled {
            retired.extend(self.tasks.remove(&id));
        }
        drop(retired);
    }
}

impl Drop for TaskScheduler {
    fn drop(&mut self) {
        self.shutdown();
    }
}
