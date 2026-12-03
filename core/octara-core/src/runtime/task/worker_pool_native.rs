use super::{WorkerJob, WorkerQos, WorkerWaiter};
use crate::kernel::CachePadded;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::task::Waker;
use std::thread::{self, Thread};

const JOBS_PER_WORKER: usize = 32;
const DROP_CAPACITY: usize = 64;
const DROP_BATCH: usize = 8;

type DeferredValue = Box<dyn Send>;
type DropReceiver = Receiver<DeferredValue>;

struct Worker {
    producer: CachePadded<SyncSender<WorkerJob>>,
    thread: Thread,
    stopped: Arc<AtomicBool>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

pub(super) struct Lane {
    workers: Vec<Worker>,
    next: CachePadded<AtomicUsize>,
    waiters: Arc<Mutex<Vec<Admission>>>,
}

struct Admission {
    owner: Weak<()>,
    wake: Waker,
}

impl Lane {
    fn new(qos: WorkerQos, count: usize, mut drops: Option<DropReceiver>) -> Self {
        let waiters = Arc::new(Mutex::new(Vec::new()));
        let workers = (0..count)
            .map(|index| {
                let (send, receive) = sync_channel(JOBS_PER_WORKER);
                let drops = drops.take();
                let notify = waiters.clone();
                let stopped = Arc::new(AtomicBool::new(false));
                let stop = stopped.clone();
                let label = match qos {
                    WorkerQos::UserInteractive => "interactive",
                    WorkerQos::Utility => "utility",
                    WorkerQos::Background => "background",
                };
                let worker = thread::Builder::new()
                    .name(format!("octara-{label}-{index}"))
                    .spawn(move || {
                        qos.apply_current_thread();
                        run(receive, drops, &notify, &stop);
                    })
                    .expect("Octara worker could not start");
                Worker { producer: CachePadded::new(send), thread: worker.thread().clone(), stopped }
            })
            .collect();
        Self { workers, next: CachePadded::default(), waiters }
    }

    pub(super) fn parallelism(&self) -> usize {
        self.workers.len()
    }

    pub(super) fn try_submit(&self, mut job: WorkerJob) -> Result<(), WorkerJob> {
        let start = self.next.fetch_add(1, Ordering::Relaxed);
        for index in 0..self.workers.len() {
            let worker = &self.workers[(start.wrapping_add(index)) & (self.workers.len() - 1)];
            match worker.producer.try_send(job) {
                Ok(()) => {
                    worker.thread.unpark();
                    return Ok(());
                }
                Err(TrySendError::Full(returned) | TrySendError::Disconnected(returned)) => job = returned,
            }
        }
        Err(job)
    }

    pub(super) fn submit_or_wake(&self, job: WorkerJob, wake: &Waker, waiter: &mut WorkerWaiter) -> Result<(), WorkerJob> {
        let job = match self.try_submit(job) {
            Ok(()) => {
                waiter.token = None;
                return Ok(());
            }
            Err(job) => job,
        };
        let mut waiters = self.waiters.lock().expect("worker admission waiters");
        // A worker that dequeues during this retry notifies after the waiter is registered.
        match self.try_submit(job) {
            Ok(()) => {
                waiter.token = None;
                Ok(())
            }
            Err(job) => {
                let owner = Arc::downgrade(waiter.token.get_or_insert_with(|| Arc::new(())));
                waiters.retain(|registered| registered.owner.strong_count() != 0);
                if let Some(registered) = waiters.iter_mut().find(|registered| registered.owner.ptr_eq(&owner)) {
                    registered.wake.clone_from(wake);
                } else {
                    waiters.push(Admission { owner, wake: wake.clone() });
                }
                Err(job)
            }
        }
    }
}

fn run(receive: Receiver<WorkerJob>, drops: Option<DropReceiver>, waiters: &Mutex<Vec<Admission>>, stopped: &AtomicBool) {
    while !stopped.load(Ordering::Acquire) {
        let dropped = drops.as_ref().map_or(0, |drops| {
            drops.try_iter().take(DROP_BATCH).fold(0, |count, value| {
                let _ = catch_unwind(AssertUnwindSafe(|| drop(value)));
                count + 1
            })
        });
        if let Ok(job) = receive.try_recv() {
            let ready = std::mem::take(&mut *waiters.lock().expect("worker admission waiters"));
            for Admission { owner, wake } in ready {
                if owner.strong_count() != 0 {
                    let _ = catch_unwind(AssertUnwindSafe(|| wake.wake()));
                }
            }
            let _ = catch_unwind(AssertUnwindSafe(job));
        } else if dropped == 0 {
            // An unpark before this call leaves a token, covering the empty-queue race.
            thread::park();
        }
    }
}

pub(super) struct NativePool {
    parallel: usize,
    interactive: OnceLock<Lane>,
    utility: OnceLock<Lane>,
    background: OnceLock<BackgroundLane>,
}

struct BackgroundLane {
    jobs: Lane,
    drops: CachePadded<SyncSender<DeferredValue>>,
}

impl NativePool {
    pub(super) fn lane(&self, qos: WorkerQos) -> &Lane {
        match qos {
            WorkerQos::UserInteractive => self.interactive.get_or_init(|| Lane::new(qos, self.parallel, None)),
            WorkerQos::Utility => self.utility.get_or_init(|| Lane::new(qos, self.parallel.max(2), None)),
            WorkerQos::Background => &self.background().jobs,
        }
    }

