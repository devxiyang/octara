//! App work is inline by default. Native hosts opt into shared bounded queues.

#[cfg(not(target_family = "wasm"))]
#[path = "worker_pool_native.rs"]
mod native;

#[path = "worker_pool_scoped.rs"]
mod scoped;

/// Scheduling class of CPU work submitted to the native host pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerQos {
    /// Independent live layout and other work needed in the current frame.
    UserInteractive,
    /// Media decoding, text pre-shaping, and authored blocking work.
    Utility,
    /// Cache maintenance, deferred destruction, and other offscreen work.
    Background,
}

impl WorkerQos {
    /// Apply a best-effort scheduling hint to the calling native thread.
    #[cfg(not(target_family = "wasm"))]
    pub fn apply_current_thread(self) {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            unsafe extern "C" {
                fn pthread_set_qos_class_self_np(qos: u32, relative_priority: i32) -> i32;
            }
            let class = match self {
                Self::UserInteractive => 0x21,
                Self::Utility => 0x11,
                Self::Background => 0x09,
            };
            // SAFETY: The arguments are the SDK's QoS classes and default relative priority.
            unsafe { pthread_set_qos_class_self_np(class, 0) };
        }
        #[cfg(target_os = "linux")]
        {
            unsafe extern "C" {
                fn setpriority(which: i32, who: u32, priority: i32) -> i32;
            }
            let priority = match self {
                Self::UserInteractive => -4,
                Self::Utility => 0,
                Self::Background => 10,
            };
            // SAFETY: PRIO_PROCESS zero with ID zero selects the calling Linux thread.
            // Raising priority may require privileges, so the hint can be refused.
            unsafe { setpriority(0, 0, priority) };
        }
    }
}

/// One owned job handed to a worker lane.
pub type WorkerJob = Box<dyn FnOnce() + Send + 'static>;

/// An execution mode for runtime jobs. Native callers share one process-wide pool.
#[derive(Clone, Copy, Debug, Default)]
pub enum WorkerPool {
    #[default]
    Inline,
    #[cfg(not(target_family = "wasm"))]
    Native,
}

impl WorkerPool {
    /// Execute jobs in submission order on the current thread.
    pub const fn inline() -> Self {
        Self::Inline
    }

    /// Use the native host's shared worker threads.
    #[cfg(not(target_family = "wasm"))]
    pub const fn native() -> Self {
        Self::Native
    }

    pub const fn is_native(self) -> bool {
        match self {
            Self::Inline => false,
            #[cfg(not(target_family = "wasm"))]
            Self::Native => true,
        }
    }

    /// Submit an owned job. Saturated lanes return ownership for retry or fallback.
    pub fn try_submit(self, qos: WorkerQos, job: WorkerJob) -> Result<(), WorkerJob> {
        match self {
            Self::Inline => {
                let _ = qos;
                job();
                Ok(())
            }
            #[cfg(not(target_family = "wasm"))]
            Self::Native => native::pool().lane(qos).try_submit(job),
        }
    }

    /// Defer destruction on the Background lane. Inline execution drops immediately.
    /// A saturated drop queue returns ownership to the caller.
    pub fn try_defer_drop(self, value: Box<dyn Send>) -> Result<(), Box<dyn Send>> {
        match self {
            Self::Inline => {
                drop(value);
                Ok(())
            }
            #[cfg(not(target_family = "wasm"))]
            Self::Native => native::pool().try_defer_drop(value),
        }
    }

    /// Number of workers the native lane can run concurrently.
    #[cfg(not(target_family = "wasm"))]
    pub fn parallelism(self, qos: WorkerQos) -> usize {
        match self {
            Self::Inline => 1,
            Self::Native => native::pool().lane(qos).parallelism(),
        }
    }

    pub(super) fn submit_or_wake(
        self,
        qos: WorkerQos,
        job: WorkerJob,
        wake: &std::task::Waker,
        waiter: &mut WorkerWaiter,
    ) -> Result<(), WorkerJob> {
        match self {
            Self::Inline => {
                let _ = (wake, waiter);
                self.try_submit(qos, job)
            }
            #[cfg(not(target_family = "wasm"))]
            Self::Native => native::pool().lane(qos).submit_or_wake(job, wake, waiter),
        }
    }
}

#[derive(Default)]
pub(super) struct WorkerWaiter {
    #[cfg(not(target_family = "wasm"))]
    pub(super) token: Option<std::sync::Arc<()>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Record(Arc<Mutex<Vec<u8>>>, u8);

    impl Drop for Record {
        fn drop(&mut self) {
            self.0.lock().unwrap().push(self.1);
        }
    }

    #[test]
    fn inline_work_and_deferred_destruction_follow_submission_order() {
        let pool = WorkerPool::inline();
        let order = Arc::new(Mutex::new(Vec::new()));
        for (qos, value) in [(WorkerQos::Background, 1), (WorkerQos::UserInteractive, 3), (WorkerQos::Utility, 4)] {
            let reported = order.clone();
            assert!(pool.try_submit(qos, Box::new(move || reported.lock().unwrap().push(value))).is_ok());
            if value == 1 {
                assert!(pool.try_defer_drop(Box::new(Record(order.clone(), 2))).is_ok());
            }
        }
        assert_eq!(*order.lock().unwrap(), [1, 2, 3, 4]);
    }

    #[test]
    #[cfg(not(target_family = "wasm"))]
    fn native_lanes_apply_qos_and_defer_destructors_off_thread() {
        use std::sync::mpsc;
        use std::thread::{self, ThreadId};
        use std::time::Duration;

        struct WorkerDrop(mpsc::Sender<(ThreadId, String)>);
        impl Drop for WorkerDrop {
            fn drop(&mut self) {
                let worker = thread::current();
                self.0.send((worker.id(), worker.name().unwrap_or_default().into())).unwrap();
            }
        }

        let pool = WorkerPool::native();
        let caller = thread::current().id();
        for (qos, label, class) in [
            (WorkerQos::UserInteractive, "octara-interactive", 0x21),
            (WorkerQos::Utility, "octara-utility", 0x11),
            (WorkerQos::Background, "octara-background", 0x09),
        ] {
            let (report, reported) = mpsc::channel();
            assert!(
                pool.try_submit(
                    qos,
                    Box::new(move || {
                        let worker = thread::current();
                        #[cfg(any(target_os = "macos", target_os = "ios"))]
                        {
                            unsafe extern "C" {
                                fn qos_class_self() -> u32;
                            }
                            // SAFETY: This query takes no arguments and reads this thread's QoS.
                            assert_eq!(unsafe { qos_class_self() }, class);
                        }
                        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
                        let _ = class;
                        report.send((worker.id(), worker.name().unwrap_or_default().to_owned())).unwrap();
                    })
                )
                .is_ok()
            );
            let (worker, name) = reported.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_ne!(worker, caller);
            assert!(name.starts_with(label));
        }

        let (send, receive) = mpsc::channel();
        assert!(pool.try_defer_drop(Box::new(WorkerDrop(send))).is_ok());
        let (worker, name) = receive.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_ne!(worker, caller);
        assert!(name.starts_with("octara-background"));
    }
}