    fn background(&self) -> &BackgroundLane {
        self.background.get_or_init(|| {
            let (send, receive) = sync_channel(DROP_CAPACITY);
            BackgroundLane { jobs: Lane::new(WorkerQos::Background, 1, Some(receive)), drops: CachePadded::new(send) }
        })
    }

    pub(super) fn try_defer_drop(&self, value: DeferredValue) -> Result<(), DeferredValue> {
        let background = self.background();
        background.drops.try_send(value).map_err(|error| match error {
            TrySendError::Full(value) | TrySendError::Disconnected(value) => value,
        })?;
        background.jobs.workers[0].thread.unpark();
        Ok(())
    }
}

pub(super) fn pool() -> &'static NativePool {
    static POOL: OnceLock<NativePool> = OnceLock::new();
    POOL.get_or_init(|| {
        let processors = thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        let parallel = if processors >= 8 {
            4
        } else if processors >= 2 {
            2
        } else {
            1
        };
        NativePool { parallel, interactive: OnceLock::new(), utility: OnceLock::new(), background: OnceLock::new() }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::task::Wake;
    use std::time::Duration;

    #[test]
    fn a_full_lane_returns_ownership_and_wakes_when_space_is_free() {
        struct Admission(mpsc::Sender<()>);
        impl Wake for Admission {
            fn wake(self: Arc<Self>) {
                self.0.send(()).unwrap();
            }
        }

        let lane = Lane::new(WorkerQos::Utility, 1, None);
        let (start, started) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let submitted = lane.try_submit(Box::new(move || {
            start.send(()).unwrap();
            let _ = released.recv();
        }));
        assert!(submitted.is_ok());
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        for _ in 0..JOBS_PER_WORKER {
            assert!(lane.try_submit(Box::new(|| {})).is_ok());
        }
        let (admit, admitted) = mpsc::channel();
        let wake = Waker::from(Arc::new(Admission(admit)));
        let (finish, finished) = mpsc::channel();
        let mut abandoned = WorkerWaiter::default();
        let _ = lane.submit_or_wake(Box::new(|| {}), &wake, &mut abandoned);
        drop(abandoned);
        let mut waiter = WorkerWaiter::default();
        let pending = lane.submit_or_wake(Box::new(move || finish.send(17).unwrap()), &wake, &mut waiter).expect_err("lane is full");
        assert_eq!(lane.waiters.lock().unwrap().len(), 1);
        assert_eq!(admitted.try_recv(), Err(mpsc::TryRecvError::Empty));
        release.send(()).unwrap();
        admitted.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(lane.try_submit(pending).is_ok());
        assert_eq!(finished.recv_timeout(Duration::from_secs(5)).unwrap(), 17);
    }
}
